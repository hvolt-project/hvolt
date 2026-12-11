//! `device media ls` tests: exact argv, the Photo-subtree guard, ls -l parsing and errors.

use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::media_ls::{self, MediaError};

const IDLE: Duration = Duration::from_secs(5);
const ROOT: &str = "/storage/media/local/files/Photo";

const LISTING: &str = "drwxrwx--x 2 user_data_rw user_data_rw 4096 2026-12-03 15:38 2\ndrwxrwx--x 2 user_data_rw user_data_rw 3440 2026-12-05 12:12 11\n-rw-rw---- 1 user_data_rw user_data_rw 6912713 2026-06-19 15:45 IMG_1781855162_018.heic\n-rw-rw---- 1 user_data_rw user_data_rw 5670397 2026-06-13 15:45 My Photo.jpg\n";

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
fn collect_runs_mediatool_ls_and_parses_dirs_and_files() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in [
            "'mediatool'",
            "'ls'",
            "'-l'",
            "'/storage/media/local/files/Photo'",
        ] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        assert!(
            !command.contains("recv") && !command.contains("delete") && !command.contains("query")
        );
        shell_reply(io, channel, &command, LISTING.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let listing = media_ls::collect(&mut conn, ROOT, IDLE).expect("collect");
    assert_eq!(listing.path, ROOT);
    assert_eq!(listing.argv, vec!["mediatool", "ls", "-l", ROOT]);
    assert_eq!(listing.entries.len(), 4);
    assert!(listing.entries[0].is_dir);
    assert_eq!(listing.entries[0].size, 4096);
    assert_eq!(listing.entries[0].mtime, "2026-12-03 15:38");
    assert_eq!(listing.entries[2].name, "IMG_1781855162_018.heic");
    assert!(!listing.entries[2].is_dir);
    assert_eq!(listing.entries[2].size, 6_912_713);
    assert_eq!(listing.entries[3].name, "My Photo.jpg");
    assert_eq!(listing.raw_count, LISTING.lines().count());
    assert!(!listing.truncated);
}

#[test]
fn the_guard_accepts_the_photo_subtree_and_rejects_everything_else() {
    for ok in [
        "/storage/media/local/files/Photo",
        "/storage/media/100/local/files/Photo",
        "/storage/media/100/local/files/Photo/2",
        "/storage/media/100/local/files/Photo/2/IMG_1.heic",
    ] {
        assert_eq!(media_ls::check_path(ok).expect(ok), ok);
    }
    for bad in [
        "/storage/media",
        "/storage/media/",
        "/storage/media/100/local/files",
        "/storage/media/100/local/files/PhotoX",
        "/storage/media/abc/local/files/Photo",
        "/data/local/tmp",
        "",
    ] {
        assert!(
            matches!(media_ls::check_path(bad), Err(MediaError::Usage(_))),
            "{bad:?} should be refused"
        );
    }
}

#[test]
fn a_path_invalid_failure_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"[FAIL] path invalid: /storage/media/x.\n",
            255,
        );
    });
    let mut conn = daemon.connect();
    match media_ls::collect(&mut conn, ROOT, IDLE) {
        Err(MediaError::Remote(text)) => assert!(text.contains("path invalid"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_permission_denial_and_an_unparseable_body_are_distinct() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /storage/media: Permission denied\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        media_ls::collect(&mut conn, ROOT, IDLE),
        Err(MediaError::Permission(_))
    ));

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"nothing parseable here\n", 0);
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        media_ls::collect(&mut conn, ROOT, IDLE),
        Err(MediaError::Protocol(_))
    ));
}
