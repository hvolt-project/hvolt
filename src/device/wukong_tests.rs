//! `device monkey` tests: the `wukong exec` argv, the device's own argument rules, and the
//! injection licence (a refused plan must not be able to reach a device).

use std::net::TcpListener;
use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::wukong::{self, InjectionGrant, MonkeyError, MonkeySpec};

const IDLE: Duration = Duration::from_secs(5);

fn spec(iterations: Option<u32>, duration_s: Option<u64>) -> MonkeySpec {
    MonkeySpec {
        bundle: "com.example.demo".to_string(),
        seed: Some(12345),
        iterations,
        duration_s,
        interval_ms: 200,
        screenshots: false,
        bw_check: false,
    }
}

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
fn the_argv_is_the_documented_wukong_exec_form() {
    let grant = InjectionGrant::from_flag(true).expect("explicit flag mints the licence");
    let count = wukong::plan(&spec(Some(50), None), Some(&grant)).expect("count plan");
    assert_eq!(
        count.argv(),
        vec![
            "wukong",
            "exec",
            "-b",
            "com.example.demo",
            "-s",
            "12345",
            "-c",
            "50",
            "-i",
            "200"
        ]
    );
    let timed = wukong::plan(&spec(None, Some(120)), Some(&grant)).expect("time plan");
    assert_eq!(
        timed.argv(),
        vec![
            "wukong",
            "exec",
            "-b",
            "com.example.demo",
            "-s",
            "12345",
            "-T",
            "2",
            "-i",
            "200"
        ]
    );
    // `-B` implies the screenshot flag on the device; the plan keeps both switches explicit.
    let mut flags = spec(Some(5), None);
    flags.screenshots = true;
    flags.bw_check = true;
    let flags = wukong::plan(&flags, Some(&grant)).expect("flag plan");
    assert_eq!(
        flags.argv(),
        vec![
            "wukong",
            "exec",
            "-b",
            "com.example.demo",
            "-s",
            "12345",
            "-c",
            "5",
            "-i",
            "200",
            "-I",
            "-B"
        ]
    );
    assert_eq!(
        wukong::monkey_minutes(1),
        1,
        "a short bound still runs once"
    );
    assert_eq!(wukong::monkey_minutes(60), 1);
    assert_eq!(wukong::monkey_minutes(61), 2);
}

#[test]
fn a_plan_without_the_licence_is_refused_without_touching_a_socket() {
    // A loopback listener stands in for the daemon: if the refusal path connected, `accept`
    // would return it instead of `WouldBlock`.
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    match wukong::plan(&spec(Some(10), None), None) {
        Err(MonkeyError::Refused(text)) => assert!(text.contains("--allow-input"), "{text}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
        "a refused plan must not open a connection"
    );
    assert!(
        InjectionGrant::from_flag(false).is_none(),
        "no flag, no licence"
    );
}

#[test]
fn the_device_argument_rules_are_checked_before_the_device() {
    let grant = InjectionGrant::from_flag(true).expect("licence");
    // `-c` and `-T` are mutually exclusive (the device answers PARAM_COUNT_TIME_ERROR).
    assert!(matches!(
        wukong::plan(&spec(Some(10), Some(60)), Some(&grant)),
        Err(MonkeyError::Usage(text)) if text.contains("mutually exclusive")
    ));
    // One bound is required (`CheckVaildityCmd`: "you must specify an option at least").
    assert!(matches!(
        wukong::plan(&spec(None, None), Some(&grant)),
        Err(MonkeyError::Usage(text)) if text.contains("needs a bound")
    ));
    // A bad bundle name never reaches the device.
    let mut bad = spec(Some(10), None);
    bad.bundle = "--allow-input".to_string();
    assert!(matches!(
        wukong::plan(&bad, Some(&grant)),
        Err(MonkeyError::Usage(_))
    ));
    let mut zero = spec(Some(0), None);
    zero.iterations = Some(0);
    assert!(matches!(
        wukong::plan(&zero, Some(&grant)),
        Err(MonkeyError::Usage(text)) if text.contains("-c is 1..=")
    ));
    let mut long = spec(None, Some(wukong::MAX_DURATION_S + 1));
    long.duration_s = Some(wukong::MAX_DURATION_S + 1);
    assert!(matches!(
        wukong::plan(&long, Some(&grant)),
        Err(MonkeyError::Usage(text)) if text.contains("-T is 1..=")
    ));
    let mut interval = spec(Some(1), None);
    interval.interval_ms = 0;
    assert!(matches!(
        wukong::plan(&interval, Some(&grant)),
        Err(MonkeyError::Usage(text)) if text.contains("-i is 1..=")
    ));
}

#[test]
fn a_completed_run_keeps_the_argv_the_device_saw_and_the_report_dir() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in [
            "'wukong'",
            "'exec'",
            "'-b'",
            "'com.example.demo'",
            "'-s'",
            "'12345'",
            "'-c'",
            "'10'",
            "'-i'",
            "'200'",
        ] {
            assert!(command.contains(token), "{token} missing from {command}");
        }
        shell_reply(
            io,
            channel,
            &command,
            b"report path: /data/local/tmp/wukong/report\nexit main\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let mut grant = InjectionGrant::from_flag(true).expect("licence");
    let plan = wukong::plan(&spec(Some(10), None), Some(&grant)).expect("plan");
    let run = wukong::execute(&mut conn, &plan, &mut grant, IDLE).expect("the run completes");
    assert_eq!(run.bundle, "com.example.demo");
    assert_eq!(run.report_dir, "/data/local/tmp/wukong/report");
    assert!(run.output.contains("exit main"));
}

#[test]
fn a_bad_argument_list_on_the_device_is_a_remote_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"error: option '-i' requires a value.\nusage: wukong exec [<arguments>]\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let mut grant = InjectionGrant::from_flag(true).expect("licence");
    let plan = wukong::plan(&spec(Some(10), None), Some(&grant)).expect("plan");
    match wukong::execute(&mut conn, &plan, &mut grant, IDLE) {
        Err(MonkeyError::Remote(text)) => assert!(text.contains("requires a value"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_non_developer_device_is_a_permission_error_with_its_own_sentence() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"Not a development mode state, please check device mode.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let mut grant = InjectionGrant::from_flag(true).expect("licence");
    let plan = wukong::plan(&spec(Some(1), None), Some(&grant)).expect("plan");
    match wukong::execute(&mut conn, &plan, &mut grant, IDLE) {
        Err(MonkeyError::Permission(text)) => assert!(text.contains("developer mode"), "{text}"),
        other => panic!("expected a permission error, got {other:?}"),
    }
}
