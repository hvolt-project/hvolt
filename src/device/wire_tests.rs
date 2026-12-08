//! Protocol tests for the shell and file paths, driven by a scripted fake daemon.
//!
//! These pin the wire order and the end-state classification without a device: the daemon side
//! of every frame is spelled out, so a regression in either direction fails here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon};
use super::file::{self, FileError, PushOptions};
use super::hdc_proto::{
    put_str, put_uint, ProtoReader, ProtoValue, CMD_FILE_BEGIN, CMD_FILE_CHECK, CMD_FILE_DATA,
    CMD_FILE_FINISH, CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO, CMD_KERNEL_ECHO_RAW,
    CMD_KERNEL_WAKEUP_SLAVETASK, CMD_UNITY_EXECUTE, FILE_CHUNK, FILE_PACKAGE_HEAD,
};
use super::shell::{self, ShellEnd, ShellError};

const MSG_FAIL: u8 = 0;

// ── helpers ──────────────────────────────────────────────────────────────────────────────────

fn config(size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, size);
    put_str(&mut out, 6, "payload.bin");
    out
}

fn config_size(payload: &[u8]) -> u64 {
    let mut reader = ProtoReader::new(payload);
    while let Some((field, value)) = reader.next_field().expect("config parses") {
        if let (1, ProtoValue::Uint(size)) = (field, value) {
            return size;
        }
    }
    panic!("config carries a size");
}

fn data_frame(index: u64, chunk: &[u8], compress: u8) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, index);
    put_uint(&mut out, 2, u64::from(compress));
    put_uint(&mut out, 3, chunk.len() as u64);
    put_uint(&mut out, 4, chunk.len() as u64);
    out.resize(FILE_PACKAGE_HEAD, 0);
    out.extend_from_slice(chunk);
    out
}

fn frame_data(payload: &[u8]) -> (u64, Vec<u8>) {
    let mut reader = ProtoReader::new(&payload[..FILE_PACKAGE_HEAD]);
    let mut index = 0u64;
    while let Some((field, value)) = reader.next_field().expect("data header parses") {
        if let (1, ProtoValue::Uint(value)) = (field, value) {
            index = value;
        }
    }
    (index, payload[FILE_PACKAGE_HEAD..].to_vec())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A test directory under the build tree (never `/tmp`), removed by [`Scratch::drop`].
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

    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.path)
            .expect("read test directory")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn tmp_name(path: &Path) -> String {
    path.file_name()
        .expect("file name")
        .to_string_lossy()
        .into_owned()
}

// ── shell ────────────────────────────────────────────────────────────────────────────────────

#[test]
fn shell_reports_remote_exit_status() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, CMD_UNITY_EXECUTE);
        assert_eq!(payload.last(), Some(&0), "the command is NUL-terminated");
        let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
        assert!(
            command.contains("echo hi"),
            "wrapper carries the command: {command}"
        );
        let nonce = nonce_of(&command);
        let channel = protect.channel_id;
        io.send(channel, CMD_KERNEL_ECHO_RAW, b"hi\n");
        io.send(channel, CMD_KERNEL_ECHO_RAW, &exit_record(&nonce, 7));
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "echo hi",
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .expect("run succeeds");
    assert_eq!(run.end, ShellEnd::Exited(7));
    assert_eq!(run.output, b"hi\n");
    assert!(!run.trailing_after_exit);
}

#[test]
fn shell_without_exit_record_is_unknown_not_success() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _) = io.recv();
        let channel = protect.channel_id;
        io.send(channel, CMD_KERNEL_ECHO_RAW, b"out");
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "exec true",
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .expect("run succeeds");
    assert_eq!(run.end, ShellEnd::ExitUnknown);
    assert_eq!(run.output, b"out");
}

