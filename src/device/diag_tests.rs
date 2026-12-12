//! `device diag` tests: a scripted daemon for every section, then the archive is unpacked and
//! checked member by member (the manifest must match the bytes that are actually inside).

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use super::diag::{self, DiagError, DiagLimits};
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};

const IDLE: Duration = Duration::from_secs(5);

const PARAMS: &str = "const.product.model=PLR-AL00 \nconst.product.brand=HUAWEI \nconst.product.name=HUAWEI Mate 70 Pro \nconst.product.software.version=PLR-AL00 7.0.0.111(SP12C00E111R4P3log) \nconst.ohos.apiversion=26 \nconst.product.cpu.abilist=arm64-v8a \nconst.product.build.type=default \n";
const UNAME: &str = "HongMeng Kernel 1.13.0\naarch64\n8\n";
const MEMINFO: &str = "MemTotal:       15838256 kB\nMemAvailable:    6072320 kB\n";
const DF: &str = "Filesystem 1K-blocks Used Available Use% Mounted on\n/dev/block/platform/ee560000.ufs/by-name/userdata 473143296 115887480 357124744  25% /data\n";
const UPTIME: &str = " 23:22:47 up 5 days,  4:19,  0 users,  load average: 12.82\n";
const PS: &str = "   PID   PPID USER         STAT     RSS     VSZ ARGS\n     1      0 root         Ss      6820 2168916 init --second-stage 2752954\n     2      0 root         SsL   186992 35148960 [sysmgr-main]\n";
const LOG: &str = "12-08 21:13:03.523 57230 57230 W C02C02/PARAM: Selinux check name hilog.debug.on\n12-08 21:13:03.523 57230 57230 E C02C02/PARAM: Forbid to read parameter hilog.debug.on\n";
const TABLE_HEAD: &str = "time foreground reason record_id process_name\n2026-12-05 16:03:13 True CppCrash 00854818552471460253 com.example.mot_demo\n";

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

/// Serve one call, choosing the answer by what the command asks for.
fn serve_one(io: &mut FrameIo, ps_ok: bool) {
    let (channel, command) = shell_call(io);
    let (body, code): (&[u8], u8) = if command.contains("param get") {
        (PARAMS.as_bytes(), 0)
    } else if command.contains("uname -r") {
        (UNAME.as_bytes(), 0)
    } else if command.contains("MemTotal") {
        (MEMINFO.as_bytes(), 0)
    } else if command.contains("df -k /data") {
        (DF.as_bytes(), 0)
    } else if command.contains("uptime") {
        (UPTIME.as_bytes(), 0)
    } else if command.contains("pid,ppid") {
        if ps_ok {
            (PS.as_bytes(), 0)
        } else {
            (b"ps: permission denied\n", 1)
        }
    } else if command.contains("hilog") {
        (LOG.as_bytes(), 0)
    } else {
        (TABLE_HEAD.as_bytes(), 0)
    };
    shell_reply(io, channel, &command, body, code);
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let path = base.join("device-tests").join(format!(
            "{tag}-{}-{:08x}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&path).expect("create test directory");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn read_tar(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = tar::Archive::new(bytes);
    archive
        .entries()
        .expect("tar entries")
        .map(|entry| {
            let mut entry = entry.expect("tar entry");
            let name = entry
                .path()
                .expect("tar path")
                .to_string_lossy()
                .into_owned();
            let mut body = Vec::new();
            entry.read_to_end(&mut body).expect("tar body");
            (name, body)
        })
        .collect()
}

fn members_of<'a>(members: &'a [(String, Vec<u8>)], name: &str) -> &'a [u8] {
    members
        .iter()
        .find(|(member, _)| member == name)
        .map(|(_, body)| body.as_slice())
        .unwrap_or_else(|| {
            panic!(
                "{name} missing from {:?}",
                members.iter().map(|(name, _)| name).collect::<Vec<_>>()
            )
        })
}

