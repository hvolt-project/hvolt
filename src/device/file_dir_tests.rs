//! Directory transfer tests: a scripted daemon for the whole walk, and pure parsing tests.
//!
//! The single-file push/pull is already covered by `wire_tests`; these tests pin the plan a
//! directory transfer adds — which shell calls create the tree, which files are skipped as
//! "not older", per-file atomic commits, and one failed file not aborting the rest.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::file::{self, FileError, PushOptions};
use super::file_dir::{self, DirEntry};
use super::hdc_proto::{
    put_str, put_uint, CMD_FILE_BEGIN, CMD_FILE_CHECK, CMD_FILE_DATA, CMD_FILE_FINISH,
    CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO, CMD_KERNEL_ECHO_RAW,
    CMD_UNITY_EXECUTE, FILE_PACKAGE_HEAD,
};

const IDLE: Duration = Duration::from_secs(5);
const MSG_FAIL: u8 = 0;

// ── helpers ──────────────────────────────────────────────────────────────────────────────────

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

/// Answer a `chmod`/`touch` metadata call.
fn shell_ok(io: &mut FrameIo, expect: &str) -> String {
    let (channel, command) = shell_call(io);
    assert!(command.contains(expect), "expected {expect}: {command}");
    shell_reply(io, channel, &command, b"", 0);
    command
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

/// Serve one host→device file push and assert its payload.
fn serve_push(io: &mut FrameIo, expected: &[u8]) -> u32 {
    let (wake, _) = io.recv();
    assert_eq!(
        wake.command_flag,
        super::hdc_proto::CMD_KERNEL_WAKEUP_SLAVETASK
    );
    let (check, payload) = io.recv();
    assert_eq!(check.command_flag, CMD_FILE_CHECK);
    let channel = check.channel_id;
    assert!(!payload.is_empty(), "the transfer config is attached");
    io.send(channel, CMD_FILE_BEGIN, &[0u8; 8]);
    let (data, payload) = io.recv();
    assert_eq!(data.command_flag, CMD_FILE_DATA);
    assert_eq!(
        &payload[FILE_PACKAGE_HEAD..],
        expected,
        "the bytes the client streams"
    );
    let (finish, payload) = io.recv();
    assert_eq!(finish.command_flag, CMD_FILE_FINISH);
    assert_eq!(payload, vec![1]);
    io.send(channel, CMD_FILE_FINISH, &[0]);
    let (close, _) = io.recv();
    assert_eq!(close.command_flag, CMD_KERNEL_CHANNEL_CLOSE);
    channel
}

/// Serve one device→host file pull with `bytes`.
fn serve_pull(io: &mut FrameIo, bytes: &[u8], refuse: bool) {
    let (init, _) = io.recv();
    assert_eq!(init.command_flag, CMD_FILE_INIT);
    let channel = init.channel_id;
    if refuse {
        let mut failure = vec![MSG_FAIL];
        failure.extend_from_slice(b"Error opening file: Permission denied");
        io.send(channel, CMD_KERNEL_ECHO, &failure);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
        return;
    }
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

fn set_mtime(path: &Path, secs: i64) {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open for mtime");
    let time = UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64);
    file.set_times(std::fs::FileTimes::new().set_modified(time))
        .expect("set mtime");
}

// ── parsing ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn parse_entries_reads_find_stat_output() {
    let text = "directory|4096|755|1796738063|./a\n\
                regular file|2|644|1796738063|./a/b.txt\n\
                regular empty file|0|600|1700000000|./empty.txt\n\
                directory|4096|700|1796738063|./nested dir\n";
    let entries = file_dir::parse_entries(text).expect("parse");
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].relative, "a");
    assert!(entries[0].is_dir);
    assert_eq!(entries[1].relative, "a/b.txt");
    assert_eq!(entries[1].size, 2);
    assert_eq!(entries[1].mode, Some(0o644));
    assert_eq!(entries[1].mtime, Some(1796738063));
    assert_eq!(entries[2].relative, "empty.txt");
    assert_eq!(entries[2].size, 0);
    assert_eq!(entries[3].relative, "nested dir");
}

#[test]
fn parse_entries_rejects_a_foreign_line() {
    assert!(matches!(
        file_dir::parse_entries("not-a-stat-line\n"),
        Err(FileError::Protocol(_))
    ));
    assert!(matches!(
        file_dir::parse_entries("directory|1|755|1|absolute\n"),
        Err(FileError::Protocol(_))
    ));
}

