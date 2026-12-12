//! Tests for `device info` and `device process`: scripted shell answers, plus the parsers.
//!
//! The device's own text is the fixture: `param get` lines (including the `fail! errNum` a
//! missing key answers), the `uname`/`nproc` trio, `/proc/meminfo`, `df -k /data`, `uptime`, and
//! the `ps -A -o …` table. The point of these tests is the honest split between "field missing"
//! and "command failed".

use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::info;
use super::process;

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

const PARAMS: &str = "const.product.model=PLR-AL00 \n\
const.product.brand=HUAWEI \n\
const.product.name=HUAWEI Mate 70 Pro \n\
const.product.software.version=PLR-AL00 7.0.0.111(SP12C00E111R4P3log) \n\
const.ohos.apiversion=26 \n\
const.product.cpu.abilist=arm64-v8a \n\
const.product.build.type=default \n";

const UNAME: &str = "HongMeng Kernel 1.13.0\naarch64\n8\n";

const MEMINFO: &str = "MemTotal:       15838256 kB\nMemAvailable:    6072320 kB\n";

const DF: &str = "Filesystem                                        1K-blocks      Used Available Use% Mounted on\n\
/dev/block/platform/ee560000.ufs/by-name/userdata 473143296 115887480 357124744  25% /mnt/debugtmp/100/debug_hap/xyz.sudofree.aigis/data/storage/el1/base\n";

const UPTIME: &str = " 23:22:47 up 5 days,  4:19,  0 users,  load average: 12.82, 12.88, 12.70\n";

/// Serve the five information groups in order.
fn serve_info(io: &mut FrameIo, params: &str, uname: &str, meminfo: &str, df: &str, uptime: &str) {
    for expected in ["param get", "uname -r", "MemTotal", "df -k /data", "uptime"] {
        let (channel, command) = shell_call(io);
        assert!(command.contains(expected), "expected {expected}: {command}");
        let body = match expected {
            "param get" => params,
            "uname -r" => uname,
            "MemTotal" => meminfo,
            "df -k /data" => df,
            _ => uptime,
        };
        shell_reply(io, channel, &command, body.as_bytes(), 0);
    }
}

#[test]
fn info_collects_the_real_fields_with_their_sources() {
    let daemon = FakeDaemon::start(|io| serve_info(io, PARAMS, UNAME, MEMINFO, DF, UPTIME));
    let mut conn = daemon.connect();
    let report = info::collect(&mut conn, Some("3DK0124929000096"), IDLE).expect("collect");
    assert_eq!(report.model.as_deref(), Some("PLR-AL00"));
    assert_eq!(report.brand.as_deref(), Some("HUAWEI"));
    assert_eq!(
        report.os_version.as_deref(),
        Some("PLR-AL00 7.0.0.111(SP12C00E111R4P3log)")
    );
    assert_eq!(report.api_version.as_deref(), Some("26"));
    assert_eq!(report.abi.as_deref(), Some("arm64-v8a"));
    assert_eq!(report.build_type.as_deref(), Some("default"));
    assert_eq!(report.serial.as_deref(), Some("3DK0124929000096"));
    assert_eq!(report.kernel.as_deref(), Some("HongMeng Kernel 1.13.0"));
    assert_eq!(report.arch.as_deref(), Some("aarch64"));
    assert_eq!(report.cores, Some(8));
    assert_eq!(report.memory_total_kb, Some(15_838_256));
    assert_eq!(report.memory_available_kb, Some(6_072_320));
    assert_eq!(report.storage_total_kb, Some(473_143_296));
    assert_eq!(report.storage_used_kb, Some(115_887_480));
    assert_eq!(report.storage_available_kb, Some(357_124_744));
    assert_eq!(report.uptime_s, Some(5 * 86_400 + 4 * 3_600 + 19 * 60));
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert!(report
        .fields
        .iter()
        .any(|field| field.key == "model" && field.source == "param get"));
    assert!(report
        .fields
        .iter()
        .any(|field| field.key == "kernel" && field.source == "uname -r"));
}