#[test]
fn diag_writes_every_section_and_the_manifest_matches_the_bytes() {
    let daemon = FakeDaemon::start(|io| {
        for _ in 0..9 {
            serve_one(io, true);
        }
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("diag-ok");
    let out = scratch.file("diag.tar");
    let report = diag::run(
        &mut conn,
        Some("3DK0124929000096"),
        &out,
        DiagLimits::default(),
        IDLE,
    )
    .expect("diag run");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let bytes = std::fs::read(&out).expect("archive on disk");
    assert_eq!(bytes.len() as u64, report.bytes);
    assert_eq!(report.sha256, {
        use sha2::{Digest, Sha256};
        Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    });

    let members = read_tar(&bytes);
    let names: Vec<&str> = members.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "manifest.json",
            "device-info.json",
            "processes.json",
            "log.txt",
            "params.json",
            "files.json"
        ]
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(members_of(&members, "manifest.json")).expect("manifest json");
    assert_eq!(manifest["schema"], "hvolt.diag/v1");
    assert_eq!(manifest["serial"], "3DK0124929000096");
    let rows = manifest["sections"].as_array().expect("sections");
    assert_eq!(
        rows.len(),
        5,
        "the manifest lists the content members, not itself"
    );
    assert!(manifest["self_note"]
        .as_str()
        .unwrap()
        .contains("not listed"));
    for row in rows {
        let name = row["name"].as_str().expect("name");
        let body = members_of(&members, name);
        assert_eq!(
            row["bytes"].as_u64().unwrap(),
            body.len() as u64,
            "{name} size"
        );
        use sha2::{Digest, Sha256};
        let digest: String = Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(row["sha256"].as_str().unwrap(), digest, "{name} digest");
        assert_eq!(row["truncated"], false, "{name} truncation");
    }

    let info: serde_json::Value =
        serde_json::from_slice(members_of(&members, "device-info.json")).expect("info json");
    assert_eq!(info["model"], "PLR-AL00");
    assert_eq!(info["cores"], 8);
    let processes: serde_json::Value =
        serde_json::from_slice(members_of(&members, "processes.json")).expect("process json");
    assert_eq!(processes["count"], 2);
    let params: serde_json::Value =
        serde_json::from_slice(members_of(&members, "params.json")).expect("params json");
    assert_eq!(params["keys"]["const.product.model"], "PLR-AL00");
    let files: serde_json::Value =
        serde_json::from_slice(members_of(&members, "files.json")).expect("files json");
    assert_eq!(files["count"], 1);
    assert_eq!(files["records"][0]["record_id"], "00854818552471460253");
    let log = String::from_utf8_lossy(members_of(&members, "log.txt")).into_owned();
    assert!(log.contains("Forbid to read parameter"));
    assert!(
        !log.contains("password"),
        "the snapshot is what the device printed"
    );
    assert_eq!(
        scratch
            .path
            .read_dir()
            .expect("dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        vec!["diag.tar".to_string()],
        "no part file is left behind"
    );
}

#[test]
fn a_failed_section_is_recorded_and_does_not_hide_the_others() {
    let daemon = FakeDaemon::start(|io| {
        for _ in 0..9 {
            serve_one(io, false);
        }
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("diag-partial");
    let out = scratch.file("diag.tar");
    let report = diag::run(&mut conn, None, &out, DiagLimits::default(), IDLE).expect("diag run");
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].section, "processes");
    assert!(
        report.failed[0].reason.contains("permission"),
        "{:?}",
        report.failed
    );
    let members = read_tar(&std::fs::read(&out).expect("archive"));
    let names: Vec<&str> = members.iter().map(|(name, _)| name.as_str()).collect();
    assert!(
        !names.contains(&"processes.json"),
        "failed section is absent"
    );
    assert!(names.contains(&"device-info.json"));
    assert!(names.contains(&"log.txt"));
    let manifest: serde_json::Value =
        serde_json::from_slice(members_of(&members, "manifest.json")).expect("manifest");
    assert_eq!(manifest["failed"][0]["section"], "processes");
}

#[test]
fn a_small_log_cap_truncates_and_says_why() {
    let daemon = FakeDaemon::start(|io| {
        for _ in 0..9 {
            serve_one(io, true);
        }
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("diag-truncate");
    let out = scratch.file("diag.tar");
    let limits = DiagLimits {
        max_log_bytes: 20,
        ..DiagLimits::default()
    };
    let report = diag::run(&mut conn, None, &out, limits, IDLE).expect("diag run");
    let members = read_tar(&std::fs::read(&out).expect("archive"));
    let log = members_of(&members, "log.txt");
    assert_eq!(log.len(), 20);
    let manifest: serde_json::Value =
        serde_json::from_slice(members_of(&members, "manifest.json")).expect("manifest");
    let log_row = manifest["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|row| row["name"] == "log.txt")
        .expect("log row");
    assert_eq!(log_row["truncated"], true);
    assert!(log_row["reason"]
        .as_str()
        .unwrap()
        .contains("limited to 20 bytes"));
    assert_eq!(
        report.limits.max_log_bytes, 20,
        "the limit is reported, not hidden"
    );
}

#[test]
fn a_missing_output_directory_fails_before_touching_anything() {
    let daemon = FakeDaemon::start(|io| {
        for _ in 0..9 {
            serve_one(io, true);
        }
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("diag-nodir");
    let out = scratch.path.join("missing").join("diag.tar");
    match diag::run(&mut conn, None, &out, DiagLimits::default(), IDLE) {
        Err(DiagError::Io(text)) => assert!(text.contains("does not exist"), "{text}"),
        other => panic!("expected an io failure, got {other:?}"),
    }
    assert!(!out.exists());
}