#[test]
fn shell_exit_record_split_across_frames_is_recognized() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
        let record = exit_record(&nonce_of(&command), 0);
        let channel = protect.channel_id;
        io.send(channel, CMD_KERNEL_ECHO_RAW, b"body");
        for part in record.chunks(3) {
            io.send(channel, CMD_KERNEL_ECHO_RAW, part);
        }
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "true",
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .expect("run succeeds");
    assert_eq!(run.end, ShellEnd::Exited(0));
    assert_eq!(run.output, b"body");
}

#[test]
fn shell_eof_without_close_is_transport_broken() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _) = io.recv();
        io.send(protect.channel_id, CMD_KERNEL_ECHO_RAW, b"partial");
        io.close();
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "sleep 1",
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .expect("run returns an end state");
    assert_eq!(run.end, ShellEnd::TransportBroken);
    assert_eq!(run.output, b"partial");
}

#[test]
fn shell_idle_timeout_closes_the_task() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _) = io.recv();
        let (close, payload) = io.recv();
        assert_eq!(close.command_flag, CMD_KERNEL_CHANNEL_CLOSE);
        assert_eq!(close.channel_id, protect.channel_id);
        assert_eq!(payload, vec![1], "close carries the one-byte count");
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "sleep 600",
        Duration::from_millis(150),
        &AtomicBool::new(false),
    )
    .expect("run returns an end state");
    assert_eq!(run.end, ShellEnd::TimedOut);
    assert!(run.output.is_empty());
}

#[test]
fn shell_interrupt_closes_the_task() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _) = io.recv();
        io.send(protect.channel_id, CMD_KERNEL_ECHO_RAW, b"a");
        let (close, _) = io.recv();
        assert_eq!(close.command_flag, CMD_KERNEL_CHANNEL_CLOSE);
    });
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.store(true, Ordering::Relaxed);
    });
    let mut conn = daemon.connect();
    let error = shell::run(&mut conn, "sleep 600", Duration::from_secs(5), &stop)
        .expect_err("interrupt is not an end state");
    assert!(matches!(error, ShellError::Interrupted));
}

#[test]
fn shell_ignores_heartbeats_on_the_session_channel() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        let channel = protect.channel_id;
        io.send(0, 5000, &[0u8; 4]);
        let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
        io.send(channel, CMD_KERNEL_ECHO_RAW, b"ok");
        io.send(0, 5000, &[1u8; 4]);
        io.send(
            channel,
            CMD_KERNEL_ECHO_RAW,
            &exit_record(&nonce_of(&command), 0),
        );
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "true",
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .expect("run succeeds");
    assert_eq!(run.end, ShellEnd::Exited(0));
    assert_eq!(run.output, b"ok");
}

#[test]
fn shell_accepts_a_command_that_mentions_a_stale_sentinel() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _) = io.recv();
        let channel = protect.channel_id;
        io.send(
            channel,
            CMD_KERNEL_ECHO_RAW,
            b"noise \x1eHV.ffeeddccbbaa99887766554433221100.0\x1f noise",
        );
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let run = shell::run(
        &mut conn,
        "true",
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .expect("run succeeds");
    assert_eq!(run.end, ShellEnd::ExitUnknown);
    assert!(String::from_utf8_lossy(&run.output).contains("noise"));
}

// ── file: push ───────────────────────────────────────────────────────────────────────────────

