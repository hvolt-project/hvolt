//! `device media delete/export/import` tests: the uri/path guards, the exact device argv and the
//! frame loopback through the fake daemon.

use std::time::Duration;

use super::doc_tools::ToolError;
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::media_ops::{self, MediaImport};

const IDLE: Duration = Duration::from_secs(5);
const ASSET_URI: &str = "file://media/Photo/5537/IMG_1796993932_472/hvolt-probe.png";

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
fn a_delete_uri_must_name_one_asset() {
    for ok in [
        ASSET_URI,
        "file://media/Photo/1/IMG_1743078145_000/MyImage.jpg",
        "file://media/Photo/9/IMG_1/x.y.png",
    ] {
        assert_eq!(media_ops::check_asset_uri(ok).expect(ok), ok);
    }
    for bad in [
        "",
        "   ",
        "all",
        "ALL",
        "file://media/Photo/1",
        "file://media/Photo/1/IMG_1743078145_000",
        "file://media/Photo/1//MyImage.jpg",
        "file://media/Photo/1/../MyImage.jpg",
        "file://media/Photo/1/IMG/../MyImage.jpg",
        "file://media/Photo/1/IMG/MyImage",
        "/storage/media/local/files/Photo/2/IMG_1.heic",
        "file://media/Audio/1/IMG_1.mp3",
        "file://media/Photo/1/IMG_1.png\n",
    ] {
        let error = media_ops::check_asset_uri(bad).expect_err(bad);
        assert!(
            matches!(error, ToolError::Usage(_)),
            "{bad:?} should be a usage error, got {error:?}"
        );
    }
}

#[test]
fn an_export_target_is_one_asset_uri_or_one_photo_file() {
    for ok in [
        ASSET_URI,
        "/storage/media/local/files/Photo/2/IMG_1781855162_018.heic",
        "/storage/media/100/local/files/Photo/2/IMG_1781855162_018.heic",
    ] {
        assert_eq!(media_ops::check_export_target(ok).expect(ok), ok);
    }
    for bad in [
        "",
        "all",
        "/storage/media/local/files/Photo",
        "/storage/media/local/files/Photo/2",
        "/storage/media",
        "/data/local/tmp/out.png",
        "/storage/cloud/100/files/Photo/8/IMG_1.png",
        "file://media/Photo/1",
    ] {
        let error = media_ops::check_export_target(bad).expect_err(bad);
        assert!(
            matches!(error, ToolError::Usage(_)),
            "{bad:?} should be a usage error, got {error:?}"
        );
    }
}

#[test]
fn an_export_dest_must_be_a_file_under_data_local_tmp() {
    for ok in ["/data/local/tmp/out.png", "/data/local/tmp/hvolt/x-y_1.png"] {
        assert_eq!(media_ops::check_export_dest(ok).expect(ok), ok);
    }
    // Surrounding whitespace is trimmed, not a rejection (the value is quoted for the device
    // shell anyway); what matters is the root and the file shape.
    assert_eq!(
        media_ops::check_export_dest("  /data/local/tmp/x.png\n").expect("trimmed"),
        "/data/local/tmp/x.png"
    );
    for bad in [
        "",
        "/data/local/tmp",
        "/data/local/tmp/",
        "/storage/emulated/0/out.png",
        "out.png",
        "./out.png",
        "/data/local/tmp/../out.png",
        "/data/local/tmp/a//b.png",
    ] {
        let error = media_ops::check_export_dest(bad).expect_err(bad);
        assert!(
            matches!(error, ToolError::Usage(_)),
            "{bad:?} should be a usage error, got {error:?}"
        );
    }
}

#[test]
fn an_import_name_keeps_a_library_suffix() {
    for (local, name) in [
        ("hvolt-probe.png", "hvolt-probe.png"),
        ("/data/hongyuncong/dev-media-tmp/probe.PNG", "probe.PNG"),
        ("/x/y/IMG_1.HEIC", "IMG_1.HEIC"),
        ("/x/y/my photo.jpg", "my photo.jpg"),
    ] {
        assert_eq!(
            media_ops::check_import_name(local).expect(local),
            name,
            "{local}"
        );
    }
    for bad in [
        "",
        "/x/y/",
        "/x/y/probe.txt",
        "/x/y/probe",
        "/x/y/probe.",
        "/x/y/.png",
    ] {
        let error = media_ops::check_import_name(bad).expect_err(bad);
        assert!(
            matches!(error, ToolError::Usage(_)),
            "{bad:?} should be a usage error, got {error:?}"
        );
    }
}

