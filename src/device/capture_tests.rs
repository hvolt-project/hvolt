//! `device capture` tests: a scripted `uitest screenCap`, a real 1x1 PNG, and the refusals —
//! an existing file, a non-PNG upload, a permission denial — which must not leave artifacts.

use std::path::PathBuf;
use std::time::Duration;

use super::capture::{self, CaptureError};
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{
    put_str, put_uint, CMD_FILE_BEGIN, CMD_FILE_CHECK, CMD_FILE_DATA, CMD_FILE_FINISH,
    CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO, CMD_KERNEL_ECHO_RAW,
    CMD_UNITY_EXECUTE, FILE_PACKAGE_HEAD,
};

const IDLE: Duration = Duration::from_secs(5);
const MSG_FAIL: u8 = 0;

/// A real 1x1 transparent PNG.
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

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

fn config(size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, size);
    put_str(&mut out, 6, "payload.bin");
    out
}

fn data_frame(index: u64, chunk: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, index);
    put_uint(&mut out, 2, 0);
    put_uint(&mut out, 3, chunk.len() as u64);
    put_uint(&mut out, 4, chunk.len() as u64);
    out.resize(FILE_PACKAGE_HEAD, 0);
    out.extend_from_slice(chunk);
    out
}

fn serve_pull(io: &mut FrameIo, bytes: &[u8]) {
    let (init, _) = io.recv();
    assert_eq!(init.command_flag, CMD_FILE_INIT);
    let channel = init.channel_id;
    io.send(channel, CMD_FILE_CHECK, &config(bytes.len() as u64));
    let (begin, _) = io.recv();
    assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
    io.send(channel, CMD_FILE_DATA, &data_frame(0, bytes));
    let (finish, payload) = io.recv();
    assert_eq!(finish.command_flag, CMD_FILE_FINISH);
    assert_eq!(payload, vec![1]);
    io.send(channel, CMD_FILE_FINISH, &[0]);
    io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    let (close, _) = io.recv();
    assert_eq!(close.command_flag, CMD_KERNEL_CHANNEL_CLOSE);
}

fn serve_refused_pull(io: &mut FrameIo) {
    let (init, _) = io.recv();
    assert_eq!(init.command_flag, CMD_FILE_INIT);
    let channel = init.channel_id;
    let mut failure = vec![MSG_FAIL];
    failure.extend_from_slice(b"Error opening file: Permission denied");
    io.send(channel, CMD_KERNEL_ECHO, &failure);
    io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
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

fn sha_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn a_png_capture_writes_the_image_and_a_matching_manifest() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'screenCap'"), "{command}");
        assert!(command.contains("'-p'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ScreenCap saved to /data/local/tmp/hvolt-cap-123.png",
            0,
        );
        serve_pull(io, PNG_1X1);
        let (cleanup, command) = shell_call(io);
        assert!(
            command.contains("'rm'") && command.contains("'-f'"),
            "{command}"
        );
        shell_reply(io, cleanup, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("cap-ok");
    let out = scratch.file("shot.png");
    let shot = capture::capture(&mut conn, "/data/local/tmp/hvolt-cap-123.png", &out, IDLE)
        .expect("capture");
    assert_eq!(shot.width, 1);
    assert_eq!(shot.height, 1);
    assert_eq!(shot.bytes, PNG_1X1.len() as u64);
    assert_eq!(shot.sha256, sha_of(PNG_1X1));
    assert_eq!(std::fs::read(&out).expect("png file"), PNG_1X1);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&shot.manifest_path).expect("manifest"))
            .expect("manifest json");
    assert_eq!(manifest["schema"], "hvolt.capture/v1");
    assert_eq!(manifest["mime"], "image/png");
    assert_eq!(manifest["width"], 1);
    assert_eq!(manifest["height"], 1);
    assert_eq!(manifest["bytes"], PNG_1X1.len());
    assert_eq!(manifest["sha256"], shot.sha256);
    assert_eq!(manifest["device_argv"][0], "uitest");
    assert_eq!(manifest["truncated"], false);
}

#[test]
fn an_existing_file_is_never_overwritten() {
    let daemon = FakeDaemon::start(|io| {
        // The device must not be touched at all for this refusal; the client closes without
        // sending a frame, so the read error is expected and swallowed here.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, b"", 0);
        }));
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("cap-exists");
    let out = scratch.file("shot.png");
    std::fs::write(&out, b"old bytes").expect("seed");
    match capture::capture(&mut conn, "/data/local/tmp/x.png", &out, IDLE) {
        Err(CaptureError::Usage(text)) => assert!(text.contains("refusing to overwrite"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
    assert_eq!(std::fs::read(&out).expect("file"), b"old bytes");
    assert!(!PathBuf::from(format!("{}.manifest.json", out.display())).exists());
}

#[test]
fn a_non_png_upload_is_rejected_and_leaves_nothing_behind() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"ScreenCap saved to /data/local/tmp/hvolt-cap-9.png",
            0,
        );
        serve_pull(io, b"not a png at all, just text bytes........");
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("cap-bad");
    let out = scratch.file("shot.png");
    match capture::capture(&mut conn, "/data/local/tmp/hvolt-cap-9.png", &out, IDLE) {
        Err(CaptureError::Protocol(text)) => assert!(text.contains("PNG"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
    assert!(!out.exists(), "the bad pull is removed");
    assert!(!PathBuf::from(format!("{}.manifest.json", out.display())).exists());
}

#[test]
fn a_permission_denial_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Permission denied by system\n", 1);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("cap-perm");
    let out = scratch.file("shot.png");
    match capture::capture(&mut conn, "/data/local/tmp/x.png", &out, IDLE) {
        Err(CaptureError::Permission(text)) => {
            assert!(text.contains("Permission denied"), "{text}")
        }
        other => panic!("expected a permission error, got {other:?}"),
    }
    assert!(!out.exists());
}

#[test]
fn a_missing_uitest_reports_the_device_message() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"sh: uitest: inaccessible or not found\n",
            127,
        );
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("cap-missing");
    let out = scratch.file("shot.png");
    match capture::capture(&mut conn, "/data/local/tmp/x.png", &out, IDLE) {
        Err(CaptureError::Remote(text)) => assert!(text.contains("inaccessible"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_refused_pull_is_a_remote_failure_not_an_empty_png() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"ScreenCap saved to /data/local/tmp/hvolt-cap-7.png",
            0,
        );
        serve_refused_pull(io);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("cap-pull");
    let out = scratch.file("shot.png");
    match capture::capture(&mut conn, "/data/local/tmp/hvolt-cap-7.png", &out, IDLE) {
        Err(CaptureError::Remote(text)) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected the pull failure, got {other:?}"),
    }
    assert!(!out.exists());
}

#[test]
fn png_header_check_rejects_short_and_misaligned_bytes() {
    assert!(capture::png_size(b"..").is_err());
    let mut bad = PNG_1X1.to_vec();
    bad[12] = b'X';
    assert!(capture::png_size(&bad).is_err());
    let (width, height) = capture::png_size(PNG_1X1).expect("valid png");
    assert_eq!((width, height), (1, 1));
}
