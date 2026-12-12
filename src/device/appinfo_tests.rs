//! `device app info/list` tests: the real `bm dump` turn (`<bundle>:` + JSON) and the list
//! shapes, plus the argv the device must see. Nothing is installed or removed here.

use std::time::Duration;

use super::appinfo::{self, AppError};
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};

const IDLE: Duration = Duration::from_secs(5);

const INFO_TEXT: &str = r#"com.example.native_demo:
{
    "appId": "com.example.native_demo_BDiK",
    "appIdentifier": "6918749897224094858",
    "applicationInfo": {
        "bundleName": "com.example.native_demo",
        "codePath": "/data/app/el1/bundle/public/com.example.native_demo",
        "uid": 20020333,
        "vendor": "example",
        "versionCode": 1000001,
        "versionName": "1.0.1"
    },
    "hapModuleInfos": [
        {
            "abilityInfos": [
                {
                    "label": "$string:EntryAbility_label",
                    "labelId": 16777221,
                    "moduleName": "src",
                    "name": "EntryAbility",
                    "type": 1
                }
            ],
            "moduleName": "src"
        }
    ],
    "firstInstallTime": 1796811070873,
    "updateTime": 1796884177582,
    "versionCode": 1000001,
    "versionName": "1.0.1"
}
"#;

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
fn info_parses_the_real_bundle_line_plus_json_shape() {
    let info = appinfo::parse_info(INFO_TEXT, "com.example.native_demo", 100).expect("info");
    assert_eq!(info.bundle, "com.example.native_demo");
    assert_eq!(info.version_name.as_deref(), Some("1.0.1"));
    assert_eq!(info.version_code, Some(1_000_001));
    assert_eq!(info.uid, Some(20_020_333));
    assert_eq!(info.app_id.as_deref(), Some("com.example.native_demo_BDiK"));
    assert_eq!(
        info.code_path.as_deref(),
        Some("/data/app/el1/bundle/public/com.example.native_demo")
    );
    assert_eq!(info.vendor.as_deref(), Some("example"));
    assert_eq!(info.update_time, Some(1_796_884_177_582));
    assert_eq!(info.first_install_time, Some(1_796_811_070_873));
    assert_eq!(info.user_id, 100);
    assert_eq!(info.modules, vec!["src".to_string()]);
    assert_eq!(info.abilities.len(), 1);
    let ability = &info.abilities[0];
    assert_eq!(ability.name, "EntryAbility");
    assert_eq!(ability.module.as_deref(), Some("src"));
    assert_eq!(ability.kind.as_deref(), Some("1"));
    assert_eq!(ability.label_id, Some(16_777_221));
}

#[test]
fn info_argv_is_bm_dump_n_with_the_user_id() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'bm'"), "{command}");
        assert!(command.contains("'dump'"), "{command}");
        assert!(command.contains("'-n'"), "{command}");
        assert!(command.contains("'com.example.native_demo'"), "{command}");
        assert!(
            command.contains("'-u'") && command.contains("'100'"),
            "{command}"
        );
        shell_reply(io, channel, &command, INFO_TEXT.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let info = appinfo::info(&mut conn, "com.example.native_demo", 100, IDLE).expect("info");
    assert_eq!(info.bundle, "com.example.native_demo");
}

#[test]
fn info_user_id_is_passed_through() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-u'") && command.contains("'120'"),
            "{command}"
        );
        shell_reply(io, channel, &command, INFO_TEXT.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let info = appinfo::info(&mut conn, "com.example.native_demo", 120, IDLE).expect("info");
    assert_eq!(info.user_id, 120);
}

#[test]
fn an_unknown_bundle_keeps_the_bm_error_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"error: failed to get information and the parameters may be wrong.\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    match appinfo::info(&mut conn, "com.example.missing", 100, IDLE) {
        Err(AppError::Remote(text)) => {
            assert!(text.contains("failed to get information"), "{text}")
        }
        other => panic!("expected the bm error, got {other:?}"),
    }
}

#[test]
fn a_bad_bundle_name_is_refused_before_the_device() {
    let daemon = FakeDaemon::start(|io| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, b"", 0);
        }));
    });
    let mut conn = daemon.connect();
    match appinfo::info(&mut conn, "bad bundle", 100, IDLE) {
        Err(AppError::Usage(text)) => assert!(text.contains("bundle name"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
}

#[test]
fn list_parses_bare_lines_and_bundle_name_lines() {
    let text =
        "com.example.native_demo\nbundleName: com.ohos.sceneboard, uid: 20010000, versionCode: 1\n";
    let list = appinfo::parse_list(text).expect("list");
    assert_eq!(list.bundles.len(), 2);
    assert_eq!(list.bundles[0].bundle, "com.example.native_demo");
    assert_eq!(list.bundles[1].bundle, "com.ohos.sceneboard");
    assert_eq!(list.bundles[1].uid, Some(20_010_000));
    assert_eq!(list.bundles[1].version_code, Some(1));
}

#[test]
fn list_parses_a_json_array() {
    let text = r#"[{"bundleName":"com.example.demo","versionCode":1000000,"uid":20020331}]"#;
    let list = appinfo::parse_list(text).expect("list");
    assert_eq!(list.bundles.len(), 1);
    assert_eq!(list.bundles[0].bundle, "com.example.demo");
    assert_eq!(list.bundles[0].version_code, Some(1_000_000));
}

#[test]
fn an_empty_listing_is_a_protocol_error() {
    assert!(matches!(
        appinfo::parse_list("   "),
        Err(AppError::Protocol(_))
    ));
    assert!(matches!(
        appinfo::parse_list("[]"),
        Err(AppError::Protocol(_))
    ));
}

#[test]
fn list_argv_is_bm_dump_a() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'bm'") && command.contains("'-a'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"com.example.demo\ncom.ohos.sceneboard\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let list = appinfo::list(&mut conn, IDLE).expect("list");
    assert_eq!(list.bundles.len(), 2);
    assert_eq!(list.bundles[0].bundle, "com.example.demo");
}
