// registry: the connection table between commands, their output shapes, their events and the
// capability matrix.
//
// The three-way truth split gives every fact one home: structure and prose will move to the
// clap tree when the CLI is wired (the registry only keys commands by dotted path), output
// shape lives in `shapes`, the support verdict lives in `CAPABILITIES` — and this table only
// connects them: path → capability / shape / event / example. In M0 there is no clap tree yet,
// so `about` temporarily lives here and moves out at the wiring batch.
//
// The support states are the one answer to "这个二进制支持什么": `Supported` (implemented, and
// a self-contained test covers its shape), `Tested` (Supported plus real device/host evidence),
// `Blocked` (a named command that cannot run yet, with a reason), `Untested` (contract
// registered only — claims nothing about behaviour).

use std::fmt;
use std::hash::{Hash, Hasher};

use crate::support::shapes;

/// The support state of a command row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Support {
    Supported,
    Tested,
    Blocked,
    Untested,
}

impl Support {
    /// The identifier result JSON and skill payloads carry.
    pub fn as_str(&self) -> &'static str {
        match self {
            Support::Supported => "supported",
            Support::Tested => "tested",
            Support::Blocked => "blocked",
            Support::Untested => "untested",
        }
    }
}

impl fmt::Display for Support {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a command's target lives: nowhere in particular, or a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetScope {
    None,
    Device,
}

impl TargetScope {
    /// The identifier result JSON and skill payloads carry.
    pub fn as_str(&self) -> &'static str {
        match self {
            TargetScope::None => "none",
            TargetScope::Device => "device",
        }
    }
}

/// One runnable example of the command, without the `hvolt` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Example {
    pub argv: &'static [&'static str],
    pub why: &'static str,
}

/// One command row: the connection itself. Only implemented commands carry `data`, `events`
/// and `examples`; only blocked ones carry a `blocked_reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommandSpec {
    /// Canonical id: the command path joined with `.` — `skill.list`.
    pub path: &'static str,
    /// One-line purpose. M0-only home; the clap tree takes over at the wiring batch.
    pub about: &'static str,
    /// Capability-matrix rows (`CAPABILITIES` ids) this command covers.
    pub capabilities: &'static [&'static str],
    pub support: Support,
    pub target_scope: TargetScope,
    /// The payload shape id in `shapes::SHAPES`; `None` for commands without a payload.
    pub data: Option<&'static str>,
    /// Event ids in `shapes::EVENTS` the command may emit.
    pub events: &'static [&'static str],
    pub examples: &'static [Example],
    /// Why the command cannot run yet; required exactly when `support` is `Blocked`.
    pub blocked_reason: Option<&'static str>,
}

/// One capability row, keyed by the id of its `ALIGNED-CAPABILITIES` line. The verdict is a
/// function of evidence, so M0 ships every row as `Untested`; device and host evidence is what
/// later batches add, not a claim made at registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Capability {
    pub id: &'static str,
    pub title: &'static str,
    pub support: Support,
    pub blocked_reason: Option<&'static str>,
}

/// One leaf of the command tree: what a future clap reflection yields. In M0 the registry is
/// the tree, so [`leaves`] derives these from [`COMMANDS`]; at the wiring batch the body is
/// swapped to the clap walk and [`check_against`] becomes the clap ↔ registry ratchet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    pub path: String,
    pub about: String,
}

