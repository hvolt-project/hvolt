//! `device app install/uninstall` tests: the exact `TransferConfig` the install sends, the
//! package expansion rules, and the `bm uninstall` argv, all against a loopback fake daemon.

use std::io::Write;
use std::time::Duration;

use super::app_install::{self, InstallError, InstallOptions, UninstallOptions};
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{
    CMD_APP_BEGIN, CMD_APP_CHECK, CMD_APP_DATA, CMD_APP_FINISH, CMD_KERNEL_CHANNEL_CLOSE,
    CMD_KERNEL_ECHO_RAW, CMD_KERNEL_WAKEUP_SLAVETASK, CMD_UNITY_EXECUTE,
};

const IDLE: Duration = Duration::from_secs(5);

/// A test directory under `CARGO_TARGET_DIR` (`/tmp` is not used by this project's tests).
fn scratch(tag: &str) -> std::path::PathBuf {
    let base = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("target"));
    let path = base.join("device-tests").join(format!(
        "{tag}-{}-{:08x}",
        std::process::id(),
        rand::random::<u32>()
    ));
    std::fs::create_dir_all(&path).expect("create test directory");
    path
}

fn package(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    let mut file = std::fs::File::create(&path).expect("create package");
    file.write_all(b"fake package bytes")
        .expect("write package");
    path
}

/// Read one varint out of the serialised `TransferConfig`.
fn varint(data: &[u8], pos: &mut usize) -> u64 {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = data[*pos];
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

/// The protobuf-style fields `hdc_proto::put_uint` / `put_str` write: (field, wire, value).
fn fields(payload: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < payload.len() {
        let tag = varint(payload, &mut pos);
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        match wire {
            0 => {
                let value = varint(payload, &mut pos);
                out.push((field, value.to_le_bytes().to_vec()));
            }
            2 => {
                let len = varint(payload, &mut pos) as usize;
                out.push((field, payload[pos..pos + len].to_vec()));
                pos += len;
            }
            other => panic!("unexpected wire type {other}"),
        }
    }
    out
}

fn field_str(payload: &[u8], field: u32) -> String {
    let found = fields(payload)
        .into_iter()
        .find(|(id, _)| *id == field)
        .unwrap_or_else(|| panic!("field {field} missing"));
    String::from_utf8(found.1).expect("field is text")
}

fn field_uint(payload: &[u8], field: u32) -> u64 {
    let found = fields(payload)
        .into_iter()
        .find(|(id, _)| *id == field)
        .unwrap_or_else(|| panic!("field {field} missing"));
    let mut bytes = [0u8; 8];
    bytes[..found.1.len()].copy_from_slice(&found.1);
    u64::from_le_bytes(bytes)
}

/// The daemon half of one install: wakeup, config, bytes, installer verdict.
fn serve_install(io: &mut FrameIo, options: &str, text: &str, ok: bool) -> Vec<u8> {
    let (wakeup, _) = io.recv();
    assert_eq!(wakeup.command_flag, CMD_KERNEL_WAKEUP_SLAVETASK);
    let (check, config) = io.recv();
    assert_eq!(check.command_flag, CMD_APP_CHECK);
    assert_eq!(field_str(&config, 4), options, "TransferConfig.options");
    assert_eq!(field_str(&config, 10), "install", "functionName",);
    assert!(
        field_str(&config, 6).ends_with(".hap"),
        "staging keeps the package extension"
    );
    let size = field_uint(&config, 1);
    let staged = field_str(&config, 6);
    io.send(check.channel_id, CMD_APP_BEGIN, &[]);
    let mut got = 0u64;
    while got < size {
        let (data, payload) = io.recv();
        assert_eq!(data.command_flag, CMD_APP_DATA);
        assert!(payload.len() > 64, "data frame carries a package chunk");
        got += (payload.len() - 64) as u64;
    }
    let mut reply = vec![1u8, u8::from(ok)];
    reply.extend_from_slice(text.as_bytes());
    io.send(check.channel_id, CMD_APP_FINISH, &reply);
    staged.into_bytes()
}

#[test]
fn install_puts_the_switches_in_the_transfer_config_and_streams_the_file() {
    let dir = scratch("install-options");
    let hap = package(&dir, "entry.hap");
    let daemon = FakeDaemon::start(|io| {
        serve_install(
            io,
            "-r -u 100",
            "[Info]App install path:/data/local/tmp/x.hap msg:install bundle successfully.\n",
            true,
        );
    });
    let mut conn = daemon.connect();
    let options = InstallOptions {
        replace: true,
        user: Some(100),
        ..InstallOptions::default()
    };
    let report = app_install::install(
        &mut conn,
        daemon.addr(),
        std::slice::from_ref(&hap),
        &options,
        IDLE,
    )
    .expect("install succeeds");
    assert_eq!(report.options, "-r -u 100");
    assert_eq!(report.device, daemon.addr());
    assert_eq!(report.packages.len(), 1);
    assert_eq!(report.packages[0].bytes, 18);
    assert_eq!(report.packages[0].sha256.len(), 64);
    assert_eq!(report.total_bytes(), 18);
    assert!(report.outputs[0].contains("install bundle successfully"));
}

#[test]
fn install_without_switches_leaves_the_option_field_empty() {
    let dir = scratch("install-bare");
    let hap = package(&dir, "entry.hap");
    let daemon = FakeDaemon::start(|io| {
        serve_install(io, "", "msg:install bundle successfully.", true);
    });
    let mut conn = daemon.connect();
    let report = app_install::install(
        &mut conn,
        daemon.addr(),
        &[hap],
        &InstallOptions::default(),
        IDLE,
    )
    .expect("install succeeds");
    assert_eq!(report.options, "");
}

#[test]
fn a_refused_install_keeps_the_installer_text() {
    let dir = scratch("install-refused");
    let hap = package(&dir, "entry.hap");
    let daemon = FakeDaemon::start(|io| {
        serve_install(io, "", "error: failed to install bundle.", false);
    });
    let mut conn = daemon.connect();
    match app_install::install(
        &mut conn,
        daemon.addr(),
        &[hap],
        &InstallOptions::default(),
        IDLE,
    ) {
        Err(InstallError::Remote(text)) => {
            assert!(text.contains("failed to install"), "{text}")
        }
        other => panic!("expected the installer text, got {other:?}"),
    }
}

#[test]
fn a_clean_transport_with_an_error_line_is_not_an_install() {
    let dir = scratch("install-error-line");
    let hap = package(&dir, "entry.hap");
    let daemon = FakeDaemon::start(|io| {
        // exit status "ok" but the installer's own text says it failed
        serve_install(io, "", "msg:install bundle failed.", true);
    });
    let mut conn = daemon.connect();
    match app_install::install(
        &mut conn,
        daemon.addr(),
        &[hap],
        &InstallOptions::default(),
        IDLE,
    ) {
        Err(InstallError::Remote(text)) => assert!(text.contains("failed"), "{text}"),
        other => panic!("expected a remote failure, got {other:?}"),
    }
}

#[test]
fn a_directory_expands_to_every_package_in_sorted_order() {
    let dir = scratch("install-dir");
    package(&dir, "b.hap");
    package(&dir, "a.hsp");
    package(&dir, "c.app");
    package(&dir, "notes.txt");
    package(&dir, "d.zip");
    let found = app_install::plan(None, Some(&dir)).expect("directory plans");
    let names: Vec<String> = found
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["a.hsp", "b.hap", "c.app"]);
}

