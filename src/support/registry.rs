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
///
/// `Container` is the one state that is not about behaviour at all: the path exists in the clap
/// tree, but it only groups leaves (`config`, `device.app`, `sdk`). It used to be spelled
/// `Blocked` with a reason that said "this is a container", so a capability query advertised
/// `config` as unimplemented while `hvolt config get` worked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Support {
    Supported,
    Tested,
    Blocked,
    Untested,
    Container,
}

impl Support {
    /// The identifier result JSON and skill payloads carry.
    pub fn as_str(&self) -> &'static str {
        match self {
            Support::Supported => "supported",
            Support::Tested => "tested",
            Support::Blocked => "blocked",
            Support::Untested => "untested",
            Support::Container => "container",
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
    /// One-line purpose — only for a row the command tree does not carry (a `Blocked` path and
    /// a flag `mode`). A row the clap tree does carry leaves this empty: the tree owns the
    /// wording, and [`about_for`] reads it from there. Two homes for one sentence is how the
    /// help text and the contract drifted apart.
    pub about: &'static str,
    /// The executable command this row is a *flag mode* of (`sign --elf` is `mode` of `sign`).
    ///
    /// A mode carries a payload shape and capability links, and it is not a subcommand: the
    /// registry used to register `sign.elf` as a command path, so `skill capabilities`
    /// advertised a command nobody could type.
    pub mode: Option<&'static str>,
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
        ..UNTESTED
    },
    CommandSpec {
        path: "build",
        capabilities: &["BLD-01", "BLD-03", "BLD-05", "BLD-08", "PKG-07", "ANA-10"],
        data: Some("build.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["build", "--json"],
            why: "整条编译链一次跑完，结果给 data.output/bytes/sha256、data.records/units 与 data.stages[]",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "run",
        data: Some("run.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["run", "--json"],
            why: "构建→签名→安装→启动，结果给 data.build、data.packages[]、data.bundle 与 data.pid",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "check",
        capabilities: &["BLD-06", "BLD-09", "BLD-12", "NAT-03", "NAT-05"],
        data: Some("check.fmt.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["check", "--fmt", "--json"],
                why: "SDK clang-format --dry-run --Werror 的只读格式诊断，结果给 data.diagnostics[]",
            },
            Example {
                argv: &["check", "--tidy", "--json"],
                why: "SDK clang-tidy 的结构化诊断（rule/severity），结果给 data.tidy.diagnostics[]",
            },
            Example {
                argv: &["check", "--syscap", "AbilityKit/ability_runtime/context.h", "--json"],
                why: "native API↔syscap 双向查询与 TEEKit 清单，结果给 data.syscap",
            },
        ],
        ..UNTESTED
    },
    // NAT-03: the assertion half of the reference `FileCheck`, in process. `--filecheck` is a
    // mode of the `check` leaf, so this row is the payload producer the CLI reaches, not a
    // second leaf; the verdict is the exit status (0 all hold, 1 mismatch, 2 usage gap).
    CommandSpec {
        path: "check.filecheck",
        mode: Some("check"),
        about: "Assert CHECK lines against an input text (`check --filecheck`)",
        capabilities: &["NAT-03"],
        data: Some("check.filecheck.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["check", "--filecheck", "tests/entry.check", "--path", "build/entry.txt", "--json"],
            why: "读 check 文件与输入文本，在进程内求值全部指令；不 spawn SDK 的 FileCheck、不写文件，结果给 data.matched/data.directives 与 data.failure",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-TEST-UI-READONLY.md (read-only suites) and
    // M3-INPUT-ACCEPTANCE.md (bounded click/Back, ops_used=2, focus window 11). The full input
    // matrix and monkey remain unproven on device.
    CommandSpec {
        path: "test",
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
        capabilities: &["PKG-01", "PKG-02", "PKG-03", "PKG-04", "PKG-05", "PKG-10"],
        data: Some("pack.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["pack", "--json"],
            why: "上次 build 的中间产物仍在 build/ 时，按 hvolt.toml 重组装并按声明签名；结果给 data.output/bytes/sha256/entries 与 unsigned/signed",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "sign",
        capabilities: &["SIG-01", "SIG-02", "SIG-03", "SIG-04", "SIG-06"],
        ..UNTESTED
    },
    // SIG-05 write half: `--elf` is a mode of the `sign` leaf, so the row is the payload
    // producer the CLI reaches, not a second leaf.
    CommandSpec {
        path: "sign.elf",
        mode: Some("sign"),
        about: "Sign one local ELF image in process: writes the trailing signature block and re-verifies it (`sign --elf`)",
        capabilities: &["SIG-05"],
        data: Some("sign.elf.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["sign", "--elf", "libs/arm64-v8a/libentry.so", "--out", "libentry-signed.so", "--json"],
            why: "读本地 ELF 字节，用 [app.signing] 或显式材料在进程内签名并原子落盘；缺失材料报配置错误",
        }],
        ..UNTESTED
    },
    // SIG-04 read half: `--verify` is a mode of the `sign` leaf, so the row is the payload
    // producer the CLI reaches, not a second leaf. HAP/APP/HSP go through the ZIP verifier and
    // ELF through the ELF verifier, both in process.
    CommandSpec {
        path: "sign.verify",
        mode: Some("sign"),
        about: "Verify the signature a package (HAP/APP/HSP) or an ELF image carries (`sign --verify`)",
        capabilities: &["SIG-04"],
        data: Some("sign.verify.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["sign", "--verify", "output/entry-signed.hap", "--json"],
            why: "读文件字节后由 hapsigner 在进程内验签，结果给 data.valid 与证书链/profile 事实（不 spawn SDK、不写文件）",
        }],
        ..UNTESTED
    },
    // SIG-03 read half: `--verify-profile` is a mode of the `sign` leaf, so the row is the
    // payload producer the CLI reaches, not a second leaf. A signed profile is
    // self-contained: the CMS signature, the chain that carries it and the profile contract
    // are all read from the one file, in process.
    CommandSpec {
        path: "sign.verify-profile",
        mode: Some("sign"),
        about: "Verify a provisioning profile (.p7b): CMS signature, certificate chain and the profile contract (`sign --verify-profile`)",
        capabilities: &["SIG-03"],
        data: Some("sign.verify-profile.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["sign", "--verify-profile", "signing/debug/debug.p7b", "--json"],
            why: "读 .p7b 字节后由 hapsigner 在进程内验签，结果给 profile 内容、证书链与设备限制事实（不 spawn SDK、不写文件）",
        }],
        ..UNTESTED
    },
    // SIG-01 read half: `--materials` is a mode of the `sign` leaf, not a second leaf. It reads
    // the material set and reports the identity that would sign (both fingerprints, public key,
    // keyUsage/extendedKeyUsage) without signing with it or writing anything.
    CommandSpec {
        path: "sign.materials",
        mode: Some("sign"),
        about: "Report the signing material without signing: chain identity, fingerprints, key usage and whether the p12 opens (`sign --materials`)",
        capabilities: &["SIG-01", "SIG-02"],
        data: Some("sign.materials.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["sign", "--materials", "--p12", "signing/debug/debug.p12", "--cert", "signing/debug/debug.cer", "--key-alias", "OpenHarmony Application Release", "--json"],
            why: "读证书链与 p12 后报告会签名的身份（两个指纹）与 SIG-02 用途判定；不签名、不写文件、不连设备",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze",
        capabilities: &["ANA-01", "ANA-06", "ANA-11", "ANA-12", "PKG-08", "BLD-02"],
        data: Some("analyze.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["analyze", "t.ftrace", "--json"],
            why: "自动识别 trace manifest/.ftrace、perf JSON/CSV 与诊断 tar，结果给 data.kind 与对应摘要",
        }],
        ..UNTESTED
    },
    // SIG-05: the read-only half of ELF code signing. `--elf-sign` is a mode of the `analyze`
    // leaf, so the row is the payload producer the CLI actually reaches, not a second leaf.
    CommandSpec {
        path: "analyze.elf-sign",
        mode: Some("analyze"),
        about: "Verify the ELF trailing signature block: signed/format/algorithm/certificates/profile (`analyze --elf-sign`)",
        capabilities: &["SIG-05"],
        data: Some("analyze.elf-sign.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["analyze", "libs/arm64-v8a/libentry.so", "--elf-sign", "--json"],
            why: "读文件字节后由 hapsigner 在进程内验签，结果给 data.signed 与签名块事实（不 spawn SDK）",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "doctor",
        data: Some("doctor.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["doctor", "--json"],
            why: "环境与工程体检：data.errors/data.warnings 与 data.findings[]（每条带修复命令）",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "config",
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "config.get",
        ..UNTESTED
    },
    CommandSpec {
        path: "config.set",
        ..UNTESTED
    },
    CommandSpec {
        path: "config.unset",
        ..UNTESTED
    },
    // skill: the machine discovery surface, implemented in `skill`.
    CommandSpec {
        path: "skill.list",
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
        capabilities: &["DEV-01"],
        target_scope: TargetScope::Device,
        data: Some("device.list.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "list", "--json"],
                why: "沿用默认文本口径；JSON 给 devices 数组（serial/state/transport/connection/description/source）与持久目标，`-v` 只加详情不改默认格式",
            },
            Example {
                argv: &["device", "list", "--scan", "192.168.3.0/24", "--json"],
                why: "网段发现：每台主机一次 TCP 连接 + 一个 opening handshake 帧，只认 OHOS HDC banner；不跑命令、不写 registry；/24 以上前缀计划期拒绝",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.connect",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.disconnect",
        about: "Drop a connected device (not implemented; `device connect` only probes and records a target)",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: `hvolt device connect` probes an address and records it as the install target, and nothing in this build clears that record"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.status",
        about: "Connection and run state (reported by `device list` and `device info`)",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: `hvolt device list` and `hvolt device info` already report the connection state"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.wait",
        about: "Wait until a device is ready (no wait-for-ready path exists)",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: this build has no wait-for-device loop"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.shell",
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
        capabilities: &["DEV-13F"],
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.fault.list",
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
        capabilities: &["DEV-05", "DEV-19", "DEV-18"],
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "push",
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
        about: "Bundle-level stop (the device offers `aa force-stop`: see `device app force-stop`)",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: the device's app-level stop is `aa force-stop` (use `device app force-stop`); `aa stop-service` is service-scoped"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.info",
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
    CommandSpec {
        path: "device.app.install",
        capabilities: &["DEV-05", "DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("push.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "install", "output/entry-signed.hap", "-r", "-u", "100", "--json"],
            why: "开关进 TransferConfig.options（-r/-s/-g/-u），设备侧展开成 bm install；文件字节、sha256 与包内 bundle 都来自真实包",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.uninstall",
        capabilities: &["DEV-05", "DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "uninstall", "com.example.demo", "-k", "-u", "100", "--json"],
            why: "argv 逐项传递；成功判据是 bm 的 successfully 行，拒绝/权限保留设备原文",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.clear",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "clear", "com.example.demo", "--data", "--json"],
            why: "默认清缓存（-c），--data 清数据目录（-d）；只认 bm 的 successfully 行",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.enable",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "enable", "com.example.demo", "--json"],
            why: "user 版设备拒绝时按 DEVICE.PERMISSION 报设备原文，不重试不隐藏",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.disable",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "disable", "com.example.demo", "--json"],
            why: "同 enable：设备拒绝文本原样返回，判为权限或远端错误",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.dump-dependencies",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "dump-dependencies", "com.example.demo", "-m", "entry", "--json"],
            why: "只读：设备 exit 0 的 JSON/文本原样返回；非零退出保留设备原文",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.quickfix",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "app", "quickfix", "--bundle", "com.example.demo", "--query", "--json"],
                why: "只读查询：要求设备打印 ApplicationQuickFixInfo 头；bm 一律 exit 0，成败读文本",
            },
            Example {
                argv: &["device", "app", "quickfix", "--file", "/data/local/tmp/patch.hqf", "--json"],
                why: "安装：argv 是 bm quickfix -a -f <file>…（-d/-t/-o 按上游手写解析顺序追加）；成功判据是 apply quickfix succeed.",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.compile",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "app", "compile", "com.example.demo", "--mode", "partial", "--json"],
                why: "argv 是 bm compile -m <mode> <bundle>（bundle 是位置参数）；成功判据 compile AOT success.",
            },
            Example {
                argv: &["device", "app", "compile", "com.example.demo", "--reset", "--json"],
                why: "重置：bm compile -r <bundle>，成功判据 reset AOT success.；全量是 --reset --all → bm compile -r -a",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.copy-ap",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "copy-ap", "com.example.demo", "--json"],
            why: "成功判据是每行以制表符开头的拷贝结果；user 版非开发者模式设备静默不做 → 报 no success line",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.dump-shared",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "dump-shared", "com.example.demo", "--json"],
            why: "只读：设备 JSON 原样返回；error: failed to get information 文本报 DEVICE.REMOTE",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.dump-overlay",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "dump-overlay", "com.example.overlay", "-m", "entry", "--json"],
            why: "该子命令用 -b 不是 -n；成功判据 overlay info is:，未编 overlay 的 ROM 回 feature is not supported. → DEVICE.NOT_FOUND",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.dump-target-overlay",
        capabilities: &["DEV-19"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "dump-target-overlay", "com.example.demo", "-m", "entry", "--json"],
            why: "成功判据 target overlay info is:；无该子命令的 ROM 原文报 DEVICE.NOT_FOUND",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.attach",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "attach", "com.example.demo", "--json"],
            why: "成功判据是 aa 的 attach app debug successfully；非开发者模式原文返回",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.detach",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "detach", "com.example.demo", "--json"],
            why: "成功判据是 detach app debug successfully；拒绝文本原样返回",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.appdebug",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "appdebug", "-g", "--json"],
            why: "-g 解析 bundle name/persist 两个字段；-b 与 -c/-g 互斥在本地先拒",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.app.send-memory-level",
        capabilities: &["DEV-18"],
        target_scope: TargetScope::Device,
        data: Some("device.app.lifecycle.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "app", "send-memory-level", "-p", "6066", "-l", "0", "--json"],
            why: "level 取 AbilityConstant.MemoryLevel 0/1/2；成功判据是 send memory level successfully",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-DEVICE-INFO-PROCESS.md.
    CommandSpec {
        path: "device.info",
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
        path: "device.keygen",
        capabilities: &["DEV-10"],
        target_scope: TargetScope::Device,
        data: Some("device.keygen.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "keygen", "key", "--json"],
            why: "写 FILE 与 FILE.pub，私钥 0600；公钥补齐到守护进程认可的 625 字节；已存在时须 --force",
        }],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-UI-TRACE-PRIMITIVES.md (2,541,704 B, sha256 e216b528…).
    CommandSpec {
        path: "device.trace",
        capabilities: &["DEV-14"],
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.trace.record",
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
        capabilities: &["DEV-15"],
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.perf.sample",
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
        path: "device.monkey",
        capabilities: &["DEV-30"],
        target_scope: TargetScope::Device,
        data: Some("device.monkey.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "monkey", "com.example.demo", "--iterations", "50", "--allow-input", "--json"],
            why: "argv 是 wukong exec -b <bundle> (-c N | -T min) -i <ms> [-I] [-B]；-c 与 -T 设备端互斥，这里先拒；成功判据是 exit main 行",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.ui",
        capabilities: &["DEV-29"],
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.ui.dump",
        capabilities: &["DEV-29"],
        target_scope: TargetScope::Device,
        data: Some("device.ui.data"),
        support: Support::Tested,
        examples: &[
            Example {
                argv: &["device", "ui", "dump", "-o", "ui.json"],
                why: "uitest dumpLayout -p 的原始 JSON 落盘，同时给节点数/深度/类型直方图；失败保留设备原文",
            },
            Example {
                argv: &["device", "ui", "dump", "--window", "1219", "--json"],
                why: "只读窗口定向：--bundle <name> 或 --window <id> 只改 dumpLayout -b/-w 目标，不注入输入",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.discover",
        capabilities: &["DEV-01"],
        target_scope: TargetScope::Device,
        data: Some("device.discover.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "discover", "--timeout", "2", "--json"],
            why: "向每个本地 IPv4 子网广播台发 OHOS HDC 探针，按 OHOS HDC-<port> 解析回答；只列地址，不写 registry",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.spawn-sub",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        data: Some("device.subserver.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "spawn-sub", "-i", "192.168.3.5:8710", "-o", "127.0.0.1:18710"],
            why: "子进程监听 -o 并把每个 hdc 客户端透明转发到 -i 的 daemon；pid/监听地址落 ~/.hvolt/subservers",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.killall-sub",
        capabilities: &["DEV-02"],
        target_scope: TargetScope::Device,
        data: Some("device.killallsub.data"),
        support: Support::Tested,
        examples: &[Example {
            argv: &["device", "killall-sub", "--json"],
            why: "按 ~/.hvolt/subservers 记录逐条 SIGTERM 并删记录",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.ui.test",
        capabilities: &["DEV-29"],
        target_scope: TargetScope::Device,
        data: Some("device.ui.test.data"),
        support: Support::Tested,
        examples: &[
            Example {
                argv: &["device", "ui", "test", "--text", "Login", "--exists", "--json"],
                why: "dumpLayout 后在本机按选择器断言（exists/absent/text/state/bounds/coordinate/hit_test），不注入输入",
            },
            Example {
                argv: &["device", "ui", "test", "--assertions", "suite.toml", "--json"],
                why: "--assertions 套件（JSON/TOML）按序执行、失败即停并报 failed_step；click/swipe/key 动作步计划期拒绝（TEST.STEP.UNSUPPORTED），零设备调用",
            },
        ],
        ..UNTESTED
    },
    // Tested on hardware 2026-12-09: M3-DEVICE-INFO-PROCESS.md.
    CommandSpec {
        path: "device.process",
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
        capabilities: &["DEV-20"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "param", "--get", "const.build.type", "--json"],
                why: "只读面保留：param get/ls/wait；失败按设备原文映射，不冒充已知",
            },
            Example {
                argv: &["device", "param", "--set", "debug.graphic.cloudpushrestart", "--set-value", "0", "--json"],
                why: "写面：只发 param set NAME VALUE（name ≤256 B、value ≤1024 B、无控制字符，非法请求连设备前 exit 2）；设备 errNum 1001 → DEVICE.PERMISSION；--save 落持久化参数",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.power",
        capabilities: &["DEV-21"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "power", "--tool-help", "--json"],
                why: "只读面保留：只跑 power-shell help，不改设备状态",
            },
            Example {
                argv: &["device", "power", "--timeout", "60000", "--json"],
                why: "写面：setmode 600..603 / wakeup / suspend / timeout -o MS / --timeout-restore（-r）；一次一个动作，非法值连设备前 exit 2，exit 0 但缺确认行 → DEVICE.PERMISSION",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.event",
        capabilities: &["DEV-22"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "event", "--dump", "--event", "testevent", "--json"],
                why: "只读面保留：cem help/dump；user 版的 dump 拒绝原文保留为 DEVICE.PERMISSION",
            },
            Example {
                argv: &["device", "event", "--publish", "--event", "com.example.hvolt.probe", "--data", "payload", "--json"],
                why: "写面：只生成 cem publish -e/-d；事件名须为 ≥3 段 reverse-domain（根 com/cn/org/net/io/edu/gov/test/example），系统命名空间拒绝 → DEVICE.PERMISSION；设备未回显时 parsed.outcome=unreported",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.notification",
        capabilities: &["DEV-23"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "notification", "--dump", "--active", "--json"],
            why: "只跑 anm help/dump；anm 只存在于 eng 版本，缺失时报 DEVICE.NOT_FOUND；setting 不生成",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.permission",
        capabilities: &["DEV-24"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "permission", "--dump", "--tokens", "--json"],
                why: "只读面保留：atm help/perm -h/dump；-d/-t 与过滤器互斥在连设备前 exit 2",
            },
            Example {
                argv: &["device", "permission", "--grant", "--token-id", "537882381", "--permission", "ohos.permission.CAMERA", "--json"],
                why: "写面：atm perm -g/-c（需 --token-id 与 --permission）、-r（--token-id 或 --bundle 恰好一个）；仅 debug-hap 令牌可改，非 debug → DEVICE.PERMISSION",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.toybox",
        capabilities: &["DEV-27"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "toybox", "--json"],
            why: "只跑 toybox 列举/版本/帮助，解析出命令名；具体命令仍走 device shell，不新增转发面",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.devicedebug",
        capabilities: &["DEV-28"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "devicedebug", "--tool-help", "--json"],
                why: "只读面保留：只跑 devicedebug help",
            },
            Example {
                argv: &["device", "devicedebug", "--kill", "18973", "--signal", "9", "--json"],
                why: "写面：devicedebug kill -<signal> <pid>（pid 1..=i32::MAX、signal 1..=64，缺省 9）；设备只对 appspawn 记录的 debuggable app 生效（32 → DEVICE.NOT_FOUND，33/19 → DEVICE.PERMISSION）",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.hiprofiler",
        capabilities: &["DEV-16"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "hiprofiler", "--list", "--json"],
                why: "只读：--list/--get-port；服务未起时原文 Service not started 报 DEVICE.NOT_FOUND",
            },
            Example {
                argv: &["device", "hiprofiler", "--capture", "trace.json", "--out", "/data/local/tmp/trace.htrace", "--seconds", "10"],
                why: "采集会话 = hiprofiler_cmd -c <config> [-o file] [-t sec]；配置只从 /data/local/tmp 读（上游 validPaths），成功判据 DONE；上游没有 plugin start/stop/dump 动词",
            },
            Example {
                argv: &["device", "hiprofiler", "--kill"],
                why: "hiprofiler_cmd -k 停 profilerd/plugins/native_memoryd；不写文件",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.uinput",
        capabilities: &["DEV-17"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[
            Example {
                argv: &["device", "uinput", "--tool-help", "--json"],
                why: "只读帮助面：uinput --help",
            },
            Example {
                argv: &["device", "uinput", "--touch-tap", "540", "1200", "--json"],
                why: "写面：一次只发一个事件（-M 鼠标 / -K 键盘 / -T 触控），参数逐 token 透传；多事件串联与 -S/-P/拖拽/滚轮/连击等批量面不提供 CLI 入口；真机动作待用户执行",
            },
        ],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.bugreport",
        capabilities: &["DEV-08"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "bugreport", "-o", "bugreport.txt", "--json"],
            why: "同 hdc 的 CMD_UNITY_BUGREPORT_INIT(1011)→DATA(1012) 帧；FILE 原子落盘，失败不覆盖",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.jpid",
        capabilities: &["DEV-09"],
        target_scope: TargetScope::Device,
        data: Some("device.tool.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "jpid", "--json"],
            why: "CMD_JDWP_LIST(1008) 快照；--track 走 CMD_JDWP_TRACK(1009)，按 --updates/--timeout 有界",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.media.delete",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        data: Some("device.media.delete.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "media", "delete", "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png", "--json"],
            why: "只发 mediatool delete <asset-uri>；delete all 与文件夹级 uri 连设备前 exit 2；设备 [FAIL] → DEVICE.NOT_FOUND/DEVICE.REMOTE，不冒充成功",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.media.export",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        data: Some("device.media.export.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "media", "export", "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png", "/data/local/tmp/export.png", "--json"],
            why: "只发 mediatool recv <target> <dest>；target 只收单个资产 uri 或 Photo 子树文件，dest 必须是 /data/local/tmp 下的文件（无 .. / 空段）；无导出路径 → DEVICE.PROTOCOL",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.media.import",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        data: Some("device.media.import.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "media", "import", "shot.png", "--album", "Other", "--json"],
            why: "hvolt 自有 file send 到 /mnt/data/<uid>/media_fuse/Photo/[<album>/]；后缀白名单、album 单个可见目录名；随后 mediatool query -u 核对登记（registered/uri），未登记不冒充成功",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.media.query",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        data: Some("device.media.query.data"),
        support: Support::Supported,
        examples: &[Example {
            argv: &["device", "media", "query", "IMG_1.heic", "--uri", "--json"],
            why: "只跑 mediatool query；`find 0 result` 报 DEVICE.NOT_FOUND，不冒充成功",
        }],
        ..UNTESTED
    },
    CommandSpec {
        path: "device.media",
        capabilities: &["DEV-26"],
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.fport",
        about: "Forward a host port to a device (needs a device-side forward table hvolt does not run)",
        capabilities: &["DEV-07"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: forwarding needs a forward table on the device side, and hvolt speaks the protocol without running one"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.rport",
        about: "Reverse-forward a device port (same device-side forward table as `device.fport`)",
        capabilities: &["DEV-07"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: same device-side forward table as `device.fport`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "device.admin",
        about: "Reboot, mode, privilege and mount operations (not implemented)",
        capabilities: &["DEV-11"],
        target_scope: TargetScope::Device,
        support: Support::Blocked,
        blocked_reason: Some("not implemented: reboot, mode, privilege and mount operations are deliberately not exposed"),
        ..UNTESTED
    },
    // deps
    CommandSpec {
        path: "deps.add",
        about: "Add a dependency (declare it in hvolt.toml, then `hvolt dep sync`)",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: declare the dependency in hvolt.toml, then run `hvolt dep sync` (or `hvolt dep fetch` for one package)"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.remove",
        about: "Remove a dependency (edit hvolt.toml, then `hvolt dep sync`)",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: edit hvolt.toml, then run `hvolt dep sync`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.update",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.install",
        about: "Install one dependency into the cache (`hvolt dep fetch` / `hvolt dep sync` do this)",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: `hvolt dep fetch` and `hvolt dep sync` install the declared dependencies"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.list",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.info",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.root",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.script",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.version",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.check",
        about: "Check dependency consistency (`hvolt deps verify` does this)",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: `hvolt deps verify` re-checks that every installed package still has its manifest"),
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.prune",
        capabilities: &["BLD-11"],
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.publish",
        about: "Publish a dependency package (needs registry credentials this build does not hold)",
        capabilities: &["BLD-11"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: publishing needs registry credentials, and a build does not need them"),
        ..UNTESTED
    },
    // sdk
    CommandSpec {
        path: "sdk.list",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.info",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.install",
        about: "Install an SDK version (`hvolt sdk download`, `sdk import` or `sdk set` do this)",
        support: Support::Blocked,
        blocked_reason: Some("not implemented: `hvolt sdk download`, `hvolt sdk import` or `hvolt sdk set` acquire an SDK"),
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.use",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.check",
        capabilities: &["SIG-08"],
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.sign",
        about: "Sign an SDK directory (not implemented; `hvolt sdk check` is read-only)",
        capabilities: &["SIG-08"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: only the read-only `hvolt sdk check` exists in this build"),
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.native",
        about: "Managed LLVM and native toolchain (use the SDK's own toolchain)",
        capabilities: &["NAT-01", "NAT-02", "NAT-04"],
        support: Support::Blocked,
        blocked_reason: Some("not implemented: use the SDK's own LLVM and native toolchain"),
        ..UNTESTED
    },
    // agc: the backend is not part of this build, so every row says so.
    CommandSpec {
        path: "agc.login",
        about: "Sign in to AppGallery Connect (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.logout",
        about: "Sign out of AppGallery Connect (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.whoami",
        about: "Show the AppGallery Connect account (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.cert",
        about: "AppGallery Connect certificate management (the leaves are `agc.certs` and `agc.certs.delete`)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend; the executable paths are `agc.certs` and `agc.certs.delete`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.certs",
        about: "List AppGallery Connect certificates (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.certs.delete",
        about: "Delete one AppGallery Connect certificate (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.device",
        capabilities: &["SIG-07"],
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.device.add",
        about: "Register a device UDID with AppGallery Connect (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.device.delete",
        about: "Delete an AppGallery Connect device record (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.profile",
        about: "AppGallery Connect profile management (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.sign",
        about: "AppGallery Connect signing (this build has no AGC backend)",
        capabilities: &["SIG-07"],
        support: Support::Blocked,
        blocked_reason: Some("this build has no AppGallery Connect backend: sign locally with `hvolt sign --local`"),
        ..UNTESTED
    },
    // ─── The clap leaves that had no row (B6) ───
    //
    // The tree and this table had drifted: 27 runnable paths (`hvolt ui`, `hvolt start`,
    // every `sdk.*` write, the two `dep` actions, `device tconn`/`checkserver`) had no row
    // at all, so `hvolt skill schema ui` answered "unknown command" for a command the
    // binary runs. `Untested` claims nothing about behaviour: it registers the path.
    //
    // `Support::Container` is the state for a grouping path (`config`, `device.app`, `sdk`):
    // in the tree, runs nothing, not a capability gap.
    CommandSpec {
        path: "agc",
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "agc.devices",
        ..UNTESTED
    },
    CommandSpec {
        path: "clean",
        ..UNTESTED
    },
    CommandSpec {
        path: "dep",
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "dep.fetch",
        ..UNTESTED
    },
    CommandSpec {
        path: "dep.sync",
        ..UNTESTED
    },
    CommandSpec {
        path: "deps",
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "deps.verify",
        ..UNTESTED
    },
    CommandSpec {
        path: "device",
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.checkserver",
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.file",
        target_scope: TargetScope::Device,
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "device.tconn",
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
    CommandSpec {
        path: "migrate",
        ..UNTESTED
    },
    CommandSpec {
        path: "parse-report",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk",
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.download",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.import",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.list-remote",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.remove",
        ..UNTESTED
    },
    CommandSpec {
        path: "sdk.set",
        ..UNTESTED
    },
    CommandSpec {
        path: "skill",
        support: Support::Container,
        ..UNTESTED
    },
    CommandSpec {
        path: "start",
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
    CommandSpec {
        path: "uninstall",
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.disasm",
        about: "Analyze a PANDA .abc file: classes, methods and the header facts (`analyze --disasm`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.dwarf",
        about: "Read DWARF units and line tables out of an ELF (`analyze --dwarf`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.idl",
        about: "Summarize an IDL contract (`analyze --idl`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.lint",
        about: "Lint ArkTS sources with the reference codelinter (`analyze --lint`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.rawheap",
        about: "Decode a rawheap dump (`analyze --rawheap`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.rawheap-json",
        about: "Decode a rawheap dump into the JSON view (`analyze --rawheap-json`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.symbolize",
        about: "Symbolize a crash stack against an ELF (`analyze --symbolize`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.syscap",
        about: "Decode a syscap table (`.sc`) (`analyze --syscap`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "analyze.taihe",
        about: "Summarize a Taihe definition (`analyze --taihe`)",
        mode: Some("analyze"),
        ..UNTESTED
    },
    CommandSpec {
        path: "pack-hap",
        ..UNTESTED
    },
    CommandSpec {
        path: "assemble-ets",
        ..UNTESTED
    },
    CommandSpec {
        path: "compile-abc",
        ..UNTESTED
    },
    CommandSpec {
        path: "abc-records",
        ..UNTESTED
    },
    CommandSpec {
        path: "build-native",
        ..UNTESTED
    },
    CommandSpec {
        path: "res-compile",
        ..UNTESTED
    },
    CommandSpec {
        path: "assemble-hap",
        ..UNTESTED
    },
    CommandSpec {
        path: "render-module-json",
        ..UNTESTED
    },
    CommandSpec {
        path: "transpile-ets",
        ..UNTESTED
    },
    CommandSpec {
        path: "compile-ets",
        ..UNTESTED
    },
    CommandSpec {
        path: "index-dump",
        ..UNTESTED
    },
    CommandSpec {
        path: "export-report",
        ..UNTESTED
    },
    CommandSpec {
        path: "device.subserver-run",
        target_scope: TargetScope::Device,
        ..UNTESTED
    },
];

/// The capability matrix rows commands declare. Ids are the `ALIGNED-CAPABILITIES` line ids,
/// verbatim (merged lines keep their merged spelling). All rows ship `Untested`: evidence,
/// not registration, is what moves a verdict.
pub static CAPABILITIES: &[Capability] = &[
    Capability {
        id: "DEV-01",
        support: Support::Supported,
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
        support: Support::Supported,
        title: "非交互/交互执行、超时、中断与结构化结果",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-04",
        support: Support::Supported,
        title: "文件/目录同步、校验与中断清理",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-05",
        support: Support::Supported,
        title: "HAP/HSP/APP 安装、替换与错误归因",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-06/12",
        support: Support::Supported,
        title: "完整日志：流式、过滤、崩溃与统计",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-07",
        title: "端口转发（正向/反向；需要 hdc 服务持表与设备可达）",
        support: Support::Blocked,
        blocked_reason: Some("hdc keeps the forward task table and the host listener in its server process, and the two-sided 2500-family handshake needs a live device; hvolt has no daemon and the device is unavailable"),
    },
    Capability {
        id: "DEV-08",
        support: Support::Supported,
        title: "一键诊断归档，列明缺失与权限限制",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-09",
        support: Support::Supported,
        title: "JDWP 可调试进程列表与有界跟踪",
        blocked_reason: None,
    },
    Capability {
        id: "DEV-10",
        support: Support::Supported,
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
        support: Support::Tested,
        title: "完整系统信息、系统服务与资源视图",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-13F",
        support: Support::Supported,
        title: "故障列表、筛选、读取与导出",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-14",
        support: Support::Supported,
        title: "完整 trace 类别、生命周期与定时",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-15",
        support: Support::Supported,
        title: "采样事件、采集、统计与导出",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-16",
        support: Support::Supported,
        title: "设备插件采集与导出",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-17",
        support: Support::Supported,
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
        support: Support::Supported,
        title: "包信息、清理、启停、共享包与依赖管理",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-20",
        support: Support::Supported,
        title: "系统参数查询、列举与设置",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-21",
        support: Support::Supported,
        title: "电源模式、唤醒、休眠与超时",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-22",
        support: Support::Supported,
        title: "公共事件发布、查询与结构化内容",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-23",
        support: Support::Supported,
        title: "通知查询、诊断与设置",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-24",
        support: Support::Supported,
        title: "权限与令牌查询、诊断和开关",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-26",
        support: Support::Supported,
        title: "媒体库与媒体文件完整能力",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-27",
        support: Support::Supported,
        title: "toybox 经 shell 使用，透明封装",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-28",
        support: Support::Supported,
        title: "进程终止纳入进程管理，返回结构化结果",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-29",
        support: Support::Tested,
        title: "UI 树、组件查找、输入、断言与测试运行",
        ..UNTESTED_CAP
    },
    Capability {
        id: "DEV-30",
        support: Support::Supported,
        title: "monkey 稳定性测试与 SmartPerf 采集",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-02",
        support: Support::Supported,
        title: "多输入 ABC 合并的 record/class/method/字符串冲突检测（离线切片）；合并与合并后校验未做",
        blocked_reason: Some(
            "冲突检测切片已实现；多输入 ABC 合并、合并后校验与确定性未做，能力仍为 Untested",
        ),
    },
    Capability {
        id: "BLD-01",
        title: "完整 AIM→ABC 编译链",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-03",
        title: "hvolt 原生项目图与模块转换",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-05",
        title: "资源编译、索引与资源表",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-06",
        support: Support::Supported,
        title: "类型化 hvolt.toml 源头校验 + 产物校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-08",
        title: "资源 ID 区间、定义一致性、重复与非法引用，带源码定位",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "BLD-09",
        support: Support::Supported,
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
        support: Support::Supported,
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
    // SIG-01 read half: `sign --materials` reports the material identity in process — chain
    // facts, SHA-256 and SHA-1 fingerprints, public key, keyUsage/extendedKeyUsage — and
    // `sign --elf` / `sign --local` print the same identity before signing. The mint half
    // (generate-keypair / generate-csr / generate-ca) has no in-tree implementation:
    // hapsigner 0.2.0 exposes no key generation, the SDK's `generate-*` leaves are a separate
    // Java tool family, and hvolt's only key generator (`agc-local/keytool.rs`) lives in the
    // overlay and mints one ECC P-256 key for the AGC CSR. The gap is stated, not faked
    // (work-reports/SIG-TAIL.md).
    Capability {
        id: "SIG-01",
        title: "密钥对、CSR、根/中间 CA、算法、指纹与材料校验；私钥不导出",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    // SIG-02: the purpose half is explicit now. A certificate whose `keyUsage` omits
    // digitalSignature, whose `extendedKeyUsage` omits codeSignature, or that is a CA is
    // refused before signing (`cert_policy`); the verify paths report the same contradiction as
    // a finding. Certificate issuance (`generate-cert` / `generate-app-cert` /
    // `generate-profile-cert`) stays out for the same reason as SIG-01's mint half.
    Capability {
        id: "SIG-02",
        title: "应用/profile/自定义证书、证书链、用途与有效期",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    // SIG-03 verify half: `sign --verify-profile` reads one CMS-signed profile and reports
    // its signature, chain and the bundle/device contract in process; the signing half is the
    // existing `sign --local` / `sign --release` (AGC backend) and is not re-claimed here.
    Capability {
        id: "SIG-03",
        title: "本地与 AGC profile 签名/验证",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    // SIG-04 verify half: `sign --verify` is implemented and shape-covered for both input
    // forms (ZIP package and ELF); the signing half stays with the SIG-01..03 rows.
    Capability {
        id: "SIG-04",
        title: "应用包签名与验证",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-05",
        support: Support::Supported,
        title: "ELF 尾部签名块：in-process 写入签名与只读验签（signed/format/algorithm/证书链/profile）",
        ..UNTESTED_CAP
    },
    Capability {
        id: "SIG-06",
        title: "本地签名材料来源与完整性",
        ..UNTESTED_CAP
    },
    // SIG-07: the AGC wire protocol (login, certificates, devices, provisioning) is not part of
    // this tree — it is spliced in from the `agc-local/` overlay, which the public build does
    // not carry. What the offline half can prove is implemented: a Huawei-signed provision is
    // checked against the two pinned anchors from Provisionsigntool.jar's own verify configs
    // and against its fieldConstraints.json (`sign --verify-profile`). The server-side signing
    // half (cpki-kms URL + encryptPk in the jar's sign config) cannot be reproduced without
    // Huawei's KMS key.
    Capability {
        id: "SIG-07",
        title: "AGC 认证、证书、设备与 profile 闭环",
        support: Support::Blocked,
        blocked_reason: Some(
            "AGC 网络通道不在公开构建（`agc-local` overlay 未随本二进制编译）；离线可做的华为侧              Provision 验签已落地（引脚 Huawei CBG Root CA G2 / G2 Test + fieldConstraints.json），             服务端签发需 Huawei KMS 私钥",
        ),
    },
    // SIG-08: `sdk-sign-tool-full.jar` 7.0.0.300 ships classes only — no help text, no config
    // resource, no format description — needs JRE 21 (this host has no JRE at all), and no
    // upstream source or already-signed SDK exists to check a reading against. The format is
    // therefore not derivable without decompiling the bytecode, which this project does not do
    // for signing formats: the gap is documented in work-reports/SIG-TAIL.md instead.
    Capability {
        id: "SIG-08",
        title: "SDK 目录签名、验证与清单诊断",
        support: Support::Blocked,
        blocked_reason: Some(
            "sdk-sign-tool-full.jar 无上游依据：jar 内只有 class 与 log4j 资源（无 help/config）、             需 JRE21（本机无 JRE）、无上游源码与已签 SDK 样本；不逆向 class 字节码，故不臆造格式",
        ),
    },
    Capability {
        id: "ANA-01",
        support: Support::Supported,
        title: "ABC 只读摘要：版本、record/class/method/字符串计数；完整反汇编与结构查询未做",
        blocked_reason: Some(
            "只读摘要切片已实现；完整反汇编、结构树与指令查询不在本批，能力仍为 Untested",
        ),
    },
    Capability {
        id: "ANA-06",
        support: Support::Supported,
        title: "包体统计与预算",
        ..UNTESTED_CAP
    },
    Capability {
        id: "ANA-10",
        title: "从 hvolt.toml 生成 RPCID，与设备 PCID 匹配并列缺失",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "ANA-11",
        support: Support::Supported,
        title: "ELF 只读摘要：header、section、symbol 计数/名字与 build-id；DWARF/崩溃还原未做",
        blocked_reason: Some(
            "只读 ELF 摘要已实现；DWARF 行号/变量/内联解析、地址符号化与崩溃还原不在本批，能力仍为 Untested",
        ),
    },
    Capability {
        id: "ANA-12",
        support: Support::Supported,
        title: "trace/perf/diag 离线报告",
        ..UNTESTED_CAP
    },
    Capability {
        id: "NAT-03",
        support: Support::Supported,
        title: "C/C++ 格式检查与 clang-tidy 静态分析（托管 SDK clang-format/clang-tidy）；clangd 与 LSP 未做",
        blocked_reason: Some(
            "check --fmt（clang-format --dry-run --Werror）与 check --tidy（clang-tidy 结构化诊断）已实现；clangd 语义、LSP 通道、scan-build/scan-view 与 FileCheck 未做",
        ),
    },
    Capability {
        id: "NAT-05",
        support: Support::Supported,
        title: "TEEKit 构建树清单与 native API↔syscap 映射（SDK nativeapi_syscap_config.json 双向查询）",
        blocked_reason: Some(
            "只读切片：check --syscap 解析 nativeapi_syscap_config.json 的双向映射、核对 sysroot 头文件覆盖并列出 native/build/teekit 清单；TEE 侧实际构建（cmake/mk 驱动、TA 签名）未接管",
        ),
    },
    Capability {
        id: "PKG-01",
        support: Support::Supported,
        title: "完整 HAP 组装与校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-02",
        support: Support::Supported,
        title: "完整 HSP 组装与校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-03",
        support: Support::Supported,
        title: "完整 APP/multiApp 组装与校验",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-04",
        support: Support::Supported,
        title: "HQF/APPQF 生成、校验、归包、安装与诊断",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-05",
        support: Support::Supported,
        title: "独立 RES 生成、校验、打包与内省",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-07",
        title: "版本、包名、兼容级别与设备类型归一化，带差异清单",
        support: Support::Supported,
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-08",
        support: Support::Supported,
        title: "HAP/HSP/APP 包体只读内省：元数据、ABI、资源索引与内容清单",
        ..UNTESTED_CAP
    },
    Capability {
        id: "PKG-10",
        support: Support::Supported,
        title: "HNP 打包、名称版本、HAP 集成、校验与内省",
        ..UNTESTED_CAP
    },
];

/// Why AGC commands cannot run: the backend is compiled from an overlay feature that is not
/// part of this build.
/// The row every `Untested` command starts from: contract registered, nothing claimed.
const UNTESTED: CommandSpec = CommandSpec {
    path: "",
    about: "",
    mode: None,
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

/// One flag mode, by its id (`sign.elf`).
pub fn mode(id: &str) -> Option<&'static CommandSpec> {
    COMMANDS
        .iter()
        .find(|row| row.mode.is_some() && row.path == id)
}

/// The one-line purpose of a row: the registry's own text for a path the command tree does not
/// carry (blocked, or a flag mode), the tree's `about` for everything else.
pub fn about_for(path: &str) -> String {
    if let Some(row) = spec(path) {
        if !row.about.is_empty() {
            return row.about.to_string();
        }
    }
    crate::support::cli::about_of(path).unwrap_or_default()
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

/// The executable leaves of the command tree the parser really builds.
///
/// The body is the clap walk, not a projection of [`COMMANDS`]: a projection can only ever
/// agree with itself, which is how 27 real commands stayed unregistered and six registered
/// "commands" stayed untypeable.
pub fn leaves() -> Vec<Leaf> {
    crate::support::cli::clap_leaves()
}

/// The grouping paths of that tree (a container in clap, a [`Support::Container`] row here).
pub fn groups() -> Vec<Leaf> {
    crate::support::cli::clap_groups()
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
        check_capability_support(row, &mut errors);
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
    check_abouts(&mut errors);
    for id in CAPABILITIES.iter().map(|row| row.id) {
        if !COMMANDS.iter().any(|row| row.capabilities.contains(&id)) {
            errors.push(format!("capability {id}: no command declares it"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// One sentence style for the one-line `about`: it starts with an upper-case letter, does not
/// end with a period, and names no source of this program (a rationale belongs in a `//`
/// comment, not in `--help`).
fn check_abouts(errors: &mut Vec<String>) {
    let mut tree = leaves();
    tree.extend(groups());
    for leaf in &tree {
        lint_about(&leaf.path, &leaf.about, errors);
    }
    for row in COMMANDS.iter().filter(|row| !row.about.is_empty()) {
        lint_about(row.path, row.about, errors);
    }
}

fn lint_about(path: &str, about: &str, errors: &mut Vec<String>) {
    let trimmed = about.trim();
    if trimmed.is_empty() {
        errors.push(format!("{path}: about is empty"));
        return;
    }
    let first = trimmed.chars().next().expect("non-empty");
    if !first.is_ascii_uppercase() {
        errors.push(format!(
            "{path}: about must start with an upper-case letter"
        ));
    }
    if trimmed.ends_with('.') {
        errors.push(format!(
            "{path}: about is one line and takes no final period"
        ));
    }
    for word in ["DevAction", "struct ", "boxing", "clap", "PIPELINE"] {
        if trimmed.contains(word) {
            errors.push(format!("{path}: about leaks `{word}`"));
        }
    }
}

/// A capability's verdict follows its evidence: it never claims more than the commands that
/// declare it, and it does not stay `Untested` once every non-container declarer is implemented.
fn check_capability_support(row: &Capability, errors: &mut Vec<String>) {
    let declaring: Vec<Support> = COMMANDS
        .iter()
        .filter(|command| command.capabilities.contains(&row.id))
        .filter(|command| command.support != Support::Container)
        .map(|command| command.support)
        .collect();
    if declaring.is_empty() {
        return;
    }
    // `Tested` is device evidence for the whole declared surface, so every declarer must carry
    // it. `Supported` needs one implemented declarer and no blocked one: a row that still
    // declares a gap of its own cannot be covered. `Untested` is stale the moment the rule
    // says `Supported` — that lag is what `hvolt skill capabilities` used to report for the
    // whole main chain.
    let all_tested = declaring.iter().all(|support| *support == Support::Tested);
    let any_blocked = declaring.contains(&Support::Blocked);
    let any_implemented = declaring
        .iter()
        .any(|support| matches!(support, Support::Supported | Support::Tested));
    match row.support {
        Support::Tested if !all_tested => errors.push(format!(
            "capability {}: claims tested, but a declaring command is not",
            row.id
        )),
        Support::Supported if any_blocked || !any_implemented => errors.push(format!(
            "capability {}: claims supported, but a declaring command is blocked or absent",
            row.id
        )),
        Support::Untested if !any_blocked && any_implemented => errors.push(format!(
            "capability {}: a declaring command is implemented — the verdict is stale",
            row.id
        )),
        _ => {}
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
    // The command tree owns the wording of every path it carries; the registry owns it only for
    // a row the tree cannot describe (blocked, or a flag mode).
    let registry_owns_about = row.support == Support::Blocked || row.mode.is_some();
    if registry_owns_about && row.about.is_empty() {
        errors.push(format!("{}: about is required", row.path));
    }
    if !registry_owns_about && !row.about.is_empty() {
        errors.push(format!(
            "{}: the command tree owns this about, not the registry",
            row.path
        ));
    }
    if let Some(command) = row.mode {
        match spec(command) {
            None => errors.push(format!(
                "{}: mode of an unregistered command {command}",
                row.path
            )),
            Some(parent) if matches!(parent.support, Support::Blocked | Support::Container) => {
                errors.push(format!(
                    "{}: mode of {command}, which is not runnable",
                    row.path
                ))
            }
            Some(_) => {}
        }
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
    // The top-level convenience leaves that act on a device belong to the device domain even
    // without the prefix: `push`/`uninstall` are the deploy chain, `start` launches on the
    // device, `screenshot` and `ui` are the two device reads under their short names.
    let device_domain = row.path == "device"
        || row.path.starts_with("device.")
        || matches!(row.path, "push" | "start" | "uninstall");
    let device_scope = row.target_scope == TargetScope::Device;
    if device_domain != device_scope {
        errors.push(format!(
            "{}: device domain and target scope disagree",
            row.path
        ));
    }
}

/// The ratchet against the command tree, in both directions.
///
/// A row the tree carries must be a leaf, a leaf must have a row, and the row's kind must match
/// the tree's: a `Container` row is a clap group, a runnable row is a clap leaf, a flag mode is
/// neither, and a `Blocked` row is not in the tree at all. `about` is not compared because it
/// has one home: [`about_for`] reads it from this same tree.
pub fn check_against(leaves: &[Leaf], groups: &[Leaf]) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let in_leaves = |path: &str| leaves.iter().any(|leaf| leaf.path == path);
    let in_groups = |path: &str| groups.iter().any(|group| group.path == path);
    for row in COMMANDS {
        if row.mode.is_some() {
            if in_leaves(row.path) || in_groups(row.path) {
                errors.push(format!(
                    "{}: a flag mode cannot be a command or a grouping path",
                    row.path
                ));
            }
            continue;
        }
        match row.support {
            // A blocked path is either absent from the tree (the usual case) or present and
            // answering a backend error (`agc login` is typeable and says the backend is gone).
            Support::Blocked => {}
            Support::Container => {
                if !in_groups(row.path) {
                    errors.push(format!(
                        "{}: container row without a grouping path",
                        row.path
                    ));
                }
            }
            _ => {
                if !in_leaves(row.path) {
                    errors.push(format!(
                        "{}: registered but missing from the tree",
                        row.path
                    ));
                }
            }
        }
    }
    for leaf in leaves {
        match spec(&leaf.path) {
            None => errors.push(format!("{}: in the tree but not registered", leaf.path)),
            Some(row) if row.mode.is_some() => errors.push(format!(
                "{}: a command leaf cannot be registered as a flag mode",
                leaf.path
            )),
            Some(row) if row.support == Support::Container => errors.push(format!(
                "{}: a tree leaf cannot be registered as a container",
                leaf.path
            )),
            Some(_) => {}
        }
    }
    for group in groups {
        match spec(&group.path) {
            None => errors.push(format!("{}: grouping path not registered", group.path)),
            // `agc.certs` groups `delete` and also runs on its own: grouping paths are the
            // container rows plus the blocked ones the tree still carries.
            Some(row) if !matches!(row.support, Support::Container | Support::Blocked) => errors
                .push(format!(
                    "{}: grouping path without a container row",
                    group.path
                )),
            Some(_) => {}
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
    /// really calls the implementation.
    ///
    /// `Untested` here means "no implementing command to read a verdict from"; a row whose
    /// declarers are implemented takes that verdict (M10: the support state is evidence, and a
    /// row that stays `Untested` while `hvolt pack` runs it is metadata lag).
    const U1_ROWS: &[(&str, &[&str])] = &[
        ("BLD-08", &["build"]),
        ("PKG-04", &["pack"]),
        ("PKG-05", &["pack"]),
        ("PKG-07", &["build"]),
        ("PKG-10", &["pack"]),
        // SIG-01 / SIG-02 graduated in SIG-TAIL (2026-12-11): `sign --materials` and the
        // explicit keyUsage/extendedKeyUsage check back them, with `sign.materials` linked here
        // and the readings in work-reports/SIG-TAIL.md. They are no longer "declared only".
        ("ANA-10", &["build"]),
    ];

    #[test]
    fn every_u1_row_is_declared_and_links_the_real_command() {
        for &(id, commands) in U1_ROWS {
            let row = capability(id).unwrap_or_else(|| panic!("{id} is not registered"));
            // PKG-04/PKG-05 are declared by `pack`, which is a supported row, so the verdict
            // follows it; the other three are declared only by contract-only rows and stay
            // `Untested`. The old assertion pinned every row to `Untested`, which is exactly the
            // metadata lag M10 fixes.
            let declaring: Vec<Support> = COMMANDS
                .iter()
                .filter(|command| command.capabilities.contains(&id))
                .map(|command| command.support)
                .collect();
            let expected = if declaring
                .iter()
                .all(|support| *support == Support::Supported)
            {
                Support::Supported
            } else {
                Support::Untested
            };
            assert_eq!(
                row.support, expected,
                "{id}: verdict must follow its declarers"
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
        "device.admin",
        "device.fport",
        "device.rport",
        "deps.add",
        "deps.remove",
        "deps.install",
        "deps.check",
        "deps.publish",
        "sdk.install",
        "sdk.native",
        "sdk.sign",
        "agc.logout",
        "agc.profile",
        "agc.sign",
    ];

    #[test]
    fn declared_without_a_leaf_is_blocked_and_named() {
        for path in DECLARED_WITHOUT_A_LEAF {
            let row = spec(path).unwrap_or_else(|| panic!("{path} is registered"));
            assert_eq!(row.support, Support::Blocked, "{path}: must be blocked");
            let reason = row.blocked_reason.expect("check() requires a reason");
            // M10: the reason is user-facing (what to run instead), not a note about the clap
            // tree; it must stay non-empty and free of the internal vocabulary.
            assert!(!reason.trim().is_empty(), "{path}: empty reason");
            assert!(
                !reason.contains("clap has no") && !reason.contains("PIPELINE"),
                "{path}: reason leaks internal vocabulary: {reason}"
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
    fn old_parent_paths_are_containers_not_capability_gaps() {
        for path in OLD_PARENTS {
            let row = spec(path).unwrap_or_else(|| panic!("{path} is registered"));
            // A grouping path is not a gap: `hvolt config get` works, so `config` must not be
            // advertised as blocked (`container` says exactly that).
            assert_eq!(
                row.support,
                Support::Container,
                "{path}: must be a container"
            );
            assert!(
                row.blocked_reason.is_none(),
                "{path}: a container carries no blocked reason"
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