/// The command table, in tree order (root leaves, then each domain).
pub static COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        path: "init",
        about: "创建 hvolt 项目",
        ..UNTESTED
    },
    CommandSpec {
        path: "build",
        about: "构建 hvolt.toml 声明的目标",
        capabilities: &["BLD-01", "BLD-03", "BLD-05", "BLD-08", "PKG-07", "ANA-10"],
        ..UNTESTED
    },
    CommandSpec {
        path: "run",
        about: "构建、签名、安装并启动",
        ..UNTESTED
    },
    CommandSpec {
        path: "check",
        about: "校验项目、产物或 SDK，给出通过/失败结论（--fmt 为只读 C/C++ 格式检查）",
        capabilities: &["BLD-06", "BLD-09", "BLD-12", "NAT-03"],
        data: Some("check.fmt.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["check", "--fmt", "--json"],
            why: "SDK clang-format --dry-run --Werror 的只读格式诊断，结果给 data.diagnostics[]",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-TEST-UI-READONLY.md (read-only suites) and
    // M3-INPUT-ACCEPTANCE.md (bounded click/Back, ops_used=2, focus window 11). The full input
    // matrix and monkey remain unproven on device.
    CommandSpec {
        path: "test",
        about: "执行声明的测试套件",
        capabilities: &["DEV-17", "DEV-29", "DEV-30"],
        data: Some("test.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["test", "--allow-input", "--json"],
            why: "一次 --allow-input 授予整轮输入：只读断言、UI 注入与 monkey 共用同一任务令牌，结果给 data.steps[]/data.monkey[]",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "pack",
        about: "不重编译，按声明重新组装产物",
        capabilities: &["PKG-01", "PKG-02", "PKG-03", "PKG-04", "PKG-05", "PKG-10"],
        data: Some("pack.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["pack"],
            why: "上次 build 的中间产物仍在 build/ 时，按 hvolt.toml 重组装并按声明签名",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "sign",
        about: "按声明签名产物",
        capabilities: &["SIG-01", "SIG-02", "SIG-03", "SIG-04", "SIG-06"],
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze",
        about: "只读分析产物，按输入类型自动分派",
        capabilities: &["ANA-01", "ANA-06", "ANA-11", "ANA-12", "PKG-08", "BLD-02"],
        data: Some("analyze.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["analyze", "t.ftrace", "--json"],
            why: "自动识别 trace manifest/.ftrace、perf JSON/CSV 与诊断 tar，结果给 data.kind 与对应摘要",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "doctor",
        about: "环境、权限、依赖与通道诊断",
        ..UNTESTED
    },
    CommandSpec {
        path: "config",
        about: "全局环境与 SSH host 配置（父路径，不可执行）",
        support: Support::Blocked,
        blocked_reason: Some("clap has no `config` leaf; executable leaves are `config.get`, `config.set` and `config.unset`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "config.get",
        about: "显示全部配置值",
        ..UNTESTED
    },
    CommandSpec {
        path: "config.set",
        about: "设置一个配置键",
        ..UNTESTED
    },
    CommandSpec {
        path: "config.unset",
        about: "删除一个配置键",
        ..UNTESTED
    },
    // skill: the machine discovery surface, implemented in `skill`.
    CommandSpec {
        path: "skill.list",
        about: "列出内嵌 skill 文档",
        data: Some("skill.list.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["skill", "list", "--json"],
            why: "机器可读的文档清单（带 registry_hash）",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "skill.show",
        about: "显示一篇内嵌 skill 文档",
        data: Some("skill.show.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["skill", "show", "hvolt-skill"],
            why: "读一篇内嵌文档的机器可读载荷",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "skill.schema",
        about: "返回命令的结果与事件 JSON Schema",
        data: Some("skill.schema.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["skill", "schema", "skill.list"],
            why: "取一条命令的结果 schema",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "skill.capabilities",
        about: "返回命令与能力的支持状态",
        data: Some("skill.capabilities.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["skill", "capabilities"],
            why: "回答这个二进制支持什么、什么还没测",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "skill.check",
        about: "校验命令注册表自身的一致性",
        data: Some("skill.check.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["skill", "check"],
            why: "不跑设备就能验证注册表没有自相矛盾",
        }],
        ..UNTESTED
    },
    // device: every row targets a device.
    CommandSpec {
        path: "device.list",
        about: "完整设备枚举、状态与详情",
        capabilities: &["DEV-01"],
        target_scope: TargetScope::Device,
        data: Some("device.list.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "list", "--json"],
            why: "沿用默认文本口径；JSON 给 devices 数组（serial/state/transport/connection/description/source）与持久目标，`-v` 只加详情不改默认格式",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.connect",
        about: "建立设备连接并落目标配置",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.disconnect",
        about: "断开设备连接",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device disconnect` leaf; only `device connect` exists (probe + persist target), so there is no disconnect path"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.status",
        about: "设备连接与运行状态",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device status` leaf; state is reported by `device list` and `device info`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.wait",
        about: "等待设备可用",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device wait` leaf; no wait-for-ready implementation exists"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.shell",
        about: "非交互执行远端命令（交互 TTY 未实现）",
        capabilities: &["DEV-03", "DEV-27"],
        target_scope: TargetScope::Device,
        data: Some("device.shell.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "shell", "ls", "/data/local/tmp"],
            why: "在设备上执行一条命令，参数边界保留（--json 时带远端退出码）",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.file.push",
        about: "流式上传一个本机文件到设备",
        capabilities: &["DEV-04"],
        target_scope: TargetScope::Device,
        data: Some("device.file.push.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &[
                "device",
                "file",
                "push",
                "out/x.hap",
                "/data/local/tmp/x.hap",
            ],
            why: "边读边发，成功即设备 FINISH 且字节数一致",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.file.pull",
        about: "流式下载一个设备文件到本机（原子落盘）",
        capabilities: &["DEV-04"],
        target_scope: TargetScope::Device,
        data: Some("device.file.pull.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "file", "pull", "/data/local/tmp/x.bin", "./x.bin"],
            why: "失败或中断不替换目标文件（.part + rename）",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.log",
        about: "日志读取、过滤与管理",
        capabilities: &["DEV-06/12"],
        target_scope: TargetScope::Device,
        data: Some("device.log.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &[
                "device",
                "log",
                "--bundle",
                "com.example.demo",
                "--tail",
                "50",
            ],
            why: "设备侧按 bundle 定 pid 后过滤，原始行与结构化事件并存",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.fault",
        about: "故障查询、读取与导出（父路径，不可执行）",
        capabilities: &["DEV-13F"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device fault` leaf; executable leaves are `device.fault.list`, `device.fault.show` and `device.fault.export`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.fault.list",
        about: "列出设备保留的故障记录",
        capabilities: &["DEV-13F"],
        target_scope: TargetScope::Device,
        data: Some("device.fault.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "fault", "list", "-n", "5"],
            why: "先用设备的 dump 接口枚举记录，latest/export 都从这份列表解析目标",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.fault.show",
        about: "读取一条故障记录的正文",
        capabilities: &["DEV-13F"],
        target_scope: TargetScope::Device,
        data: Some("device.fault.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "fault", "show", "latest"],
            why: "latest/记录 id/文件名 → 设备原文；--json 给 record 与 body",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.fault.export",
        about: "把一条故障记录原子导出到本地",
        capabilities: &["DEV-13F"],
        target_scope: TargetScope::Device,
        data: Some("device.fault.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "fault", "export", "latest", "-o", "crash.txt"],
            why: "原子落盘并报告字节数与 sha256；目标已存在时拒绝覆盖",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app",
        about: "安装、卸载、停止与包管理",
        capabilities: &["DEV-05", "DEV-19", "DEV-18"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device app install|uninstall|clear|enable|disable|stop` leaf; live leaves are `device.app.info` / `device.app.list` / `device.app.start` / `device.app.force-stop`; a bundle-level `aa stop` is not evidenced"),
        ..UNTESTED
    },
    CommandSpec {
        path: "push",
        about: "安装项目的签名包（或 --hap 指定的包）",
        capabilities: &["DEV-05"],
        target_scope: TargetScope::Device,
        data: Some("push.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["push", "--hap", "output/entry-signed.hap", "--json"],
            why: "安装结论 + 目标 + 包清单（path/bytes/sha256/bundle/version），字段全部来自真实安装路径与包文件",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.start",
        about: "启动已安装的 bundle（aa start -a <ability> -b <bundle>）",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "start", "com.example.demo", "-a", "EntryAbility", "--json"],
            why: "argv 逐项传递；成功判据是设备输出含 start ability successfully，否则保留 aa 原文",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.force-stop",
        about: "强制停止已安装的 bundle（aa force-stop <bundle>，即应用级 stop）",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "force-stop", "com.example.demo", "--json"],
            why: "aa force-stop 是设备上应用级停止的真实命令；不卸载、不清数据",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.stop",
        about: "应用级 stop（未实现）",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("no confirmed bundle-level `aa stop`: the device's app stop is `aa force-stop` (implemented as device.app.force-stop); `aa stop-service` is service-scoped and device is offline, so this leaf is not guessed"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.info",
        about: "bundle 只读信息（bm dump -n <bundle> -u <user>）",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.info.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "info", "com.example.demo", "--json"],
            why: "bm dump -n 的 JSON 解析出 bundle/version/uid/ability；只读，不安装/卸载/清数据",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.list",
        about: "已安装 bundle 列表（bm dump -a，只读）",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.list.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "list", "--json"],
            why: "bm dump -a 的列表解析；JSON 数组与逐行两种形态都接受，空列表是错误",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-DEVICE-INFO-PROCESS.md.
    CommandSpec {
        path: "device.info",
        about: "系统信息",
        capabilities: &["DEV-13"],
        target_scope: TargetScope::Device,
        data: Some("device.info.data"),
        support: Support::Tested,
        examples: &[
            Example {
                argv: &["device", "info", "--json"],
                why: "型号/OS/ABI/内存逐字段带来源；拿不到的字段进 missing 并给原因",
            },
            Example {
                argv: &["device", "info", "--services", "--cpu", "--memory", "--json"],
                why: "分节只读 hidumper（-ls/--cpuusage/--mem/--net/--storage/--ipc），每节 source/argv/raw/missing/warning；--zip 与 --mem-* 写/调试类不做",
            },
        ],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-DEVICE-DIAG.md.
    CommandSpec {
        path: "device.diag",
        about: "系统信息与日志的一键诊断归档",
        capabilities: &["DEV-08"],
        target_scope: TargetScope::Device,
        data: Some("device.diag.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "diag", "-o", "diag.tar"],
            why: "固定 allowlist 参数 + info/进程/日志/故障元数据；失败段进 manifest，归档原子落盘",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.key",
        about: "设备认证密钥",
        capabilities: &["DEV-10"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device key` leaf; RSA-3072 keys are generated automatically on first connect (`hdc_proto::load_from_home`), with no show/rotate command"),
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-UI-TRACE-PRIMITIVES.md (2,541,704 B, sha256 e216b528…).
    CommandSpec {
        path: "device.trace",
        about: "性能 trace 采集（父路径，不可执行）",
        capabilities: &["DEV-14"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device trace` leaf; the executable leaf is `device.trace.record`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.trace.record",
        about: "按类别/时长/缓冲采集一段 hitrace（带 manifest 与原子落盘）",
        capabilities: &["DEV-14"],
        target_scope: TargetScope::Device,
        data: Some("device.trace.data"),
        support: Support::Tested,
        examples: &[
            Example {
                argv: &["device", "trace", "record", "-c", "sched,freq", "-t", "2", "-o", "t.ftrace"],
                why: "有界 hitrace 窗口 → 本地文件 + manifest（argv/类别/时长/字节/sha256）；超限拒绝而不是截断",
            },
            Example {
                argv: &["device", "trace", "record", "--text", "--trace-clock", "boot", "-t", "1", "-b", "512", "-o", "t.ftrace"],
                why: "只读开关按 hitrace argv 透传（--text/--raw/--trace_clock/--file_size/--total_size/--overwrite/--record/--start_bgsrv）；--trace_level 写系统参数，未实现",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.trace.list",
        about: "列举 hitrace 类别与当前级别阈值（只读）",
        capabilities: &["DEV-14"],
        target_scope: TargetScope::Device,
        data: Some("device.trace.list.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "trace", "list", "--json"],
            why: "hitrace -l 的类别表 + hitrace --get_level 的阈值；不开始采集、不改系统状态",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-PERF-SAMPLE.md.
    CommandSpec {
        path: "device.media.ls",
        about: "只读列举系统媒体目录（mediatool ls -l，Photo 子树；不 recv/delete/query）",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        data: Some("device.media.ls.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "media", "ls", "--path", "/storage/media/local/files/Photo", "--json"],
            why: "只跑 mediatool ls -l <path>；路径限定 Photo 子树；输出 hvolt.media.ls/v1；零写盘、零 root",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.perf.hlist",
        about: "枚举设备 hiperf 事件类型（只读，无文件；不采集）",
        capabilities: &["DEV-15"],
        target_scope: TargetScope::Device,
        data: Some("device.perf.hlist.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "perf", "hlist", "--json"],
            why: "只跑 hiperf list；输出 hvolt.perf.hlist/v1（source/argv/raw_count/categories/truncated）；不写设备、不采集",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.perf.sp",
        about: "SmartPerf 最小只读切片（SP_daemon -N <n> -c，CPU；设备 data.csv 采后删除）",
        capabilities: &["DEV-30"],
        target_scope: TargetScope::Device,
        data: Some("device.perf.sp.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "perf", "sp", "--samples", "2", "--metrics", "cpu", "--json"],
            why: "运行前拒绝已存在的 data.csv；只跑 SP_daemon -N 2 -c；采后无条件 rm -f data.csv 并核验不存在；输出 hvolt.perf.sp/v1",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.perf",
        about: "采样事件采集与统计（父路径，不可执行）",
        capabilities: &["DEV-15"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device perf` leaf; the executable leaf is `device.perf.sample`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.perf.sample",
        about: "采样 CPU/负载/内存时间序列（JSON/CSV + manifest）",
        capabilities: &["DEV-15"],
        target_scope: TargetScope::Device,
        data: Some("device.perf.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "perf", "sample", "-t", "2", "-i", "500", "-o", "p.json", "--csv"],
            why: "有界只读采样：/proc/stat + meminfo (+loadavg)，JSON/CSV + manifest；设备拒绝的字段留 null 并记边界",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.capture",
        about: "设备截图采集（uitest screenCap → PNG + manifest，原子落盘，不覆盖）",
        capabilities: &["DEV-16"],
        target_scope: TargetScope::Device,
        data: Some("device.capture.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "capture", "-o", "shot.png"],
            why: "uitest screenCap 到临时路径 → hvolt 文件通道拉回 → PNG 头校验 → PNG+manifest；已有文件拒绝覆盖",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-UI-TRACE-PRIMITIVES.md (dumpLayout) and
    // M3-TEST-UI-READONLY.md (selector assertions against a real dump).
    CommandSpec {
        path: "device.ui",
        about: "UI 状态与组件查找（父路径，不可执行）",
        capabilities: &["DEV-29"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device ui` leaf; the executable leaf is `device.ui.dump`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.ui.dump",
        about: "导出当前 UI 布局树（结构化摘要 + 原始 JSON）",
        capabilities: &["DEV-29"],
        target_scope: TargetScope::Device,
        data: Some("device.ui.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "ui", "dump", "-o", "ui.json"],
            why: "uitest dumpLayout 的原始 JSON 落盘，同时给节点数/深度/类型直方图；失败保留设备原文",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-DEVICE-INFO-PROCESS.md.
    CommandSpec {
        path: "device.process",
        about: "进程管理",
        capabilities: &["DEV-18", "DEV-28"],
        target_scope: TargetScope::Device,
        data: Some("device.process.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "process", "--json", "--filter", "render"],
            why: "只读列出进程表；pid/user/stat/rss/vsz/args 结构化",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.param",
        about: "系统参数",
        capabilities: &["DEV-20"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device param` leaf; system-parameter read/write is not implemented (the `device diag` snapshot is not the param tool)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.power",
        about: "电源",
        capabilities: &["DEV-21"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device power` leaf; power mode/wakeup/suspend/timeout is not implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.event",
        about: "公共事件",
        capabilities: &["DEV-22"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device event` leaf; public-event publish/dump is not implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.notification",
        about: "通知",
        capabilities: &["DEV-23"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device notification` leaf; notification dump/setting is not implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.permission",
        about: "权限与令牌",
        capabilities: &["DEV-24"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device permission` leaf; permission/token query and toggle are not implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.media",
        about: "媒体库与媒体文件",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device media` leaf; mediatool subcommands have not been surveyed or implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.admin",
        about: "重启、模式、提权、挂载等授权操作",
        capabilities: &["DEV-11"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("clap has no `device admin` leaf; reboot/mode/mount/smode are not implemented and require per-operation authorization"),
        ..UNTESTED
    },
    // emulator
    CommandSpec {
        path: "emulator.list",
        about: "列出模拟器",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.status",
        about: "模拟器状态",
        capabilities: &["EMU-03/04"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `emulator status` leaf; instance state is reported by `emulator list --details`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.create",
        about: "创建模拟器",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.delete",
        about: "删除模拟器",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.start",
        about: "启动模拟器",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.stop",
        about: "停止模拟器",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.image",
        about: "模拟器镜像管理（单数父路径，不可执行）",
        capabilities: &["EMU-03/04"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `emulator.image` leaf; executable leaves are `emulator.images` and `emulator.images.download`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.images",
        about: "列出模拟器系统镜像（--downloaded 只看已下载）",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.images.download",
        about: "下载一个模拟器系统镜像",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    CommandSpec {
        path: "emulator.license",
        about: "模拟器许可",
        capabilities: &["EMU-03/04"],
        ..UNTESTED
    },
    // deps
    CommandSpec {
        path: "deps.add",
        about: "添加依赖",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps add` leaf; dependency declarations are edited in hvolt.toml, and the implemented paths are `dep sync`/`dep fetch`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.remove",
        about: "移除依赖",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps remove` leaf; declarations are edited in hvolt.toml, and the implemented paths are `dep sync`/`dep fetch`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.update",
        about: "更新依赖",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps update` leaf; no resolver update path is implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.install",
        about: "安装依赖到缓存",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps install` leaf; the implemented install path is `dep sync`/`dep fetch`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.list",
        about: "列出依赖",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.info",
        about: "依赖详情",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps info` leaf; only `deps list`/`deps verify` are implemented"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.check",
        about: "校验依赖一致性",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps check` leaf; the implemented check is `deps verify`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.prune",
        about: "清理无用缓存",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.publish",
        about: "发布依赖包",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `deps publish` leaf; registry publishing is not implemented"),
        ..UNTESTED
    },
    // sdk
    CommandSpec {
        path: "sdk.list",
        about: "列出可用 SDK",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.info",
        about: "SDK 信息",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.install",
        about: "安装 SDK",
        support: Support::Blocked,
        blocked_reason: Some("clap has no `sdk install` leaf; the implemented acquisition path is `sdk download`, `sdk use` and `sdk import`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.use",
        about: "选用 SDK 版本",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.check",
        about: "SDK 目录与清单校验",
        capabilities: &["SIG-08"],
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.sign",
        about: "SDK 目录签名",
        capabilities: &["SIG-08"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `sdk sign` leaf; only `sdk check` is implemented (directory signing/verification absent)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.native",
        about: "托管 LLVM 与原生环境",
        capabilities: &["NAT-01", "NAT-02", "NAT-04"],
        support: Support::Blocked,
        blocked_reason: Some(NATIVE_BLOCKED),
        ..UNTESTED
    },
    // agc: the backend is not part of this build, so every row says so.
    CommandSpec {
        path: "agc.login",
        about: "AGC 登录",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some(AGC_BLOCKED),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.logout",
        about: "AGC 登出",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `agc logout` leaf; the AGC backend is also absent from this build (agc-local overlay)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.whoami",
        about: "AGC 当前账号",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some(AGC_BLOCKED),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.cert",
        about: "AGC 证书管理（父路径，不可执行）",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `agc.cert` leaf; executable leaves are `agc.certs` and `agc.certs.delete`; the AGC backend is also absent (agc-local overlay)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.certs",
        about: "列出 AGC 证书",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some(AGC_BLOCKED),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.certs.delete",
        about: "删除一张 AGC 证书",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some(AGC_BLOCKED),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.device",
        about: "AGC 设备管理（父路径，不可执行）",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `agc.device` leaf; executable leaves are `agc.device.add` and `agc.device.delete`; the AGC backend is also absent (agc-local overlay)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.device.add",
        about: "注册一个设备 UDID",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some(AGC_BLOCKED),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.device.delete",
        about: "删除一条 AGC 设备记录",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some(AGC_BLOCKED),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.profile",
        about: "AGC profile 管理",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `agc profile` leaf; the AGC backend is also absent from this build (agc-local overlay)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.sign",
        about: "AGC 签名",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("clap has no `agc sign` leaf; the AGC backend is also absent from this build (agc-local overlay)"),
        ..UNTESTED
    },
];

/// The capability matrix rows commands declare. Ids are the `ALIGNED-CAPABILITIES` line ids,
/// verbatim (merged lines keep their merged spelling). All rows ship `Untested`: evidence,
/// not registration, is what moves a verdict.
pub static CAPABILITIES: &[Capability] = &[
    Capability {
        id: "DEV-01",
        title: "完整设备枚举、状态、详情与 JSON",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-02",
        title: "连接、断开、状态与远端通道",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-03",
        title: "非交互/交互执行、超时、中断与结构化结果",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-04",
        title: "文件/目录同步、校验与中断清理",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-05",
        title: "HAP/HSP/APP 安装、替换与错误归因",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-06/12",
        title: "完整日志：流式、过滤、崩溃与统计",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-08",
        title: "一键诊断归档，列明缺失与权限限制",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-10",
        title: "RSA-3072 密钥生成、指纹与轮换",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-11",
        title: "等待、重启、模式切换、提权与挂载（逐次授权）",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-13",
        title: "完整系统信息、系统服务与资源视图",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-13F",
        title: "故障列表、筛选、读取与导出",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-14",
        title: "完整 trace 类别、生命周期与定时",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-15",
        title: "采样事件、采集、统计与导出",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-16",
        title: "设备插件采集与导出",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-17",
        title: "点击、滑动、键盘与鼠标输入（单任务许可）",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-18",
        title: "启动、停止、进程状态与测试入口",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-19",
        title: "包信息、清理、启停、共享包与依赖管理",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-20",
        title: "系统参数查询、列举与设置",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-21",
        title: "电源模式、唤醒、休眠与超时",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-22",
        title: "公共事件发布、查询与结构化内容",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-23",
        title: "通知查询、诊断与设置",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-24",
        title: "权限与令牌查询、诊断和开关",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-26",
        title: "媒体库与媒体文件完整能力",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-27",
        title: "toybox 经 shell 使用，透明封装",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-28",
        title: "进程终止纳入进程管理，返回结构化结果",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-29",
        title: "UI 树、组件查找、输入、断言与测试运行",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-30",
        title: "monkey 稳定性测试与 SmartPerf 采集",
        ..UNTESTED_CAP
    },
    Capability {
        id: "EMU-03/04",
        title: "模拟器镜像、许可、创建、启动、停止、删除与状态",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-02",
        title: "多输入 ABC 合并的 record/class/method/字符串冲突检测（离线切片）；合并与合并后校验未做",
        support: Support::Untested,
        blocked_reason: Some(
            "冲突检测切片已实现；多输入 ABC 合并、合并后校验与确定性未做，能力仍为 Untested",
        ),
    },
    Capability {
        id: "BLD-01",
        title: "完整 AIM→ABC 编译链",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-03",
        title: "hvolt 原生项目图与模块转换",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-05",
        title: "资源编译、索引与资源表",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-06",
        title: "类型化 hvolt.toml 源头校验 + 产物校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-08",
        title: "资源 ID 区间、定义一致性、重复与非法引用，带源码定位",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-09",
        title: "系统能力声明、SDK 可用性与设备匹配",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-11",
        title: "依赖增删改查、解析、锁定与发布",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-12",
        title: "语言无关的 since、SysCap 与发布限制检查",
        ..UNTESTED_CAP
    },
    Capability {
        id: "NAT-01",
        title: "消费预编译原生库；或由托管 LLVM 构建",
        ..UNTESTED_CAP
    },
    Capability {
        id: "NAT-02",
        title: "链接与 ELF 处理全部使用托管 LLVM",
        ..UNTESTED_CAP
    },
    Capability {
        id: "NAT-04",
        title: "native NAPI 的 hvolt.toml 声明设计",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-01",
        title: "密钥对、CSR、根/中间 CA、算法、指纹与材料校验；私钥不导出",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-02",
        title: "应用/profile/自定义证书、证书链、用途与有效期",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-03",
        title: "本地与 AGC profile 签名/验证",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-04",
        title: "应用包签名与验证",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-06",
        title: "本地签名材料来源与完整性",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-07",
        title: "AGC 认证、证书、设备与 profile 闭环",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-08",
        title: "SDK 目录签名、验证与清单诊断",
        ..UNTESTED_CAP
    },
    Capability {
        id: "ANA-01",
        title: "ABC 只读摘要：版本、record/class/method/字符串计数；完整反汇编与结构查询未做",
        support: Support::Untested,
        blocked_reason: Some(
            "只读摘要切片已实现；完整反汇编、结构树与指令查询不在本批，能力仍为 Untested",
        ),
    },
    Capability {
        id: "ANA-06",
        title: "包体统计与预算",
        ..UNTESTED_CAP
    },
    Capability {
        id: "ANA-10",
        title: "从 hvolt.toml 生成 RPCID，与设备 PCID 匹配并列缺失",
        ..UNTESTED_CAP
    },
    Capability {
        id: "ANA-11",
        title: "ELF 只读摘要：header、section、symbol 计数/名字与 build-id；DWARF/崩溃还原未做",
        support: Support::Untested,
        blocked_reason: Some(
            "只读 ELF 摘要已实现；DWARF 行号/变量/内联解析、地址符号化与崩溃还原不在本批，能力仍为 Untested",
        ),
    },
    Capability {
        id: "ANA-12",
        title: "trace/perf/diag 离线报告",
        ..UNTESTED_CAP
    },
    Capability {
        id: "NAT-03",
        title: "C/C++ 格式检查（SDK clang-format --dry-run --Werror）；静态分析与 clangd 未做",
        support: Support::Untested,
        blocked_reason: Some(
            "只读格式检查切片已实现；clangd 语义、clang-tidy/静态分析与 LSP 通道未做，能力仍为 Untested",
        ),
    },
    Capability {
        id: "PKG-01",
        title: "完整 HAP 组装与校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-02",
        title: "完整 HSP 组装与校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-03",
        title: "完整 APP/multiApp 组装与校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-04",
        title: "HQF/APPQF 生成、校验、归包、安装与诊断",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-05",
        title: "独立 RES 生成、校验、打包与内省",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-07",
        title: "版本、包名、兼容级别与设备类型归一化，带差异清单",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-08",
        title: "HAP/HSP/APP 包体只读内省：元数据、ABI、资源索引与内容清单",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-10",
        title: "HNP 打包、名称版本、HAP 集成、校验与内省",
        ..UNTESTED_CAP
    },
];

/// Why AGC commands cannot run: the backend is compiled from an overlay feature that is not
/// part of this build.
const AGC_BLOCKED: &str = "AGC 后端不在本构建：`agc-local` overlay 未随本二进制编译";

/// Why the native toolchain cannot run: its declaration is an open item, not an oversight.
const NATIVE_BLOCKED: &str = "clap has no `sdk native` leaf; the managed LLVM/native declaration is also not frozen (B5 ruling pending)";

/// The row every `Untested` command starts from: contract registered, nothing claimed.
const UNTESTED: CommandSpec = CommandSpec {
    path: "",
    about: "",
    capabilities: &[],
    support: Support::Untested,
    target_scope: TargetScope::None,
    data: None,
    events: &[],
    examples: &[],
    blocked_reason: None,
};

/// The row every capability starts from in M0.
const UNTESTED_CAP: Capability = Capability {
    id: "",
    title: "",
    support: Support::Untested,
    blocked_reason: None,
};

/// Look a command up by path.
pub fn spec(path: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|row| row.path == path)
}

/// Look a capability up by id.
pub fn capability(id: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|row| row.id == id)
}

/// The commands that declare `id`, in registration order.
pub fn capability_commands(id: &str) -> Vec<&'static str> {
    COMMANDS
        .iter()
        .filter(|row| row.capabilities.contains(&id))
        .map(|row| row.path)
        .collect()
}

/// The registry as a leaf list. In M0 the registry is the tree, so this is a projection of
/// [`COMMANDS`]; at the wiring batch the body becomes the clap walk.
pub fn leaves() -> Vec<Leaf> {
    COMMANDS
        .iter()
        .map(|row| Leaf {
            path: row.path.to_string(),
            about: row.about.to_string(),
        })
        .collect()
}

/// The registry's internal consistency. Every structural fact is checked here, so the tests
/// only need one green call plus the payload-shape coverage.
pub fn check() -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for row in COMMANDS {
        check_path(row, &mut seen, &mut errors);
        check_verdict(row, &mut errors);
        check_links(row, &mut errors);
    }
    for row in CAPABILITIES {
        if row.id.is_empty() || row.title.is_empty() {
            errors.push(format!(
                "capability {:?}: id and title are required",
                row.id
            ));
        }
        if row.support == Support::Blocked && row.blocked_reason.is_none_or(str::is_empty) {
            errors.push(format!("capability {}: blocked without a reason", row.id));
        }
    }
    for id in CAPABILITIES.iter().map(|row| row.id) {
        if capability_commands(id).is_empty() {
            errors.push(format!("capability {id}: no command declares it"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Path uniqueness and spelling: dotted, lowercase, letter-first segments. A hyphen is allowed
/// inside a segment so a clap leaf such as `device.app.force-stop` keeps its real name.
fn check_path(row: &CommandSpec, seen: &mut Vec<&str>, errors: &mut Vec<String>) {
    if !is_path(row.path) {
        errors.push(format!("{}: not a dotted lowercase path", row.path));
    }
    if seen.contains(&row.path) {
        errors.push(format!("{}: registered twice", row.path));
    }
    seen.push(row.path);
    if row.about.is_empty() {
        errors.push(format!("{}: about is required", row.path));
    }
}

/// The verdict's own preconditions.
fn check_verdict(row: &CommandSpec, errors: &mut Vec<String>) {
    let implemented = matches!(row.support, Support::Supported | Support::Tested);
    if row.support == Support::Blocked {
        if row.blocked_reason.is_none_or(str::is_empty) {
            errors.push(format!("{}: blocked without a reason", row.path));
        }
    } else if row.blocked_reason.is_some() {
        errors.push(format!(
            "{}: only a blocked command carries a reason",
            row.path
        ));
    }
    if implemented {
        if row.data.is_none() {
            errors.push(format!("{}: implemented without a data shape", row.path));
        }
        if row.examples.is_empty() {
            errors.push(format!("{}: implemented without an example", row.path));
        }
    } else {
        if row.data.is_some() {
            errors.push(format!("{}: unimplemented claims a data shape", row.path));
        }
        if !row.events.is_empty() {
            errors.push(format!("{}: unimplemented claims events", row.path));
        }
        if !row.examples.is_empty() {
            errors.push(format!("{}: unimplemented claims examples", row.path));
        }
    }
}

/// The links: shape, events and capabilities must resolve, and a device target must match the
/// device domain in both directions.
fn check_links(row: &CommandSpec, errors: &mut Vec<String>) {
    if let Some(id) = row.data {
        if shapes::shape(id).is_none() {
            errors.push(format!("{}: data shape {id} is not registered", row.path));
        }
    }
    for id in row.events {
        if shapes::event(id).is_none() {
            errors.push(format!("{}: event {id} is not registered", row.path));
        }
    }
    for id in row.capabilities {
        if capability(id).is_none() {
            errors.push(format!("{}: capability {id} is not registered", row.path));
        }
    }
    // `push` is the one deliberate top-level device leaf (the install entry point).
    let device_domain = row.path.starts_with("device.") || row.path == "push";
    let device_scope = row.target_scope == TargetScope::Device;
    if device_domain != device_scope {
        errors.push(format!(
            "{}: device domain and target scope disagree",
            row.path
        ));
    }
}

/// The ratchet against the command tree: the registry and the tree must name exactly the same
/// leaves, with the same one-line purpose. Fails on the registry side (`check`) covers.
pub fn check_against(tree: &[Leaf]) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for row in COMMANDS {
        match tree.iter().find(|leaf| leaf.path == row.path) {
            None => errors.push(format!(
                "{}: registered but missing from the tree",
                row.path
            )),
            Some(leaf) => {
                if leaf.about != row.about {
                    errors.push(format!("{}: about differs from the tree", row.path));
                }
            }
        }
    }
    for leaf in tree {
        if spec(&leaf.path).is_none() {
            errors.push(format!("{}: in the tree but not registered", leaf.path));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// A dotted path of lowercase, letter-first segments: `skill.list`, never `skill..list`.
fn is_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('.').all(|segment| {
            let mut bytes = segment.bytes();
            matches!(bytes.next(), Some(first) if first.is_ascii_lowercase())
                && bytes
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

/// Content fingerprint of the whole contract: commands, capabilities and the shape tables
/// (16 hex, same scheme as `skill::docs_hash`). Two binaries that disagree here disagree about
/// what they answer, so a consumer can cache against it.
pub fn registry_hash() -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    COMMANDS.hash(&mut h);
    CAPABILITIES.hash(&mut h);
    shapes::hash().hash(&mut h);
    format!("{:016x}", h.finish())
}

#[cfg(test)]
mod u1_capability_tests {
    use super::*;

    /// The U1 declarations added with the completion audit: id → the only command that
    /// really calls the implementation. `Untested` is deliberate: this batch declares the
    /// row, it does not promote report evidence to `Tested`.
    const U1_ROWS: &[(&str, &[&str])] = &[
        ("BLD-08", &["build"]),
        ("PKG-04", &["pack"]),
        ("PKG-05", &["pack"]),
        ("PKG-07", &["build"]),
        ("PKG-10", &["pack"]),
        ("SIG-01", &["sign"]),
        ("SIG-02", &["sign"]),
        ("ANA-10", &["build"]),
    ];

    #[test]
    fn every_u1_row_is_declared_and_links_the_real_command() {
        for &(id, commands) in U1_ROWS {
            let row = capability(id).unwrap_or_else(|| panic!("{id} is not registered"));
            assert_eq!(
                row.support,
                Support::Untested,
                "{id}: must not claim coverage"
            );
            assert_eq!(
                capability_commands(id).as_slice(),
                commands,
                "{id}: command links"
            );
        }
    }

    #[test]
    fn u1_rows_do_not_claim_analyze_or_device_commands() {
        for (id, _) in U1_ROWS {
            for path in capability_commands(id) {
                assert!(
                    !path.starts_with("analyze") && !path.starts_with("device."),
                    "{id}: falsely attached to {path}"
                );
            }
        }
    }

    #[test]
    fn the_registry_stays_consistent_with_the_u1_rows() {
        check().expect("registry must check clean");
    }
}

#[cfg(test)]
mod u2_truth_tests {
    use super::*;

    /// Every path the completion audit called "declared but no clap production entry" is
    /// Blocked with a reason that names the missing leaf. A later batch must not quietly
    /// return one to `Untested`, which would advertise it again.
    const DECLARED_WITHOUT_A_LEAF: &[&str] = &[
        "device.disconnect",
        "device.status",
        "device.wait",
        "device.app",
        "device.key",
        "device.param",
        "device.power",
        "device.event",
        "device.notification",
        "device.permission",
        "device.media",
        "device.admin",
        "deps.add",
        "deps.remove",
        "deps.update",
        "deps.install",
        "deps.info",
        "deps.check",
        "deps.publish",
        "sdk.install",
        "sdk.native",
        "sdk.sign",
        "agc.logout",
        "agc.profile",
        "agc.sign",
        "emulator.status",
    ];

    #[test]
    fn declared_without_a_leaf_is_blocked_and_named() {
        for path in DECLARED_WITHOUT_A_LEAF {
            let row = spec(path).unwrap_or_else(|| panic!("{path} is registered"));
            assert_eq!(row.support, Support::Blocked, "{path}: must be blocked");
            let reason = row.blocked_reason.expect("check() requires a reason");
            assert!(
                reason.contains("clap has no"),
                "{path}: reason must name the missing leaf: {reason}"
            );
        }
    }

    #[test]
    fn blocked_rows_claim_no_payload() {
        for row in COMMANDS
            .iter()
            .filter(|row| row.support == Support::Blocked)
        {
            assert!(row.data.is_none(), "{}: blocked claims data", row.path);
            assert!(row.events.is_empty(), "{}: blocked claims events", row.path);
            assert!(
                row.examples.is_empty(),
                "{}: blocked claims examples",
                row.path
            );
        }
    }
}

#[cfg(test)]
mod shape_mismatch_tests {
    use super::*;

    /// The real clap leaves behind the eight parent paths the audit listed. Each must have
    /// an exact registry row; a parent path is not an executable leaf.
    const REAL_LEAVES: &[(&str, Support)] = &[
        ("device.trace.record", Support::Tested),
        ("device.perf.sample", Support::Tested),
        ("device.ui.dump", Support::Tested),
        ("device.fault.list", Support::Supported),
        ("device.fault.show", Support::Supported),
        ("device.fault.export", Support::Supported),
        ("emulator.images", Support::Untested),
        ("emulator.images.download", Support::Untested),
        ("agc.certs", Support::Blocked),
        ("agc.certs.delete", Support::Blocked),
        ("agc.device.add", Support::Blocked),
        ("agc.device.delete", Support::Blocked),
        ("config.get", Support::Untested),
        ("config.set", Support::Untested),
        ("config.unset", Support::Untested),
    ];

    const OLD_PARENTS: &[&str] = &[
        "device.trace",
        "device.perf",
        "device.ui",
        "device.fault",
        "emulator.image",
        "agc.cert",
        "agc.device",
        "config",
    ];

    #[test]
    fn every_real_clap_leaf_has_an_exact_row() {
        for (path, support) in REAL_LEAVES {
            let row = spec(path).unwrap_or_else(|| panic!("{path} is not registered"));
            assert_eq!(row.support, *support, "{path}: verdict");
            assert!(
                !OLD_PARENTS.contains(path),
                "{path}: a real leaf cannot be a parent"
            );
        }
    }

    #[test]
    fn old_parent_paths_are_blocked_not_supported() {
        for path in OLD_PARENTS {
            let row = spec(path).unwrap_or_else(|| panic!("{path} is registered"));
            assert_eq!(row.support, Support::Blocked, "{path}: must be blocked");
            assert!(
                row.support != Support::Supported && row.support != Support::Tested,
                "{path}: parent still claims to be runnable"
            );
            let reason = row.blocked_reason.expect("check() requires a reason");
            assert!(
                reason.contains("clap has no"),
                "{path}: reason must name the missing leaf: {reason}"
            );
        }
    }

    #[test]
    fn real_leaves_keep_their_capability_links() {
        for path in [
            "device.trace.record",
            "device.perf.sample",
            "device.ui.dump",
            "device.fault.list",
            "device.fault.show",
            "device.fault.export",
            "emulator.images",
            "agc.certs",
            "agc.device.add",
        ] {
            let row = spec(path).expect("registered");
            assert!(!row.capabilities.is_empty(), "{path}: no capability link");
            for id in row.capabilities {
                assert!(capability(id).is_some(), "{path}: {id} is not registered");
            }
        }
    }
}