#[test]
fn plan_refuses_two_paths_an_empty_directory_and_a_missing_one() {
    let dir = scratch("install-plan");
    let hap = package(&dir, "entry.hap");
    assert!(matches!(
        app_install::plan(Some(&hap), Some(&dir)),
        Err(InstallError::Usage(_))
    ));
    assert!(matches!(
        app_install::plan(None, None),
        Err(InstallError::Usage(_))
    ));
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    match app_install::plan(None, Some(&empty)) {
        Err(InstallError::NotFound(text)) => assert!(text.contains("holds no"), "{text}"),
        other => panic!("expected a not-found error, got {other:?}"),
    }
    match app_install::plan(Some(&dir.join("absent.hap")), None) {
        Err(InstallError::NotFound(text)) => assert!(text.contains("not found"), "{text}"),
        other => panic!("expected a not-found error, got {other:?}"),
    }
}

#[test]
fn shared_requires_an_hsp_and_the_names_are_validated_before_any_device_call() {
    let dir = scratch("install-shared");
    let hap = package(&dir, "entry.hap");
    let hsp = package(&dir, "shared.hsp");
    let options = InstallOptions {
        shared: true,
        ..InstallOptions::default()
    };
    match app_install::check(std::slice::from_ref(&hap), &options) {
        Err(InstallError::Usage(text)) => assert!(text.contains("inter-app HSP"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
    app_install::check(&[hsp], &options).expect("an hsp is accepted");
    let bogus = dir.join("entry.tar");
    std::fs::write(&bogus, b"x").unwrap();
    match app_install::check(&[bogus], &InstallOptions::default()) {
        Err(InstallError::Usage(text)) => assert!(text.contains("not a .hap"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
}

#[test]
fn an_unsigned_hap_is_refused_before_the_device() {
    let dir = scratch("install-unsigned");
    let hap = package(&dir, "entry.hap");
    match app_install::check_signed(&hap) {
        Err(InstallError::Usage(text)) => assert!(text.contains("not signed"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
}

// ─── uninstall: the bm argv ─────────────────────────────────────────────────

fn shell_call(io: &mut FrameIo) -> (u32, String) {
    let (protect, payload) = io.recv();
    assert_eq!(protect.command_flag, CMD_UNITY_EXECUTE);
    assert_eq!(payload.last(), Some(&0));
    let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
    (protect.channel_id, command)
}

fn shell_reply(io: &mut FrameIo, channel: u32, command: &str, output: &[u8], code: u8) {
    io.send(channel, CMD_KERNEL_ECHO_RAW, output);
    io.send(
        channel,
        CMD_KERNEL_ECHO_RAW,
        &exit_record(&nonce_of(command), code),
    );
    io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
}

#[test]
fn uninstall_passes_every_documented_flag_as_its_own_argument() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in [
            "'bm'",
            "'uninstall'",
            "'-n'",
            "'com.example.demo'",
            "'-m'",
            "'entry'",
            "'-k'",
            "'-s'",
            "'-v'",
            "'100001'",
            "'-u'",
            "'100'",
        ] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        let order = ["'-n'", "'-m'", "'-k'", "'-s'", "'-v'", "'-u'"];
        let mut last = 0;
        for token in order {
            let at = command.find(token).expect("token");
            assert!(at > last, "argv order drifted: {command}");
            last = at;
        }
        shell_reply(io, channel, &command, b"uninstall bundle successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_install::uninstall(
        &mut conn,
        daemon.addr(),
        "com.example.demo",
        &UninstallOptions {
            keep_data: true,
            shared: true,
            module: Some("entry".to_string()),
            version: Some(100001),
            user: Some(100),
        },
        IDLE,
    )
    .expect("uninstall succeeds");
    assert_eq!(run.bundle, "com.example.demo");
    assert!(run.output.contains("successfully"));
    assert_eq!(
        run.argv,
        vec![
            "bm",
            "uninstall",
            "-n",
            "com.example.demo",
            "-m",
            "entry",
            "-k",
            "-s",
            "-v",
            "100001",
            "-u",
            "100",
        ]
    );
}

#[test]
fn uninstall_without_keep_data_does_not_send_k() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(!command.contains("'-k'"), "{command}");
        shell_reply(io, channel, &command, b"uninstall bundle successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_install::uninstall(
        &mut conn,
        daemon.addr(),
        "com.example.demo",
        &UninstallOptions::default(),
        IDLE,
    )
    .expect("uninstall succeeds");
    assert_eq!(run.argv, vec!["bm", "uninstall", "-n", "com.example.demo"]);
}

#[test]
fn a_refused_uninstall_is_a_remote_error_with_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"error: bundle not found.", 1);
    });
    let mut conn = daemon.connect();
    match app_install::uninstall(
        &mut conn,
        daemon.addr(),
        "com.example.missing",
        &UninstallOptions::default(),
        IDLE,
    ) {
        Err(InstallError::Remote(text)) => assert!(text.contains("bundle not found"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_clean_exit_without_the_success_line_is_not_an_uninstall() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    // bm uninstall prints `... successfully.`; nothing at all is not a success line.
    match app_install::uninstall(
        &mut conn,
        daemon.addr(),
        "com.example.demo",
        &UninstallOptions::default(),
        IDLE,
    ) {
        Ok(_) => panic!("an empty answer must not be reported as a success"),
        Err(InstallError::Remote(text)) => assert!(text.contains("no success"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_permission_denial_on_uninstall_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Permission denied\n", 1);
    });
    let mut conn = daemon.connect();
    match app_install::uninstall(
        &mut conn,
        daemon.addr(),
        "com.example.demo",
        &UninstallOptions::default(),
        IDLE,
    ) {
        Err(InstallError::Permission(text)) => {
            assert!(text.contains("Permission denied"), "{text}")
        }
        other => panic!("expected a permission error, got {other:?}"),
    }
}

#[test]
fn a_bundle_name_that_would_be_reparsed_is_refused_before_the_device() {
    // The daemon closes at once: a usage error must not reach it at all.
    let daemon = FakeDaemon::start(|io| io.close());
    let mut conn = daemon.connect();
    for bundle in ["bad bundle", "--force", ""] {
        match app_install::uninstall(
            &mut conn,
            daemon.addr(),
            bundle,
            &UninstallOptions::default(),
            IDLE,
        ) {
            Err(InstallError::Usage(_)) => {}
            other => panic!("{bundle:?} should be refused, got {other:?}"),
        }
    }
}