#[test]
fn local_entries_lists_dirs_before_files_and_keeps_empty_ones() {
    let scratch = Scratch::new("local-entries");
    let root = scratch.file("tree");
    std::fs::create_dir_all(root.join("nested")).expect("mkdir");
    std::fs::create_dir_all(root.join("empty")).expect("mkdir");
    std::fs::write(root.join("nested/b.txt"), b"ab").expect("write");
    std::fs::write(root.join("top.txt"), b"x").expect("write");
    let entries = file_dir::local_entries(&root).expect("walk");
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry.relative.as_str())
        .collect();
    assert_eq!(names, vec!["empty", "nested", "nested/b.txt", "top.txt"]);
    assert!(entries[0].is_dir && entries[1].is_dir);
    assert!(!entries[2].is_dir);
    assert_eq!(entries[2].size, 2);
}

// ── push ────────────────────────────────────────────────────────────────────────────────────

#[test]
fn push_dir_creates_the_tree_then_streams_every_file() {
    let scratch = Scratch::new("push-dir");
    let root = scratch.file("tree");
    std::fs::create_dir_all(root.join("nested")).expect("mkdir");
    std::fs::create_dir_all(root.join("empty")).expect("mkdir");
    std::fs::write(root.join("nested/b.txt"), b"bbb").expect("write");
    std::fs::write(root.join("a.txt"), b"aa").expect("write");

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("mkdir") && command.contains("-p"),
            "{command}"
        );
        assert!(
            command.contains("tree/nested") && command.contains("tree/empty"),
            "{command}"
        );
        shell_reply(io, channel, &command, b"", 0);

        serve_push(io, b"aa");
        shell_ok(io, "chmod");
        shell_ok(io, "touch");

        serve_push(io, b"bbb");
        shell_ok(io, "chmod");
        shell_ok(io, "touch");
    });
    let mut conn = daemon.connect();
    let report = file_dir::push_dir(
        &mut conn,
        &root,
        "/data/local/tmp/tree",
        &PushOptions::default(),
        false,
        IDLE,
        |_rel, _sent, _total| {},
    )
    .expect("push dir");
    assert_eq!(report.files.len(), 2);
    assert_eq!(report.transferred, 2);
    assert_eq!(report.failed, 0);
    assert_eq!(report.dirs, 2);
    assert_eq!(report.bytes, 5);
    assert!(report.files.iter().all(|file| file.sha256.is_some()));
}

#[test]
fn push_dir_newer_skips_a_copy_the_device_already_has() {
    let scratch = Scratch::new("push-newer");
    let root = scratch.file("tree");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("same.txt"), b"aa").expect("write");
    std::fs::write(root.join("old.txt"), b"cc").expect("write");
    set_mtime(&root.join("same.txt"), 1_700_000_000);
    set_mtime(&root.join("old.txt"), 1_700_000_000);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("find ."), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"regular file|2|644|1800000000|./same.txt\nregular file|1|644|1800000000|./old.txt\n",
            0,
        );
        // No directories in this tree, so the first file call follows the enumeration directly.
        // old.txt is smaller and older on the device, so only it is streamed.
        serve_push(io, b"cc");
        shell_ok(io, "chmod");
        shell_ok(io, "touch");
    });
    let mut conn = daemon.connect();
    let report = file_dir::push_dir(
        &mut conn,
        &root,
        "/data/local/tmp/tree",
        &PushOptions::default(),
        true,
        IDLE,
        |_rel, _sent, _total| {},
    )
    .expect("push dir newer");
    assert_eq!(report.skipped, 1);
    assert_eq!(report.transferred, 1);
    let skipped = report
        .files
        .iter()
        .find(|file| file.status == "skipped")
        .expect("skipped entry");
    assert_eq!(skipped.relative, "same.txt");
    assert!(skipped.reason.is_some());
}

// ── pull ────────────────────────────────────────────────────────────────────────────────────

#[test]
fn pull_dir_recreates_the_tree_files_and_empty_directories() {
    let scratch = Scratch::new("pull-dir");
    let root = scratch.file("out");
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("find ."), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"directory|4096|755|1796738063|./empty\n\
              directory|4096|755|1796738063|./nested\n\
              regular file|2|600|1700000000|./nested/b.txt\n\
              regular file|1|644|1700000000|./top.txt\n",
            0,
        );
        serve_pull(io, b"bb", false);
        serve_pull(io, b"t", false);
    });
    let mut conn = daemon.connect();
    let report = file_dir::pull_dir(
        &mut conn,
        "/data/local/tmp/tree",
        &root,
        false,
        IDLE,
        |_rel, _sent, _total| {},
    )
    .expect("pull dir");
    assert_eq!(report.files.len(), 2);
    assert_eq!(report.transferred, 2);
    assert_eq!(report.dirs, 2);
    assert_eq!(report.bytes, 3);
    assert!(root.join("empty").is_dir(), "empty directory recreated");
    assert_eq!(
        std::fs::read(root.join("nested/b.txt")).expect("read"),
        b"bb"
    );
    assert_eq!(std::fs::read(root.join("top.txt")).expect("read"), b"t");
    let mode = std::fs::metadata(root.join("nested/b.txt"))
        .expect("stat")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "the device mode is applied");
}

