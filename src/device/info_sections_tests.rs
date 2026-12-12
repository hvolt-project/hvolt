//! `device info --<view>` tests: the exact hidumper argv per section, pid targeting, the raw text
//! kept on a refusal, the semantic readings the sections yield, and the default command making no
//! hidumper call at all.

use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::info::{self, InfoReport, SectionSet};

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
        ..SectionSet::default()
    };
    let rows = set.requested();
    assert_eq!(
        rows.iter().map(|row| row.name).collect::<Vec<_>>(),
        vec!["services", "cpu", "memory", "network", "storage", "ipc"]
    );
    assert_eq!(rows[0].argv, vec!["hidumper", "-ls"]);
    assert_eq!(rows[1].argv, vec!["hidumper", "--cpuusage"]);
    assert_eq!(rows[2].argv, vec!["hidumper", "--mem"]);
    assert_eq!(rows[3].argv, vec!["hidumper", "--net"]);
    assert_eq!(rows[4].argv, vec!["hidumper", "--storage"]);
    // A bare `hidumper --ipc` is refused by the device ("ipc stat cmd args invalid"); the
    // read-only all-process form carries both the target selector and the stat mode.
    assert_eq!(rows[5].argv, vec!["hidumper", "--ipc", "-a", "--stat"]);
    assert_eq!(rows[5].source, "hidumper --ipc -a --stat");
    assert_eq!(rows[0].source, "hidumper -ls");
    assert!(!SectionSet::default().any());
}

#[test]
fn cpufreq_sa_mem_smaps_and_zip_have_their_documented_argv() {
    let set = SectionSet {
        cpufreq: true,
        sa: Some("RenderService".to_string()),
        mem_smaps_pid: Some(3456),
        ..SectionSet::default()
    };
    let rows = set.requested();
    let argv: Vec<&Vec<String>> = rows.iter().map(|row| &row.argv).collect();
    assert_eq!(
        argv,
        vec![
            &vec!["hidumper".to_string(), "--cpufreq".to_string()],
            &vec![
                "hidumper".to_string(),
                "-s".to_string(),
                "RenderService".to_string()
            ],
            &vec![
                "hidumper".to_string(),
                "--mem-smaps".to_string(),
                "3456".to_string()
            ],
        ]
    );
    assert_eq!(rows[1].source, "hidumper -s RenderService");
    assert_eq!(rows[2].source, "hidumper --mem-smaps 3456");
}

#[test]
fn the_pid_targets_the_per_process_views_only() {
    let set = SectionSet {
        cpu: true,
        memory: true,
        network: true,
        storage: true,
        ipc: true,
        pid: Some(27336),
        ..SectionSet::default()
    };
    let rows = set.requested();
    assert_eq!(rows[0].argv, vec!["hidumper", "--cpuusage", "27336"]);
    assert_eq!(rows[1].argv, vec!["hidumper", "--mem", "27336"]);
    assert_eq!(rows[2].argv, vec!["hidumper", "--net", "27336"]);
    assert_eq!(rows[3].argv, vec!["hidumper", "--storage", "27336"]);
    assert_eq!(rows[4].argv, vec!["hidumper", "--ipc", "27336", "--stat"]);
    assert_eq!(rows[1].source, "hidumper --mem 27336");
    // A pid with nothing to target is a usage error before any device call.
    let error = SectionSet {
        pid: Some(27336),
        ..SectionSet::default()
    }
    .validate()
    .expect_err("no view");
    assert!(error.contains("--cpu"), "{error}");
}

#[test]
fn zip_appends_to_each_view_and_stands_alone_without_one() {
    let rows = SectionSet {
        services: true,
        zip: true,
        ..SectionSet::default()
    }
    .requested();
    assert_eq!(rows[0].argv, vec!["hidumper", "-ls", "--zip"]);
    assert_eq!(rows[0].source, "hidumper -ls --zip");
    let alone = SectionSet {
        zip: true,
        ..SectionSet::default()
    }
    .requested();
    assert_eq!(alone.len(), 1);
    assert_eq!(alone[0].name, "zip");
    assert_eq!(alone[0].argv, vec!["hidumper", "--zip"]);
}