#[test]
fn push_streams_the_whole_file_and_reports_its_digest() {
    let source: Vec<u8> = (0..(FILE_CHUNK * 2 + 7)).map(|i| (i % 251) as u8).collect();
    let expected = sha256_hex(&source);
    let mut seen = Vec::new();
    let device_copy = source.clone();
    let daemon = FakeDaemon::start(move |io| {
        let (wake, _) = io.recv();
        assert_eq!(wake.command_flag, CMD_KERNEL_WAKEUP_SLAVETASK);
        let (check, payload) = io.recv();
        assert_eq!(check.command_flag, CMD_FILE_CHECK);
        assert_eq!(config_size(&payload), device_copy.len() as u64);
        let channel = check.channel_id;
        io.send(channel, CMD_FILE_BEGIN, &[0u8; 8]);
        loop {
            let (frame, payload) = io.recv();
            match frame.command_flag {
                CMD_FILE_DATA => {
                    let (index, chunk) = frame_data(&payload);
                    assert_eq!(index, seen.len() as u64, "frames stay in offset order");
                    seen.extend_from_slice(&chunk);
                }
                CMD_FILE_FINISH => {
                    assert_eq!(payload, vec![1]);
                    break;
                }
                other => panic!("unexpected frame {other} during push"),
            }
        }
        assert_eq!(seen, device_copy, "the device received the exact bytes");
        let mut summary = vec![2];
        summary.extend_from_slice(b"FileTransfer finish, Size: 4");
        io.send(channel, CMD_KERNEL_ECHO, &summary);
        io.send(channel, CMD_FILE_FINISH, &[0]);
        let (close, _) = io.recv();
        assert_eq!(close.command_flag, CMD_KERNEL_CHANNEL_CLOSE);
    });
    let scratch = Scratch::new("push-ok");
    let local = scratch.file("source.bin");
    std::fs::write(&local, &source).expect("write source");
    let mut conn = daemon.connect();
    let mut ticks = 0usize;
    let report = file::push(
        &mut conn,
        &local,
        "/data/local/tmp/payload.bin",
        &PushOptions::default(),
        &mut |_sent, _total| ticks += 1,
    )
    .expect("push succeeds");
    assert_eq!(report.bytes, source.len() as u64);
    assert_eq!(report.sha256, expected);
    assert!(
        report
            .device_message
            .as_deref()
            .is_some_and(|text| text.contains("FileTransfer finish")),
        "the informational summary is kept"
    );
    assert!(ticks > 0, "progress is reported while streaming");
}

