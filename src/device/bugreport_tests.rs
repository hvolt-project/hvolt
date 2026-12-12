//! `bugreport` tests: the daemon frame pair (1011 → 1012 chunks), refusal text, atomic file.

use std::time::Duration;

use super::bugreport::{self, BugreportError};
use super::fake_daemon::FakeDaemon;
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO};

const IDLE: Duration = Duration::from_secs(5);

fn scratch_dir(label: &str) -> std::path::PathBuf {
    let base = std::env::var("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("hvolt-bugreport-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[test]
fn bugreport_sends_cmd_1011_and_collects_the_1012_chunks() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, bugreport::CMD_UNITY_BUGREPORT_INIT);
        assert!(payload.is_empty(), "bugreport INIT carries no payload");
        let channel = protect.channel_id;
        io.send(
            channel,
            bugreport::CMD_UNITY_BUGREPORT_DATA,
            b"-------------------------------[base]-------------------------------\n",
        );
        io.send(
            channel,
            bugreport::CMD_UNITY_BUGREPORT_DATA,
            b"BuildId: xxx\nReleaseType: xxx\nOsVersion: default/default/default/default/xxx\n",
        );
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let run = bugreport::collect(&mut conn, IDLE).expect("bugreport");
    assert!(run.text.contains("[base]"));
    assert!(run.text.contains("BuildId: xxx"));
    assert_eq!(run.bytes, run.text.len());
    assert!(bugreport::data(&run)["parsed"]["path"].is_null());
}

#[test]
fn a_refused_bugreport_keeps_the_device_message() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _payload) = io.recv();
        let channel = protect.channel_id;
        let mut error = vec![0u8];
        error.extend_from_slice(b"hdc control shell is disabled");
        io.send(channel, CMD_KERNEL_ECHO, &error);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    match bugreport::collect(&mut conn, IDLE) {
        Err(BugreportError::Remote(text)) => assert!(text.contains("hdc control shell"), "{text}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn the_report_is_written_atomically_and_its_digest_recorded() {
    let dir = scratch_dir("write");
    let path = dir.join("nested/bugreport.txt");
    let mut run = bugreport::BugreportRun {
        text: "[base] BuildId: xxx\n".to_string(),
        bytes: 22,
        path: None,
        sha256: None,
    };
    bugreport::write_file(&mut run, &path).expect("write");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), run.text);
    assert_eq!(
        run.path.as_deref(),
        Some(path.display().to_string().as_str())
    );
    assert_eq!(run.sha256.as_deref().map(str::len), Some(64));
    assert!(!dir.join("nested/bugreport.txt.part").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