#[test]
fn pull_dir_keeps_going_after_one_refused_file() {
    let scratch = Scratch::new("pull-partial");
    let root = scratch.file("out");
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"regular file|2|644|1700000000|./a.txt\nregular file|1|644|1700000000|./b.txt\n",
            0,
        );
        serve_pull(io, b"", true); // a.txt is refused
        serve_pull(io, b"b", false); // b.txt still arrives
    });
    let mut conn = daemon.connect();
    let report = file_dir::pull_dir(
        &mut conn,
        "/data/local/tmp/tree",
        &root,
        false,
        IDLE,
        |_rel, _sent, _total| {},
    )
    .expect("pull dir continues");
    assert_eq!(report.failed, 1);
    assert_eq!(report.transferred, 1);
    let failed = report
        .files
        .iter()
        .find(|file| file.status == "failed")
        .expect("failed entry");
    assert_eq!(failed.relative, "a.txt");
    assert!(failed
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("Permission"));
    assert!(
        !root.join("a.txt").exists(),
        "a refused file is not created"
    );
    assert_eq!(std::fs::read(root.join("b.txt")).expect("read"), b"b");
}

#[test]
fn pull_dir_newer_skips_a_local_file_that_is_not_older() {
    let scratch = Scratch::new("pull-newer");
    let root = scratch.file("out");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("same.txt"), b"aa").expect("write");
    set_mtime(&root.join("same.txt"), 1_800_000_000);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"regular file|2|644|1700000000|./same.txt\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let report = file_dir::pull_dir(
        &mut conn,
        "/data/local/tmp/tree",
        &root,
        true,
        IDLE,
        |_rel, _sent, _total| {},
    )
    .expect("pull newer");
    assert_eq!(report.skipped, 1);
    assert_eq!(report.transferred, 0);
    assert_eq!(std::fs::read(root.join("same.txt")).expect("read"), b"aa");
}

#[test]
fn dir_entry_shape_is_what_the_walk_produces() {
    let entry = DirEntry {
        relative: "a/b.txt".to_string(),
        is_dir: false,
        size: 3,
        mode: Some(0o640),
        mtime: Some(1_700_000_000),
    };
    assert_eq!(entry.relative, "a/b.txt");
    let _ = file::FileError::Timeout;
}

// ── long-tail entry types: symlink/FIFO are refused, never followed or opened ────────────────

#[test]
fn ensure_regular_file_accepts_a_file_and_refuses_symlink_and_fifo() {
    let scratch = Scratch::new("longtail-types");
    let file = scratch.file("plain.txt");
    std::fs::write(&file, b"ok").expect("write");
    file::ensure_regular_file(&file).expect("a regular file passes");

    let link = scratch.file("link");
    std::os::unix::fs::symlink(&file, &link).expect("symlink");
    match file::ensure_regular_file(&link) {
        Err(FileError::Unsupported(text)) => assert!(text.contains("symbolic link"), "{text}"),
        other => panic!("expected a symlink refusal, got {other:?}"),
    }

    let fifo = scratch.file("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(status.success());
    match file::ensure_regular_file(&fifo) {
        Err(FileError::Unsupported(text)) => assert!(text.contains("FIFO"), "{text}"),
        other => panic!("expected a FIFO refusal, got {other:?}"),
    }
}

#[test]
fn pull_refuses_a_device_symlink_before_opening_the_file_channel() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("stat"), "{command}");
        shell_reply(io, channel, &command, b"symbolic link\n", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("longtail-pull-link");
    let out = scratch.file("link_copy");
    let mut progress = |_sent: u64, _total: u64| {};
    match file::pull_checked(
        &mut conn,
        "/data/local/tmp/hvolt-longtail/dev3/dir_link",
        &out,
        IDLE,
        &mut progress,
    ) {
        Err(FileError::Unsupported(text)) => assert!(text.contains("symbolic link"), "{text}"),
        other => panic!("expected a symlink refusal, got {other:?}"),
    }
    assert!(!out.exists());
}

#[test]
fn pull_refuses_a_device_fifo_before_opening_the_file_channel() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("stat"), "{command}");
        shell_reply(io, channel, &command, b"FIFO (named pipe)\n", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("longtail-pull-fifo");
    let out = scratch.file("pipe_copy");
    let mut progress = |_sent: u64, _total: u64| {};
    match file::pull_checked(
        &mut conn,
        "/data/local/tmp/hvolt-longtail/dev2/pipe",
        &out,
        IDLE,
        &mut progress,
    ) {
        Err(FileError::Unsupported(text)) => assert!(text.contains("FIFO"), "{text}"),
        other => panic!("expected a FIFO refusal, got {other:?}"),
    }
    assert!(!out.exists());
}