#[test]
fn push_surfaces_the_device_refusal_text() {
    let daemon = FakeDaemon::start(|io| {
        let (wake, _) = io.recv();
        assert_eq!(wake.command_flag, CMD_KERNEL_WAKEUP_SLAVETASK);
        let (check, _) = io.recv();
        assert_eq!(check.command_flag, CMD_FILE_CHECK);
        let channel = check.channel_id;
        let mut failure = vec![MSG_FAIL];
        failure.extend_from_slice(b"Error opening file: Permission denied");
        io.send(channel, CMD_KERNEL_ECHO, &failure);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let scratch = Scratch::new("push-denied");
    let local = scratch.file("source.bin");
    std::fs::write(&local, b"x").expect("write source");
    let mut conn = daemon.connect();
    let error = file::push(
        &mut conn,
        &local,
        "/system/payload.bin",
        &PushOptions::default(),
        &mut |_, _| {},
    )
    .expect_err("refusal is an error");
    match error {
        FileError::Device(text) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected a device refusal, got {other:?}"),
    }
}

#[test]
fn push_rejects_a_finish_zero_that_follows_failure_text() {
    // The daemon sends FINISH(0) from its error path too, so the text is the only signal.
    let daemon = FakeDaemon::start(|io| {
        let (wake, _) = io.recv();
        assert_eq!(wake.command_flag, CMD_KERNEL_WAKEUP_SLAVETASK);
        let (check, _) = io.recv();
        assert_eq!(check.command_flag, CMD_FILE_CHECK);
        let channel = check.channel_id;
        io.send(channel, CMD_FILE_BEGIN, &[0u8; 8]);
        let (data, _) = io.recv();
        assert_eq!(data.command_flag, CMD_FILE_DATA);
        let mut failure = vec![MSG_FAIL];
        failure.extend_from_slice(b"Transfer Stop at:1/4(Bytes), Reason: No space left");
        io.send(channel, CMD_KERNEL_ECHO, &failure);
        io.send(channel, CMD_FILE_FINISH, &[0]);
    });
    let scratch = Scratch::new("push-nospace");
    let local = scratch.file("source.bin");
    std::fs::write(&local, b"data").expect("write source");
    let mut conn = daemon.connect();
    let error = file::push(
        &mut conn,
        &local,
        "/data/local/tmp/payload.bin",
        &PushOptions::default(),
        &mut |_, _| {},
    )
    .expect_err("failure text is an error even with FINISH(0)");
    match error {
        FileError::Device(text) => assert!(text.contains("No space left"), "{text}"),
        other => panic!("expected a device failure, got {other:?}"),
    }
}

#[test]
fn push_disconnect_is_reported_and_not_success() {
    let daemon = FakeDaemon::start(|io| {
        let (wake, _) = io.recv();
        assert_eq!(wake.command_flag, CMD_KERNEL_WAKEUP_SLAVETASK);
        let (check, _) = io.recv();
        assert_eq!(check.command_flag, CMD_FILE_CHECK);
        let channel = check.channel_id;
        io.send(channel, CMD_FILE_BEGIN, &[0u8; 8]);
        let (data, _) = io.recv();
        assert_eq!(data.command_flag, CMD_FILE_DATA);
        io.close();
    });
    let scratch = Scratch::new("push-drop");
    let local = scratch.file("big.bin");
    std::fs::write(&local, vec![7u8; FILE_CHUNK * 2]).expect("write source");
    let mut conn = daemon.connect();
    let error = file::push(
        &mut conn,
        &local,
        "/data/local/tmp/payload.bin",
        &PushOptions::default(),
        &mut |_, _| {},
    )
    .expect_err("a dropped transfer is an error");
    assert!(
        matches!(error, FileError::Transport(_) | FileError::Device(_)),
        "unexpected error {error:?}"
    );
}

#[test]
fn push_accepts_a_peer_finish_marker() {
    // Both sides send FINISH(1) when their own IO completes; a peer 1 is completion, and the
    // host acknowledges it with 0 so the device task can end.
    let daemon = FakeDaemon::start(|io| {
        let (wake, _) = io.recv();
        assert_eq!(wake.command_flag, CMD_KERNEL_WAKEUP_SLAVETASK);
        let (check, _) = io.recv();
        assert_eq!(check.command_flag, CMD_FILE_CHECK);
        let channel = check.channel_id;
        io.send(channel, CMD_FILE_BEGIN, &[0u8; 8]);
        let (data, _) = io.recv();
        assert_eq!(data.command_flag, CMD_FILE_DATA);
        let (finish, payload) = io.recv();
        assert_eq!(finish.command_flag, CMD_FILE_FINISH);
        assert_eq!(payload, vec![1], "the host marks its own IO as finished");
        io.send(channel, CMD_FILE_FINISH, &[1]);
        let (ack, payload) = io.recv();
        assert_eq!(ack.command_flag, CMD_FILE_FINISH);
        assert_eq!(payload, vec![0], "the peer finish marker is acknowledged");
    });
    let scratch = Scratch::new("push-peer-finish");
    let local = scratch.file("source.bin");
    std::fs::write(&local, b"data").expect("write source");
    let mut conn = daemon.connect();
    let report = file::push(
        &mut conn,
        &local,
        "/data/local/tmp/payload.bin",
        &PushOptions::default(),
        &mut |_, _| {},
    )
    .expect("a peer finish marker is not a failure");
    assert_eq!(report.bytes, 4);
}

#[test]
fn push_rejects_a_directory() {
    let daemon = FakeDaemon::start(|_io| {});
    let scratch = Scratch::new("push-dir");
    let mut conn = daemon.connect();
    let error = file::push(
        &mut conn,
        &scratch.path,
        "/data/local/tmp/payload.bin",
        &PushOptions::default(),
        &mut |_, _| {},
    )
    .expect_err("a directory is not a file");
    assert!(matches!(error, FileError::InvalidArgument(_)), "{error:?}");
}

// ── file: pull ──────────────────────────────────────────────────────────────────────────────

#[test]
fn pull_writes_atomically_and_reports_the_digest() {
    let source: Vec<u8> = (0..(FILE_CHUNK + 11)).map(|i| (i % 239) as u8).collect();
    let expected = sha256_hex(&source);
    let device_copy = source.clone();
    let remote = "/data/local/tmp/payload.bin";
    let daemon = FakeDaemon::start(move |io| {
        let (init, payload) = io.recv();
        assert_eq!(init.command_flag, CMD_FILE_INIT);
        let expected_line = format!("file recv \"{remote}\" \"{remote}\"");
        assert_eq!(
            String::from_utf8_lossy(&payload[..payload.len() - 1]),
            expected_line
        );
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(device_copy.len() as u64));
        let (begin, flags) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        assert_eq!(
            flags,
            vec![0u8; 8],
            "the host advertises no optional features"
        );
        for (offset, chunk) in device_copy.chunks(FILE_CHUNK).enumerate() {
            io.send(
                channel,
                CMD_FILE_DATA,
                &data_frame((offset * FILE_CHUNK) as u64, chunk, 0),
            );
        }
        // The host is the slave: when every byte is in it reports FINISH(1); the device acks
        // with FINISH(0) and closes the task.
        let (finish, payload) = io.recv();
        assert_eq!(finish.command_flag, CMD_FILE_FINISH);
        assert_eq!(payload, vec![1], "the host reports its own IO as finished");
        io.send(channel, CMD_FILE_FINISH, &[0]);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let scratch = Scratch::new("pull-ok");
    let local = scratch.file("payload.bin");
    let mut conn = daemon.connect();
    let report = file::pull(&mut conn, remote, &local, &mut |_, _| {}).expect("pull succeeds");
    assert_eq!(std::fs::read(&local).expect("read destination"), source);
    assert_eq!(report.bytes, source.len() as u64);
    assert_eq!(report.sha256, expected);
    assert_eq!(
        scratch.entries(),
        vec![tmp_name(&local)],
        "no part file is left"
    );
}

#[test]
fn pull_size_mismatch_keeps_the_previous_file() {
    let daemon = FakeDaemon::start(|io| {
        let (init, _) = io.recv();
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(4));
        let (begin, _) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        // Eight bytes for an announced four: the receiver notices the overshoot.
        io.send(channel, CMD_FILE_DATA, &data_frame(0, b"12345678", 0));
    });
    let scratch = Scratch::new("pull-short");
    let local = scratch.file("payload.bin");
    std::fs::write(&local, b"previous").expect("write previous");
    let mut conn = daemon.connect();
    let error = file::pull(
        &mut conn,
        "/data/local/tmp/payload.bin",
        &local,
        &mut |_, _| {},
    )
    .expect_err("a size mismatch is an error");
    assert!(
        matches!(
            error,
            FileError::SizeMismatch {
                expected: 4,
                actual: 8
            }
        ),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&local).expect("read previous"), b"previous");
    assert_eq!(
        scratch.entries(),
        vec![tmp_name(&local)],
        "no part file is left"
    );
}

#[test]
fn pull_rejects_a_frame_gap() {
    let daemon = FakeDaemon::start(|io| {
        let (init, _) = io.recv();
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(8));
        let (begin, _) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        io.send(channel, CMD_FILE_DATA, &data_frame(0, b"abcd", 0));
        io.send(
            channel,
            CMD_FILE_DATA,
            &data_frame(u64::from(u32::MAX), b"efgh", 0),
        );
    });
    let scratch = Scratch::new("pull-gap");
    let local = scratch.file("payload.bin");
    let mut conn = daemon.connect();
    let error = file::pull(
        &mut conn,
        "/data/local/tmp/payload.bin",
        &local,
        &mut |_, _| {},
    )
    .expect_err("a gap is an error");
    assert!(
        matches!(error, FileError::FrameGap { expected: 4, .. }),
        "{error:?}"
    );
    assert!(!local.exists(), "nothing is committed");
    assert_eq!(
        scratch.entries(),
        Vec::<String>::new(),
        "no part file is left"
    );
}