#[test]
fn the_zip_result_path_is_read_from_the_device_answer() {
    let path = info::zip_result_path(
        "100%,[-],The result is:/data/log/hidumper/20250622-120444-166.zip\n",
    );
    assert_eq!(
        path.as_deref(),
        Some("/data/log/hidumper/20250622-120444-166.zip")
    );
    assert!(info::zip_result_path("hidumper: failed").is_none());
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
        &SectionSet {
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
        &SectionSet {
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
        &SectionSet {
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
fn a_zip_section_says_it_wrote_on_the_device() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'--zip'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"100%,[-],The result is:/data/log/hidumper/20250622-120444-166.zip\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let sections = info::collect_sections(
        &mut conn,
        &SectionSet {
            zip: true,
            ..SectionSet::default()
        },
        IDLE,
    )
    .expect("sections");
    let warning = sections[0].warning.as_deref().unwrap_or("");
    assert!(warning.contains("/data/log/hidumper"), "{warning}");
    let mut report = InfoReport::default();
    info::apply_semantics(&mut report, &sections);
    assert!(report.fields.iter().any(|field| {
        field.key == "zip_path" && field.value.contains("20250622-120444-166.zip")
    }));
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
    let sections = info::collect_sections(&mut conn, &SectionSet::default(), IDLE)
        .expect("no sections means no work");
    assert!(sections.is_empty());
}

#[test]
fn cpufreq_readings_become_fields_with_the_command_that_produced_them() {
    // The documented `hidumper --cpufreq` shape (dev/dfx/hidumper.md §Querying CPU Frequency).
    let raw = "-------------------------------[cpufreq]-------------------------------\n\
               \n\
               cmd is: cat /sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_cur_freq\n\
               \n\
               1018000\n\
               \n\
               cmd is: cat /sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq\n\
               \n\
               1530000\n";
    let cores = info::parse_cpufreq(raw);
    assert_eq!(cores.len(), 1);
    assert_eq!(cores[0].core, 0);
    assert_eq!(cores[0].cur_khz, Some(1_018_000));
    assert_eq!(cores[0].max_khz, Some(1_530_000));
}

#[test]
fn hidumper_semantics_become_report_fields() {
    // Frames are the documented ones: `--cpuusage`, `--mem` and `-ls` (dev/dfx/hidumper.md).
    let cpu = info::InfoSection {
        name: "cpu".to_string(),
        source: "hidumper --cpuusage".to_string(),
        argv: vec!["hidumper".to_string(), "--cpuusage".to_string()],
        raw: "Load average: 12.1 / 12.2 / 12.1; the cpu load average in 1 min, 5 min and 15 min\n\
              Total: 6.38%; User Space: 2.57%; Kernel Space: 3.81%; iowait: 0.02%; irq: 0.14%; idle: 93.46%\n"
            .to_string(),
        bytes: 0,
        missing: false,
        warning: None,
    };
    let memory = info::InfoSection {
        name: "memory".to_string(),
        source: "hidumper --mem".to_string(),
        argv: vec!["hidumper".to_string(), "--mem".to_string()],
        raw: "      Total RAM:15803612 kB\n       Free RAM:10287099 kB (3999535 cached + 6287564 free)\n       Used RAM:3961668 kB (3163324 total pss + 798344 kernel)\n       Lost RAM:2086013 kB\n"
            .to_string(),
        bytes: 0,
        missing: false,
        warning: None,
    };
    let services = info::InfoSection {
        name: "services".to_string(),
        source: "hidumper -ls".to_string(),
        argv: vec!["hidumper".to_string(), "-ls".to_string()],
        raw: "System ability list:\nSystemAbilityManager  RenderService  AbilityManagerService\nDataObserverMgr  BundleMgr\n"
            .to_string(),
        bytes: 0,
        missing: false,
        warning: None,
    };
    let mut report = InfoReport::default();
    info::apply_semantics(&mut report, &[cpu, memory, services]);
    let get = |key: &str| {
        report
            .fields
            .iter()
            .find(|field| field.key == key)
            .map(|field| (field.value.clone(), field.source.clone()))
    };
    assert_eq!(
        get("cpu_total_pct"),
        Some(("6.38".to_string(), "hidumper --cpuusage".to_string()))
    );
    assert_eq!(
        get("load1"),
        Some(("12.1".to_string(), "hidumper --cpuusage".to_string()))
    );
    assert_eq!(
        get("mem_ram_total_kb"),
        Some(("15803612".to_string(), "hidumper --mem".to_string()))
    );
    assert_eq!(
        get("mem_ram_cached_kb"),
        Some(("3999535".to_string(), "hidumper --mem".to_string()))
    );
    assert_eq!(
        get("sa_count"),
        Some(("5".to_string(), "hidumper -ls".to_string()))
    );
}

#[test]
fn mem_smaps_rows_are_summed_and_counted() {
    // The documented `hidumper --mem-smaps <pid>` table shape.
    let raw = "                                    Shared      Shared      Private     Private\n\
               Size        Rss         Pss         Clean       Dirty       Clean       Dirty       Swap        SwapPss     Counts      Category                         Name\n\
               16          0           0           0           0           0           0           4           4           3           FilePage other                   [anon]\n\
               8           8           8           0           0           8           0           0           0           1           FilePage other                   /bin/init\n\
               2048        52          0           0           52          0           0           0           0           1           dev                              /dev/x\n";
    let (rows, rss, pss) = info::parse_mem_smaps(raw);
    assert_eq!(rows, 3);
    assert_eq!(rss, 60);
    assert_eq!(pss, 8);
    assert_eq!(info::parse_sa_count("hidumper: permission denied\n"), None);
}

#[test]
fn cluster_prune_and_jsheap_views_name_their_hidumper_argv() {
    let list = SectionSet {
        list_clusters: true,
        ..SectionSet::default()
    };
    assert_eq!(list.requested()[0].name, "list-clusters");
    assert_eq!(list.requested()[0].argv, vec!["hidumper", "-lc"]);
    assert_eq!(list.requested()[0].source, "hidumper -lc");

    let all = SectionSet {
        all_clusters: true,
        ..SectionSet::default()
    };
    assert_eq!(all.requested()[0].argv, vec!["hidumper", "-c"]);
    assert_eq!(all.requested()[0].source, "hidumper -c");

    let some = SectionSet {
        cluster_labels: vec!["base".to_string(), "system".to_string()],
        ..SectionSet::default()
    };
    assert_eq!(
        some.requested()[0].argv,
        vec!["hidumper", "-c", "base", "system"]
    );

    let prune = SectionSet {
        memory: true,
        prune: true,
        ..SectionSet::default()
    };
    assert_eq!(
        prune.requested()[0].argv,
        vec!["hidumper", "--mem", "--prune"]
    );

    let prune_pid = SectionSet {
        memory: true,
        prune: true,
        pid: Some(7),
        ..SectionSet::default()
    };
    assert_eq!(
        prune_pid.requested()[0].argv,
        vec!["hidumper", "--mem", "7", "--prune"]
    );

    let heap = SectionSet {
        mem_jsheap_pid: Some(42),
        ..SectionSet::default()
    };
    assert_eq!(heap.requested()[0].name, "mem-jsheap");
    assert_eq!(
        heap.requested()[0].argv,
        vec!["hidumper", "--mem-jsheap", "42"]
    );
}

#[test]
fn new_info_views_validate_their_combinations() {
    assert!(SectionSet {
        list_clusters: true,
        all_clusters: true,
        ..SectionSet::default()
    }
    .validate()
    .is_err());
    assert!(SectionSet {
        all_clusters: true,
        cluster_labels: vec!["base".to_string()],
        ..SectionSet::default()
    }
    .validate()
    .is_err());
    assert!(SectionSet {
        prune: true,
        ..SectionSet::default()
    }
    .validate()
    .is_err());
    assert!(SectionSet {
        mem_jsheap_pid: Some(0),
        ..SectionSet::default()
    }
    .validate()
    .is_err());
    assert!(SectionSet {
        memory: true,
        prune: true,
        ..SectionSet::default()
    }
    .validate()
    .is_ok());
}