#[test]
fn an_album_is_one_visible_directory_name() {
    assert_eq!(media_ops::check_album(None).expect("none"), None);
    assert_eq!(
        media_ops::check_album(Some(" 其它 ")).expect("album"),
        Some("其它".to_string())
    );
    for bad in ["", "  ", "a/b", "..", ".", ".hidden"] {
        let error = media_ops::check_album(Some(bad)).expect_err(bad);
        assert!(
            matches!(error, ToolError::Usage(_)),
            "{bad:?} should be a usage error, got {error:?}"
        );
    }
}

#[test]
fn the_import_destination_is_the_documented_media_fuse_path() {
    assert_eq!(
        media_ops::import_remote_path("/mnt/data/100/media_fuse/Photo", None, "p.png"),
        "/mnt/data/100/media_fuse/Photo/p.png"
    );
    assert_eq!(
        media_ops::import_remote_path("/mnt/data/100/media_fuse/Photo", Some("其它"), "p.png"),
        "/mnt/data/100/media_fuse/Photo/其它/p.png"
    );
}

#[test]
fn media_roots_are_sorted_deduped_and_junk_is_ignored() {
    let text = "ls: /mnt/data/nope/media_fuse/Photo: No such file or directory\n\
                /mnt/data/102/media_fuse/Photo\n\
                /mnt/data/100/media_fuse/Photo\n\
                /mnt/data/abc/media_fuse/Photo\n\
                /mnt/data/100/media_fuse/Video\n\
                /mnt/data/100/other\n\
                /mnt/data/100/media_fuse/Photo\n";
    assert_eq!(
        media_ops::parse_media_roots(text),
        vec![
            (100, "/mnt/data/100/media_fuse/Photo".to_string()),
            (102, "/mnt/data/102/media_fuse/Photo".to_string()),
        ]
    );
    assert!(media_ops::parse_media_roots("").is_empty());
}

#[test]
fn delete_sends_the_exact_asset_uri_and_keeps_the_device_answer() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in ["'mediatool'", "'delete'", ASSET_URI] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        assert!(
            !command.contains(" all"),
            "delete must never generate `all`"
        );
        shell_reply(io, channel, &command, b"[SUCCESS] delete success.\n", 0);
    });
    let mut conn = daemon.connect();
    let result = media_ops::delete(&mut conn, ASSET_URI, IDLE).expect("delete");
    assert_eq!(result.uri, ASSET_URI);
    assert_eq!(result.argv, vec!["mediatool", "delete", ASSET_URI]);
    assert!(result.raw_text.contains("[SUCCESS] delete success."));
    assert_eq!(result.answer, media_ops::DELETE_SUCCESS);
}