#[test]
fn pull_disconnect_keeps_the_previous_file() {
    let daemon = FakeDaemon::start(|io| {
        let (init, _) = io.recv();
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(4096));
        let (begin, _) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        io.send(channel, CMD_FILE_DATA, &data_frame(0, b"partial", 0));
        io.close();
    });
    let scratch = Scratch::new("pull-drop");
    let local = scratch.file("payload.bin");
    std::fs::write(&local, b"previous").expect("write previous");
    let mut conn = daemon.connect();
    let error = file::pull(
        &mut conn,
        "/data/local/tmp/payload.bin",
        &local,
        &mut |_, _| {},
    )
    .expect_err("a dropped transfer is an error");
    assert!(
        matches!(error, FileError::Transport(_) | FileError::Device(_)),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&local).expect("read previous"), b"previous");
    assert_eq!(
        scratch.entries(),
        vec![tmp_name(&local)],
        "no part file is left"
    );
}

#[test]
fn pull_accepts_an_empty_file() {
    let daemon = FakeDaemon::start(|io| {
        let (init, _) = io.recv();
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(0));
        let (begin, _) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        let (finish, payload) = io.recv();
        assert_eq!(finish.command_flag, CMD_FILE_FINISH);
        assert_eq!(payload, vec![1]);
        io.send(channel, CMD_FILE_FINISH, &[0]);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let scratch = Scratch::new("pull-empty");
    let local = scratch.file("empty.bin");
    let mut conn = daemon.connect();
    let report = file::pull(
        &mut conn,
        "/data/local/tmp/empty.bin",
        &local,
        &mut |_, _| {},
    )
    .expect("empty transfer succeeds");
    assert_eq!(report.bytes, 0);
    assert_eq!(
        std::fs::read(&local).expect("read destination"),
        Vec::<u8>::new()
    );
}

#[test]
fn pull_rejects_a_compressed_frame() {
    let daemon = FakeDaemon::start(|io| {
        let (init, _) = io.recv();
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(4));
        let (begin, _) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        io.send(channel, CMD_FILE_DATA, &data_frame(0, b"abcd", 1));
    });
    let scratch = Scratch::new("pull-lz4");
    let local = scratch.file("payload.bin");
    let mut conn = daemon.connect();
    let error = file::pull(
        &mut conn,
        "/data/local/tmp/payload.bin",
        &local,
        &mut |_, _| {},
    )
    .expect_err("compression is not implemented");
    assert!(matches!(error, FileError::Unsupported(_)), "{error:?}");
    assert!(!local.exists());
}

