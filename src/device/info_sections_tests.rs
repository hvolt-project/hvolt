//! `device info --<view>` tests: the exact hidumper argv per section, the raw text kept on a
//! refusal, and the default command making no hidumper call at all.

use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::info::{self, SectionSet};

const IDLE: Duration = Duration::from_secs(5);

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
fn every_section_names_its_exact_hidumper_argv() {
    let set = SectionSet {
        services: true,
        cpu: true,
        memory: true,
        network: true,
        storage: true,
        ipc: true,
    };
    let rows = set.requested();
    assert_eq!(
        rows.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(),
        vec!["services", "cpu", "memory", "network", "storage", "ipc"]
    );
    assert_eq!(rows[0].2, vec!["hidumper", "-ls"]);
    assert_eq!(rows[1].2, vec!["hidumper", "--cpuusage"]);
    assert_eq!(rows[2].2, vec!["hidumper", "--mem"]);
    assert_eq!(rows[3].2, vec!["hidumper", "--net"]);
    assert_eq!(rows[4].2, vec!["hidumper", "--storage"]);
    assert_eq!(rows[5].2, vec!["hidumper", "--ipc"]);
    assert!(!SectionSet::default().any());
}

#[test]
fn one_section_runs_one_hidumper_call_and_keeps_the_raw_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'hidumper'") && command.contains("'-ls'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"SA list:\n  401: AbilityManagerService\n  460: BundleMgrService\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let sections = info::collect_sections(
        &mut conn,
        SectionSet {
            services: true,
            ..SectionSet::default()
        },
        IDLE,
    )
    .expect("sections");
    assert_eq!(sections.len(), 1);
    let section = &sections[0];
    assert_eq!(section.name, "services");
    assert_eq!(section.source, "hidumper -ls");
    assert_eq!(section.argv, vec!["hidumper", "-ls"]);
    assert!(!section.missing);
    assert!(section.warning.is_none());
    assert!(section.raw.contains("460: BundleMgrService"));
    assert_eq!(section.bytes, section.raw.len() as u64);
}

#[test]
fn a_refused_view_is_missing_with_the_device_text_and_no_fabrication() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'--mem'"), "{command}");
        shell_reply(io, channel, &command, b"hidumper: permission denied\n", 1);
    });
    let mut conn = daemon.connect();
    let sections = info::collect_sections(
        &mut conn,
        SectionSet {
            memory: true,
            ..SectionSet::default()
        },
        IDLE,
    )
    .expect("sections");
    let section = &sections[0];
    assert!(section.missing);
    assert_eq!(
        section.warning.as_deref(),
        Some("hidumper exited 1: hidumper: permission denied")
    );
    assert_eq!(section.raw, "hidumper: permission denied\n");
}

#[test]
fn an_empty_view_is_missing_not_an_empty_success() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"   \n", 0);
    });
    let mut conn = daemon.connect();
    let sections = info::collect_sections(
        &mut conn,
        SectionSet {
            network: true,
            ..SectionSet::default()
        },
        IDLE,
    )
    .expect("sections");
    assert!(sections[0].missing);
    assert!(sections[0]
        .warning
        .as_deref()
        .unwrap_or("")
        .contains("printed nothing"));
}

#[test]
fn the_default_info_makes_no_hidumper_call() {
    let daemon = FakeDaemon::start(|io| {
        // The default `device info` never gets here; a call would be a regression.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, b"", 0);
        }));
    });
    let mut conn = daemon.connect();
    let sections = info::collect_sections(&mut conn, SectionSet::default(), IDLE)
        .expect("no sections means no work");
    assert!(sections.is_empty());
}