#[test]
fn a_missing_asset_is_not_found_and_a_bare_exit_zero_is_not_success() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"[FAIL] uri invalid. uri:file://media/Photo/1/IMG_1/x.png\n",
            255,
        );
    });
    let mut conn = daemon.connect();
    match media_ops::delete(&mut conn, ASSET_URI, IDLE) {
        Err(ToolError::NotFound(text)) => assert!(text.contains("uri invalid"), "{text}"),
        other => panic!("expected a miss, got {other:?}"),
    }

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"delete success.\n", 0);
    });
    let mut conn = daemon.connect();
    match media_ops::delete(&mut conn, ASSET_URI, IDLE) {
        Err(ToolError::Protocol(text)) => assert!(text.contains("success marker"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[test]
fn export_sends_the_exact_target_and_parses_the_exported_path() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in [
            "'mediatool'",
            "'recv'",
            ASSET_URI,
            "'/data/local/tmp/hvolt-probe.png'",
        ] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        shell_reply(
            io,
            channel,
            &command,
            b"Table Name: Photos\n/data/local/tmp/hvolt-probe.png\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let result = media_ops::export(
        &mut conn,
        ASSET_URI,
        "/data/local/tmp/hvolt-probe.png",
        IDLE,
    )
    .expect("export");
    assert_eq!(result.target, ASSET_URI);
    assert_eq!(result.dest, "/data/local/tmp/hvolt-probe.png");
    assert_eq!(
        result.argv,
        vec![
            "mediatool",
            "recv",
            ASSET_URI,
            "/data/local/tmp/hvolt-probe.png"
        ]
    );
    assert_eq!(result.tables, vec!["Photos"]);
    assert_eq!(result.files, vec!["/data/local/tmp/hvolt-probe.png"]);
}

#[test]
fn an_unknown_export_target_is_not_found_and_an_empty_answer_is_protocol() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"[FAIL] recv target invalid: file://media/Photo/1/IMG_1/x.png\n",
            255,
        );
    });
    let mut conn = daemon.connect();
    match media_ops::export(&mut conn, ASSET_URI, "/data/local/tmp/x.png", IDLE) {
        Err(ToolError::NotFound(text)) => assert!(text.contains("recv target invalid"), "{text}"),
        other => panic!("expected a miss, got {other:?}"),
    }

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Table Name: Photos\n", 0);
    });
    let mut conn = daemon.connect();
    match media_ops::export(&mut conn, ASSET_URI, "/data/local/tmp/x.png", IDLE) {
        Err(ToolError::Protocol(text)) => assert!(text.contains("no exported path"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[test]
fn the_media_root_probe_is_one_read_only_glob_and_is_not_guessed() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'sh'"), "{command}");
        assert!(command.contains("media_fuse/Photo"), "{command}");
        assert!(!command.contains("rm "), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"/mnt/data/100/media_fuse/Photo\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    assert_eq!(
        media_ops::resolve_media_root(&mut conn, None, IDLE).expect("root"),
        "/mnt/data/100/media_fuse/Photo"
    );

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"/mnt/data/100/media_fuse/Photo\n/mnt/data/102/media_fuse/Photo\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match media_ops::resolve_media_root(&mut conn, None, IDLE) {
        Err(ToolError::Usage(text)) => {
            assert!(text.contains("--uid"), "{text}");
            assert!(text.contains("100") && text.contains("102"), "{text}");
        }
        other => panic!("expected an ambiguity refusal, got {other:?}"),
    }

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    match media_ops::resolve_media_root(&mut conn, None, IDLE) {
        Err(ToolError::NotFound(text)) => assert!(text.contains("media_fuse/Photo"), "{text}"),
        other => panic!("expected a missing-path error, got {other:?}"),
    }
}

#[test]
fn an_explicit_uid_skips_the_probe() {
    // The script answers nothing: if `--uid` still sent a probe, the write would hit a closed
    // socket and this call would fail instead of returning the path.
    let daemon = FakeDaemon::start(|_io| {});
    let mut conn = daemon.connect();
    assert_eq!(
        media_ops::resolve_media_root(&mut conn, Some(100), IDLE).expect("root"),
        "/mnt/data/100/media_fuse/Photo"
    );
}

#[test]
fn the_import_payload_carries_the_registration_answer() {
    let import = MediaImport {
        local: "/data/hongyuncong/dev-media-tmp/p.png".to_string(),
        filename: "p.png".to_string(),
        album: Some("其它".to_string()),
        root: "/mnt/data/100/media_fuse/Photo".to_string(),
        remote: "/mnt/data/100/media_fuse/Photo/其它/p.png".to_string(),
        bytes: 238,
        sha256: "e09f".to_string(),
        registered: true,
        uri: Some("file://media/Photo/1/IMG_1/p.png".to_string()),
        query_note: None,
    };
    let data = media_ops::import_data(&import);
    assert_eq!(data["schema"], "hvolt.media.import/v1");
    assert_eq!(data["registered"], true);
    assert_eq!(data["bytes"], 238);
    assert_eq!(data["remote"], "/mnt/data/100/media_fuse/Photo/其它/p.png");
}