#[test]
fn pull_surfaces_the_device_refusal_text() {
    let daemon = FakeDaemon::start(|io| {
        let (init, _) = io.recv();
        let channel = init.channel_id;
        let mut failure = vec![MSG_FAIL];
        failure.extend_from_slice(b"Error opening file: No such file or directory");
        io.send(channel, CMD_KERNEL_ECHO, &failure);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let scratch = Scratch::new("pull-missing");
    let local = scratch.file("payload.bin");
    let mut conn = daemon.connect();
    let error = file::pull(
        &mut conn,
        "/data/local/tmp/missing.bin",
        &local,
        &mut |_, _| {},
    )
    .expect_err("a refusal is an error");
    match error {
        FileError::Device(text) => assert!(text.contains("No such file"), "{text}"),
        other => panic!("expected a device refusal, got {other:?}"),
    }
    assert!(!local.exists());
}

#[test]
fn pull_rejects_an_unsafe_device_path() {
    let daemon = FakeDaemon::start(|_io| {});
    let scratch = Scratch::new("pull-badpath");
    let local: &Path = &scratch.file("payload.bin");
    let mut conn = daemon.connect();
    let error = file::pull(&mut conn, "a\"b", local, &mut |_, _| {})
        .expect_err("a quote would split the daemon's command line");
    assert!(matches!(error, FileError::InvalidArgument(_)), "{error:?}");
}