#[test]
fn info_records_an_unexposed_parameter_as_missing_not_as_a_value() {
    let params = PARAMS.replace(
        "const.product.cpu.abilist=arm64-v8a \n",
        "const.product.cpu.abilist=Get parameter \"const.product.cpu.abilist\" fail! errNum is:106! \n",
    );
    let daemon = FakeDaemon::start(move |io| serve_info(io, &params, UNAME, MEMINFO, DF, UPTIME));
    let mut conn = daemon.connect();
    let report = info::collect(&mut conn, None, IDLE).expect("collect");
    assert_eq!(report.abi, None, "a failed param is not a value");
    let missing = report
        .missing
        .iter()
        .find(|entry| entry.key == "const.product.cpu.abilist")
        .expect("missing entry");
    assert!(
        missing.reason.contains("does not expose"),
        "{}",
        missing.reason
    );
    assert_eq!(report.model.as_deref(), Some("PLR-AL00"));
}

#[test]
fn info_fails_instead_of_answering_an_empty_success() {
    let daemon = FakeDaemon::start(|io| {
        for _ in 0..5 {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, b"device refused\n", 1);
        }
    });
    let mut conn = daemon.connect();
    match info::collect(&mut conn, None, IDLE) {
        Err(info::InfoError::Remote(text)) => assert!(text.contains("refused"), "{text}"),
        other => panic!("expected a remote failure, got {other:?}"),
    }
}

#[test]
fn parse_df_reads_the_data_row() {
    assert_eq!(
        info::parse_df(DF),
        Some((473_143_296, 115_887_480, 357_124_744))
    );
    assert_eq!(
        info::parse_df("Filesystem 1K-blocks Used Available Use% Mounted on\n"),
        None
    );
}

#[test]
fn parse_uptime_reads_days_and_clock() {
    assert_eq!(
        info::parse_uptime_seconds(UPTIME),
        Some(5 * 86_400 + 4 * 3_600 + 19 * 60)
    );
    assert_eq!(
        info::parse_uptime_seconds(" 09:00:01 up 12 min,  1 user,  load average: 0.1"),
        None,
        "minutes are not assumed"
    );
    assert_eq!(info::parse_uptime_seconds("garbage"), None);
}

#[test]
fn process_list_parses_the_named_columns() {
    let table = "   PID   PPID USER         STAT     RSS     VSZ ARGS\n\
     1      0 root         Ss      6820 2168916 init --second-stage 2752954\n\
     2      0 root         SsL   186992 35148960 [sysmgr-main]\n";
    let daemon = FakeDaemon::start(move |io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("ps") && command.contains("pid,ppid"),
            "{command}"
        );
        shell_reply(io, channel, &command, table.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let entries = process::list(&mut conn, IDLE).expect("list");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].pid, 1);
    assert_eq!(entries[0].ppid, 0);
    assert_eq!(entries[0].user, "root");
    assert_eq!(entries[0].stat, "Ss");
    assert_eq!(entries[0].rss_kb, 6820);
    assert_eq!(entries[0].vsz_kb, 2_168_916);
    assert_eq!(entries[0].args, "init --second-stage 2752954");
    assert_eq!(entries[1].args, "[sysmgr-main]");
}

#[test]
fn process_usage_text_is_a_failure_not_an_empty_list() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"ps: bad -o\n", 0);
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        process::list(&mut conn, IDLE),
        Err(process::ProcessError::Protocol(_))
    ));
}

#[test]
fn process_header_only_is_an_honest_empty_list() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"   PID   PPID USER STAT RSS VSZ ARGS\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let entries = process::list(&mut conn, IDLE).expect("list");
    assert!(entries.is_empty());
}

#[test]
fn process_filter_matches_a_name_or_a_pid() {
    let table = "   PID   PPID USER         STAT     RSS     VSZ ARGS\n\
   100      1 root         Ss       1000 2000 com.example.renderer\n\
   200      1 root         Ss       1000 2000 com.example.other\n";
    let entries = process::parse_ps(table).expect("parse");
    let by_name = process::filter_entries(entries.clone(), "RENDER");
    assert_eq!(by_name.len(), 1);
    assert_eq!(by_name[0].pid, 100);
    let by_pid = process::filter_entries(entries, "200");
    assert_eq!(by_pid.len(), 1);
    assert_eq!(by_pid[0].args, "com.example.other");
}
