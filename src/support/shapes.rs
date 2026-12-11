// shapes: the output-data contract — what each command payload and each JSONL event line
// carries, field by field.
//
// The three-way truth split gives every fact one home: output shape lives here, the command →
// shape / event / capability links live in `registry`, and the support verdict lives in
// `registry::CAPABILITIES`. A schema renderer (`registry_schema`) turns these tables into JSON
// Schema; a payload that drifts from its row fails `validate`, not a human review.

use std::hash::{Hash, Hasher};

/// A JSON type the contract admits.
///
/// `Obj` is any JSON object; the nested contract behind it (a rendered schema, a
/// `result::Diagnostic`) is owned by the batch that emits it. `Ref`/`RefList` point at another
/// shape in [`SHAPES`] by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ty {
    Str,
    Bool,
    UInt,
    Int,
    Obj,
    StrList,
    UIntList,
    Ref(&'static str),
    RefList(&'static str),
}

/// Where a field sits in a payload: always there, possibly absent, or present but null.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Presence {
    Required,
    Optional,
    Nullable,
}

/// One payload field: name, type, presence, and the one-line description consumers read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Field {
    pub name: &'static str,
    pub ty: Ty,
    pub presence: Presence,
    pub doc: &'static str,
}

/// A command payload shape, keyed by `id` (the string a `CommandSpec.data` points at).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Shape {
    pub id: &'static str,
    pub doc: &'static str,
    pub fields: &'static [Field],
}

/// One JSONL event line shape, keyed by `id` (the line's `type`). The `schema` and `type`
/// members themselves are the renderer's business, not a field here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventSpec {
    pub id: &'static str,
    pub doc: &'static str,
    pub fields: &'static [Field],
}

/// Shorthand for the field tables below.
pub const fn field(name: &'static str, ty: Ty, presence: Presence, doc: &'static str) -> Field {
    Field {
        name,
        ty,
        presence,
        doc,
    }
}

/// The payload shapes registered so far. Only commands whose payload exists register a shape;
/// an unimplemented command claims no data (see `registry::check`).
pub static SHAPES: &[Shape] = &[
    Shape {
        id: "skill.entry",
        doc: "一条内嵌 skill 文档的条目",
        fields: &[
            field("id", Ty::Str, Presence::Required, "skill 文档 id"),
            field("description", Ty::Str, Presence::Required, "一句话说明"),
        ],
    },
    Shape {
        id: "check.fmt.diagnostic",
        doc: "clang-format 的一条诊断：文件、行列、消息与错误码",
        fields: &[
            field("code", Ty::Str, Presence::Required, "诊断码（CHECK.FMT）"),
            field("file", Ty::Str, Presence::Required, "源文件"),
            field("line", Ty::UInt, Presence::Required, "行号"),
            field("column", Ty::UInt, Presence::Required, "列号"),
            field("message", Ty::Str, Presence::Required, "clang-format 消息"),
        ],
    },
    Shape {
        id: "check.fmt.data",
        doc: "`check --fmt` 的只读结果：工具、版本、文件、诊断与 clang-format 退出码",
        fields: &[
            field("tool", Ty::Str, Presence::Required, "clang-format 路径"),
            field("tool_version", Ty::Str, Presence::Required, "clang-format 版本"),
            field("files", Ty::UInt, Presence::Required, "检查文件数"),
            field("sources", Ty::StrList, Presence::Required, "检查的源文件"),
            field(
                "diagnostics",
                Ty::RefList("check.fmt.diagnostic"),
                Presence::Required,
                "格式诊断",
            ),
            field("exit_code", Ty::Int, Presence::Required, "clang-format 退出码"),
        ],
    },
    Shape {
        id: "analyze.input",
        doc: "被分析文件的身份：路径、字节数、摘要与识别出的格式",
        fields: &[
            field("path", Ty::Str, Presence::Required, "输入路径"),
            field("bytes", Ty::UInt, Presence::Required, "文件字节数"),
            field("sha256", Ty::Str, Presence::Required, "文件摘要"),
            field(
                "format",
                Ty::Str,
                Presence::Required,
                "识别出的格式（trace-ftrace/trace-manifest/perf-json/perf-csv/perf-manifest/diag-tar/hap-zip/hsp-zip/app-zip/abc/elf）",
            ),
        ],
    },
    Shape {
        id: "analyze.range",
        doc: "trace 的时间范围（毫秒整数，避免浮点往返）",
        fields: &[
            field("start_ms", Ty::UInt, Presence::Required, "最早事件（ms）"),
            field("end_ms", Ty::UInt, Presence::Required, "最晚事件（ms）"),
            field("span_ms", Ty::UInt, Presence::Required, "跨度（ms）"),
        ],
    },
    Shape {
        id: "analyze.count",
        doc: "trace 里一类事件的计数",
        fields: &[
            field("name", Ty::Str, Presence::Required, "事件名"),
            field("count", Ty::UInt, Presence::Required, "出现次数"),
        ],
    },
    Shape {
        id: "analyze.task",
        doc: "trace 里的一个任务（comm + pid）与它的出现次数",
        fields: &[
            field("task", Ty::Str, Presence::Required, "comm"),
            field("pid", Ty::UInt, Presence::Required, "pid"),
            field("count", Ty::UInt, Presence::Required, "出现次数"),
        ],
    },
    Shape {
        id: "analyze.cpu",
        doc: "trace 里一个 CPU 的行数",
        fields: &[
            field("cpu", Ty::UInt, Presence::Required, "CPU 编号"),
            field("count", Ty::UInt, Presence::Required, "该 CPU 的事件行数"),
        ],
    },
    Shape {
        id: "analyze.trace",
        doc: "trace 报告：manifest 事实、payload 身份与直方图",
        fields: &[
            field("manifest_path", Ty::Str, Presence::Required, "manifest 路径"),
            field("ftrace_path", Ty::Str, Presence::Required, "ftrace 路径"),
            field("bytes", Ty::UInt, Presence::Required, "ftrace 字节数"),
            field("sha256", Ty::Str, Presence::Required, "ftrace 摘要"),
            field("categories", Ty::StrList, Presence::Required, "采集类别"),
            field("duration_s", Ty::UInt, Presence::Required, "采集时长（秒）"),
            field("buffer_kb", Ty::UInt, Presence::Required, "缓冲（KB）"),
            field("truncated", Ty::Bool, Presence::Required, "manifest 是否标记截断"),
            field("event_count", Ty::UInt, Presence::Required, "不同事件数"),
            field("task_count", Ty::UInt, Presence::Required, "不同任务数"),
            field("cpu_count", Ty::UInt, Presence::Required, "出现过的 CPU 数"),
            field(
                "time_range",
                Ty::Ref("analyze.range"),
                Presence::Required,
                "事件时间范围",
            ),
            field(
                "events",
                Ty::RefList("analyze.count"),
                Presence::Required,
                "按次数排序的事件（最多 50 条）",
            ),
            field(
                "tasks",
                Ty::RefList("analyze.task"),
                Presence::Required,
                "按次数排序的任务（最多 50 条）",
            ),
            field(
                "cpus",
                Ty::RefList("analyze.cpu"),
                Presence::Required,
                "每个 CPU 的行数",
            ),
            field(
                "unparsed_lines",
                Ty::UInt,
                Presence::Required,
                "不符合 ftrace 文本形状的行数",
            ),
        ],
    },
    Shape {
        id: "analyze.series",
        doc: "perf 一列（CPU/负载/内存/每核）的统计",
        fields: &[
            field("name", Ty::Str, Presence::Required, "列名"),
            field("unit", Ty::Str, Presence::Required, "单位（%/空/kB）"),
            field("count", Ty::UInt, Presence::Required, "样本数"),
            field("min", Ty::Str, Presence::Required, "最小值（十进制字符串）"),
            field("max", Ty::Str, Presence::Required, "最大值（十进制字符串）"),
            field("avg", Ty::Str, Presence::Required, "均值（十进制字符串）"),
            field("last", Ty::Str, Presence::Required, "最后一个样本"),
        ],
    },
    Shape {
        id: "analyze.perf",
        doc: "perf 报告：样本数、每列统计、边界与截断",
        fields: &[
            field("format", Ty::Str, Presence::Required, "series 格式（json/csv）"),
            field("samples", Ty::UInt, Presence::Required, "样本数"),
            field("cores", Ty::StrList, Presence::Required, "每核列名"),
            field(
                "series",
                Ty::RefList("analyze.series"),
                Presence::Required,
                "每列统计",
            ),
            field(
                "boundaries",
                Ty::StrList,
                Presence::Required,
                "工具记录的能力/权限边界",
            ),
            field("truncated", Ty::Bool, Presence::Required, "manifest 是否标记截断"),
            field(
                "duration_s",
                Ty::UInt,
                Presence::Nullable,
                "请求时长（秒）",
            ),
            field(
                "interval_ms",
                Ty::UInt,
                Presence::Nullable,
                "请求间隔（毫秒）",
            ),
        ],
    },
    Shape {
        id: "analyze.diag",
        doc: "诊断归档摘要：内嵌 manifest、成员数与成员名",
        fields: &[
            field("manifest", Ty::Obj, Presence::Required, "归档内的 manifest.json"),
            field("members", Ty::UInt, Presence::Required, "成员数"),
            field("bytes", Ty::UInt, Presence::Required, "成员字节合计"),
            field(
                "names",
                Ty::StrList,
                Presence::Required,
                "成员名（最多 50 个）",
            ),
            field(
                "names_truncated",
                Ty::Bool,
                Presence::Required,
                "成员名是否被截断",
            ),
            field("failed_count", Ty::UInt, Presence::Required, "失败段数"),
        ],
    },
    Shape {
        id: "analyze.package.module",
        doc: "包内 module.json 的元数据摘要",
        fields: &[
            field("bundle", Ty::Str, Presence::Nullable, "bundleName"),
            field("version", Ty::Str, Presence::Nullable, "versionName"),
            field("minAPIVersion", Ty::UInt, Presence::Nullable, "minAPIVersion"),
            field(
                "targetAPIVersion",
                Ty::UInt,
                Presence::Nullable,
                "targetAPIVersion",
            ),
        ],
    },
    Shape {
        id: "analyze.package.pack",
        doc: "包内 pack.info 的 package/type 摘要",
        fields: &[
            field("package", Ty::Str, Presence::Nullable, "bundleName"),
            field("type", Ty::Str, Presence::Nullable, "bundleType"),
        ],
    },
    Shape {
        id: "analyze.package",
        doc: "HAP/HSP/APP 包体摘要：条目、元数据、ABI、资源索引与重复条目",
        fields: &[
            field("entries", Ty::UInt, Presence::Required, "zip 条目数"),
            field("bytes", Ty::UInt, Presence::Required, "条目解压后字节合计"),
            field(
                "compressed_bytes",
                Ty::UInt,
                Presence::Required,
                "条目压缩后字节合计",
            ),
            field(
                "compression_ratio",
                Ty::Str,
                Presence::Required,
                "解压/压缩比（两位小数字符串）",
            ),
            field(
                "module",
                Ty::Ref("analyze.package.module"),
                Presence::Nullable,
                "module.json 元数据（APP 包为 null）",
            ),
            field(
                "pack",
                Ty::Ref("analyze.package.pack"),
                Presence::Nullable,
                "pack.info 摘要",
            ),
            field("abis", Ty::StrList, Presence::Required, "libs/<abi>/ 中的 ABI 列表"),
            field(
                "resource_index",
                Ty::Bool,
                Presence::Required,
                "resources.index 是否存在",
            ),
            field(
                "duplicate_entries",
                Ty::StrList,
                Presence::Required,
                "重复的 zip 条目名",
            ),
        ],
    },
    Shape {
        id: "analyze.abc",
        doc: "PANDA .abc 只读摘要：版本、record/class/method/字符串计数与可解析性",
        fields: &[
            field("version", Ty::Str, Presence::Required, "4 字节 PANDA 版本"),
            field("records", Ty::UInt, Presence::Required, "record 数"),
            field("classes", Ty::UInt, Presence::Required, "class 数"),
            field("methods", Ty::UInt, Presence::Required, "method 数"),
            field("strings", Ty::UInt, Presence::Required, "字段/方法名字符串数"),
            field("bytes", Ty::UInt, Presence::Required, "文件字节数"),
            field(
                "parseable",
                Ty::Bool,
                Presence::Required,
                "class 表与名字字符串是否可解析",
            ),
            field("record_conflicts", Ty::UInt, Presence::Required, "重复 record 名计数"),
            field(
                "record_conflict_names",
                Ty::StrList,
                Presence::Required,
                "重复 record 名（最多 5 个）",
            ),
            field("class_conflicts", Ty::UInt, Presence::Required, "重复 class 名计数"),
            field(
                "class_conflict_names",
                Ty::StrList,
                Presence::Required,
                "重复 class 名（最多 5 个）",
            ),
            field(
                "method_conflicts",
                Ty::UInt,
                Presence::Required,
                "同一 class 内重复 method 名计数",
            ),
            field(
                "method_conflict_names",
                Ty::StrList,
                Presence::Required,
                "重复 method（Class::method，最多 5 个）",
            ),
            field(
                "string_anomalies",
                Ty::UInt,
                Presence::Required,
                "字符串表异常计数（无效偏移/重复内容）",
            ),
            field(
                "string_anomaly_details",
                Ty::StrList,
                Presence::Required,
                "字符串表异常（最多 5 条）",
            ),
        ],
    },
    Shape {
        id: "analyze.elf.section",
        doc: "ELF 一个 section 的名字、类型与大小",
        fields: &[
            field("name", Ty::Str, Presence::Required, "section 名（不可解析时为空）"),
            field("type", Ty::Str, Presence::Required, "section 类型（PROGBITS/SYMTAB/…）"),
            field("size", Ty::UInt, Presence::Required, "section 字节数"),
        ],
    },
    Shape {
        id: "analyze.elf",
        doc: "ELF 只读摘要：class/endian/machine/type、section、符号计数与 build-id",
        fields: &[
            field("class", Ty::Str, Presence::Required, "ELF32/ELF64"),
            field("endian", Ty::Str, Presence::Required, "little/big"),
            field("machine", Ty::Str, Presence::Required, "machine 名"),
            field("machine_id", Ty::UInt, Presence::Required, "e_machine"),
            field("type", Ty::Str, Presence::Required, "REL/EXEC/DYN/CORE"),
            field("type_id", Ty::UInt, Presence::Required, "e_type"),
            field("bytes", Ty::UInt, Presence::Required, "文件字节数"),
            field("section_count", Ty::UInt, Presence::Required, "section 数"),
            field(
                "sections",
                Ty::RefList("analyze.elf.section"),
                Presence::Required,
                "section 列表（最多 512 个）",
            ),
            field("symbol_tables", Ty::UInt, Presence::Required, "符号表数（SYMTAB/DYNSYM）"),
            field("symbol_count", Ty::UInt, Presence::Required, "符号总数"),
            field("symbols", Ty::StrList, Presence::Required, "前若干个符号名"),
            field("build_id", Ty::Str, Presence::Nullable, "GNU build-id（hex）"),
        ],
    },
    Shape {
        id: "analyze.data",
        doc: "`analyze` 的结果载荷：识别出的一类产物摘要与告警（没有 pass/fail）",
        fields: &[
            field("kind", Ty::Str, Presence::Required, "识别出的类型（trace/perf/diag/package/abc/elf）"),
            field("input", Ty::Ref("analyze.input"), Presence::Required, "输入身份"),
            field(
                "trace",
                Ty::Ref("analyze.trace"),
                Presence::Nullable,
                "trace 报告",
            ),
            field(
                "perf",
                Ty::Ref("analyze.perf"),
                Presence::Nullable,
                "perf 报告",
            ),
            field(
                "diag",
                Ty::Ref("analyze.diag"),
                Presence::Nullable,
                "诊断归档摘要",
            ),
            field(
                "package",
                Ty::Ref("analyze.package"),
                Presence::Nullable,
                "HAP/HSP/APP 包体摘要",
            ),
            field(
                "abc",
                Ty::Ref("analyze.abc"),
                Presence::Nullable,
                "PANDA .abc 摘要",
            ),
            field(
                "elf",
                Ty::Ref("analyze.elf"),
                Presence::Nullable,
                "ELF 摘要",
            ),
            field("warnings", Ty::StrList, Presence::Required, "只读告警（不影响退出码）"),
        ],
    },
    Shape {
        id: "sign.elf.data",
        doc: "`sign --elf` 的结果：输入/输出身份、签名事实与写后自校验",
        fields: &[
            field(
                "schema",
                Ty::Str,
                Presence::Required,
                "载荷版本（hvolt.sign.elf/v1）",
            ),
            field(
                "input",
                Ty::Ref("analyze.input"),
                Presence::Required,
                "被签名的 ELF 身份",
            ),
            field(
                "output",
                Ty::Str,
                Presence::Required,
                "签名后写出的路径",
            ),
            field(
                "output_bytes",
                Ty::UInt,
                Presence::Required,
                "输出文件字节数",
            ),
            field(
                "output_sha256",
                Ty::Str,
                Presence::Required,
                "输出文件 SHA-256",
            ),
            field(
                "signed",
                Ty::Bool,
                Presence::Required,
                "写后自校验是否通过（失败走契约错误，不出载荷）",
            ),
            field(
                "format",
                Ty::Str,
                Presence::Required,
                "hapsigner 验签的输入形态（Elf）",
            ),
            field(
                "algorithm",
                Ty::Str,
                Presence::Nullable,
                "CMS 签名算法（profile 缺省时为空）",
            ),
            field(
                "certificate_count",
                Ty::UInt,
                Presence::Required,
                "profile 证书链的证书数",
            ),
            field(
                "has_profile",
                Ty::Bool,
                Presence::Required,
                "签名区是否带 profile 块",
            ),
            field(
                "signing_block_version",
                Ty::UInt,
                Presence::Nullable,
                "签名块版本（ELF 不报此字段）",
            ),
            field(
                "property_count",
                Ty::UInt,
                Presence::Required,
                "可选属性块数（ELF 恒为 0）",
            ),
        ],
    },
    Shape {
        id: "analyze.elf-sign.data",
        doc: "`analyze --elf-sign` 的只读结果：ELF 尾部签名块的输入身份与验签事实",
        fields: &[
            field(
                "schema",
                Ty::Str,
                Presence::Required,
                "载荷版本（hvolt.analyze.elf-sign/v1）",
            ),
            field(
                "input",
                Ty::Ref("analyze.input"),
                Presence::Required,
                "被验签文件的身份",
            ),
            field(
                "signed",
                Ty::Bool,
                Presence::Required,
                "sign block 是否验签通过（失败走契约错误，不出载荷）",
            ),
            field(
                "format",
                Ty::Str,
                Presence::Required,
                "hapsigner 验签的输入形态（Elf）",
            ),
            field(
                "algorithm",
                Ty::Str,
                Presence::Nullable,
                "CMS 签名算法（profile 缺省时为空）",
            ),
            field(
                "certificate_count",
                Ty::UInt,
                Presence::Required,
                "profile 证书链的证书数",
            ),
            field(
                "has_profile",
                Ty::Bool,
                Presence::Required,
                "签名区是否带 profile 块",
            ),
            field(
                "signing_block_version",
                Ty::UInt,
                Presence::Nullable,
                "签名块版本（ELF 不报此字段）",
            ),
            field(
                "property_count",
                Ty::UInt,
                Presence::Required,
                "可选属性块数（ELF 恒为 0）",
            ),
        ],
    },
    Shape {
        id: "skill.list.data",
        doc: "`skill.list` 的结果载荷：内嵌文档清单",
        fields: &[
            field("version", Ty::Str, Presence::Required, "hvolt 版本"),
            field(
                "content_hash",
                Ty::Str,
                Presence::Required,
                "内嵌文档内容指纹（16 hex）",
            ),
            field(
                "registry_hash",
                Ty::Str,
                Presence::Required,
                "命令注册表指纹（16 hex）；变化即契约变过",
            ),
            field(
                "skills",
                Ty::RefList("skill.entry"),
                Presence::Required,
                "内嵌 skill 文档清单",
            ),
        ],
    },
    Shape {
        id: "skill.show.data",
        doc: "`skill.show` 的结果载荷：一篇文档",
        fields: &[
            field("id", Ty::Str, Presence::Required, "skill 文档 id"),
            field("description", Ty::Str, Presence::Required, "一句话说明"),
            field("content", Ty::Str, Presence::Required, "文档全文"),
        ],
    },
    Shape {
        id: "event.schema.entry",
        doc: "一条事件线的 schema 包装",
        fields: &[
            field(
                "id",
                Ty::Str,
                Presence::Required,
                "事件名（hvolt.event/v1 行的 type）",
            ),
            field(
                "schema",
                Ty::Obj,
                Presence::Required,
                "该事件行的 JSON Schema",
            ),
        ],
    },
    Shape {
        id: "command.schema.entry",
        doc: "一条命令的 schema 条目",
        fields: &[
            field("path", Ty::Str, Presence::Required, "命令路径（`.` 连接）"),
            field("about", Ty::Str, Presence::Required, "一句话说明"),
            field(
                "support",
                Ty::Str,
                Presence::Required,
                "supported|tested|blocked|untested",
            ),
            field(
                "data",
                Ty::Obj,
                Presence::Nullable,
                "结果 data 的 JSON Schema；未声明形状的命令为 null",
            ),
            field(
                "events",
                Ty::RefList("event.schema.entry"),
                Presence::Required,
                "可发出事件的 JSON Schema",
            ),
        ],
    },
    Shape {
        id: "skill.schema.data",
        doc: "`skill.schema` 的结果载荷",
        fields: &[
            field("version", Ty::Str, Presence::Required, "hvolt 版本"),
            field(
                "registry_hash",
                Ty::Str,
                Presence::Required,
                "命令注册表指纹",
            ),
            field(
                "scope",
                Ty::Str,
                Presence::Nullable,
                "限定单条命令的路径；未限定时为 null",
            ),
            field(
                "commands",
                Ty::RefList("command.schema.entry"),
                Presence::Required,
                "匹配的命令 schema 条目",
            ),
        ],
    },
    Shape {
        id: "command.state.entry",
        doc: "一条命令的支持状态条目",
        fields: &[
            field("path", Ty::Str, Presence::Required, "命令路径（`.` 连接）"),
            field(
                "support",
                Ty::Str,
                Presence::Required,
                "supported|tested|blocked|untested",
            ),
            field(
                "blocked_reason",
                Ty::Str,
                Presence::Nullable,
                "Blocked 时的原因；其余状态为 null",
            ),
            field(
                "capabilities",
                Ty::StrList,
                Presence::Required,
                "声明覆盖的能力矩阵行 id",
            ),
        ],
    },
    Shape {
        id: "capability.state.entry",
        doc: "一条能力矩阵行的状态条目",
        fields: &[
            field(
                "id",
                Ty::Str,
                Presence::Required,
                "ALIGNED-CAPABILITIES 行 id",
            ),
            field("title", Ty::Str, Presence::Required, "对齐裁定的一句话"),
            field(
                "support",
                Ty::Str,
                Presence::Required,
                "supported|tested|blocked|untested",
            ),
            field(
                "blocked_reason",
                Ty::Str,
                Presence::Nullable,
                "Blocked 时的原因；其余状态为 null",
            ),
            field(
                "commands",
                Ty::StrList,
                Presence::Required,
                "声明该能力的命令路径",
            ),
        ],
    },
    Shape {
        id: "skill.capabilities.data",
        doc: "`skill.capabilities` 的结果载荷",
        fields: &[
            field("version", Ty::Str, Presence::Required, "hvolt 版本"),
            field(
                "registry_hash",
                Ty::Str,
                Presence::Required,
                "命令注册表指纹",
            ),
            field(
                "capabilities",
                Ty::RefList("capability.state.entry"),
                Presence::Required,
                "能力矩阵行状态",
            ),
            field(
                "commands",
                Ty::RefList("command.state.entry"),
                Presence::Required,
                "命令支持状态",
            ),
        ],
    },
    Shape {
        id: "pack.data",
        doc: "`pack` 的结果载荷：一次不重编译的重组装",
        fields: &[
            field("product", Ty::Str, Presence::Required, "产品名"),
            field("package", Ty::Str, Presence::Required, "包名（模块名）"),
            field("unsigned", Ty::Str, Presence::Required, "未签名产物路径"),
            field(
                "signed",
                Ty::Str,
                Presence::Nullable,
                "签名产物路径；无签名声明时为 null",
            ),
            field(
                "bytes",
                Ty::UInt,
                Presence::Required,
                "最终产物字节数（signed 存在时为签名产物，否则为未签名产物）",
            ),
            field("sha256", Ty::Str, Presence::Required, "同一产物的 SHA-256"),
        ],
    },
    Shape {
        id: "device.shell.data",
        doc: "`device.shell` 的结果载荷：一次远端命令的结束状态",
        fields: &[
            field(
                "end",
                Ty::Str,
                Presence::Required,
                "exited|exit_unknown|timed_out|transport_broken",
            ),
            field(
                "remote_exit",
                Ty::UInt,
                Presence::Nullable,
                "远端退出码；只有 end=exited 时有",
            ),
            field(
                "output",
                Ty::Str,
                Presence::Required,
                "命令输出（UTF-8 lossy；--json 时 stdout 只有本载荷）",
            ),
            field("output_bytes", Ty::UInt, Presence::Required, "输出字节数"),
            field(
                "trailing_after_exit",
                Ty::Bool,
                Presence::Required,
                "退出记录之后是否还有输出（后台子进程）",
            ),
        ],
    },
    Shape {
        id: "device.entry",
        doc: "`device list` 的一行：枚举到的设备或持久目标",
        fields: &[
            field("serial", Ty::Str, Presence::Required, "序列号或地址"),
            field("state", Ty::Str, Presence::Required, "Connected / Configured"),
            field("transport", Ty::Str, Presence::Required, "USB / TCP"),
            field("connection", Ty::Str, Presence::Required, "本地连接列（localhost / target）"),
            field("description", Ty::Str, Presence::Required, "一行说明"),
            field("source", Ty::Str, Presence::Required, "usb / config"),
        ],
    },
    Shape {
        id: "device.list.data",
        doc: "`device list` 的结果载荷：设备行与持久目标",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "行数"),
            field("usb_count", Ty::UInt, Presence::Required, "USB 枚举行数"),
            field("devices", Ty::RefList("device.entry"), Presence::Required, "设备行"),
            field("target", Ty::Str, Presence::Nullable, "持久安装目标"),
            field("target_source", Ty::Str, Presence::Nullable, "目标来源（config）"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断（枚举不截断）"),
        ],
    },
    Shape {
        id: "push.package",
        doc: "`push` 安装的一个包：文件本身的大小/摘要与包内声明的身份",
        fields: &[
            field("path", Ty::Str, Presence::Required, "本地包路径"),
            field("bytes", Ty::UInt, Presence::Required, "文件字节数"),
            field("sha256", Ty::Str, Presence::Required, "文件摘要"),
            field("bundle", Ty::Str, Presence::Nullable, "包内 module.json 的 bundleName"),
            field("version", Ty::Str, Presence::Nullable, "包内 app.versionName"),
        ],
    },
    Shape {
        id: "push.data",
        doc: "`push` 的结果载荷：安装结论、目标与包的清单",
        fields: &[
            field("installed", Ty::Bool, Presence::Required, "是否安装成功"),
            field("device", Ty::Str, Presence::Nullable, "目标设备（addr/serial）"),
            field("count", Ty::UInt, Presence::Required, "包数"),
            field("bytes", Ty::UInt, Presence::Required, "包总字节数"),
            field("packages", Ty::RefList("push.package"), Presence::Required, "包清单"),
        ],
    },
    Shape {
        id: "device.app.lifecycle.data",
        doc: "`device.app start/force-stop` 的结果载荷：实际 argv 与设备原文",
        fields: &[
            field("action", Ty::Str, Presence::Required, "start / force-stop"),
            field("bundle", Ty::Str, Presence::Required, "bundle 名"),
            field("ability", Ty::Str, Presence::Nullable, "ability 名（force-stop 为 null）"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("ok", Ty::Bool, Presence::Required, "命令是否成功"),
            field("output", Ty::Str, Presence::Required, "设备原文"),
        ],
    },
    Shape {
        id: "device.app.ability",
        doc: "bundle 的一个 ability",
        fields: &[
            field("name", Ty::Str, Presence::Required, "ability 名"),
            field("module", Ty::Str, Presence::Nullable, "所属模块"),
            field("kind", Ty::Str, Presence::Nullable, "ability 类型（原样数字/字符串）"),
            field("label", Ty::Str, Presence::Nullable, "label 资源"),
            field("label_id", Ty::UInt, Presence::Nullable, "label 资源 id"),
            field("exported", Ty::Bool, Presence::Nullable, "是否导出"),
        ],
    },
    Shape {
        id: "device.app.info.data",
        doc: "`device.app info` 的结果载荷：bundle 事实与 ability 列表",
        fields: &[
            field("bundle", Ty::Str, Presence::Required, "bundle 名"),
            field("version_name", Ty::Str, Presence::Nullable, "版本名"),
            field("version_code", Ty::UInt, Presence::Nullable, "版本号"),
            field("uid", Ty::UInt, Presence::Nullable, "uid"),
            field("app_id", Ty::Str, Presence::Nullable, "appId"),
            field("code_path", Ty::Str, Presence::Nullable, "安装路径"),
            field("vendor", Ty::Str, Presence::Nullable, "vendor"),
            field("description", Ty::Str, Presence::Nullable, "描述"),
            field("update_time", Ty::UInt, Presence::Nullable, "更新时间（ms）"),
            field("first_install_time", Ty::UInt, Presence::Nullable, "首次安装时间（ms）"),
            field("user_id", Ty::UInt, Presence::Required, "bm dump 的 user id"),
            field("modules", Ty::StrList, Presence::Required, "模块名"),
            field("abilities", Ty::RefList("device.app.ability"), Presence::Required, "ability 表"),
            field("ability_count", Ty::UInt, Presence::Required, "ability 数"),
        ],
    },
    Shape {
        id: "device.app.bundle",
        doc: "`device.app list` 的一行",
        fields: &[
            field("bundle", Ty::Str, Presence::Required, "bundle 名"),
            field("version_code", Ty::UInt, Presence::Nullable, "版本号（列表给出时）"),
            field("uid", Ty::UInt, Presence::Nullable, "uid（列表给出时）"),
        ],
    },
    Shape {
        id: "device.app.list.data",
        doc: "`device.app list` 的结果载荷：已安装 bundle 列表",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "bundle 数"),
            field("bundles", Ty::RefList("device.app.bundle"), Presence::Required, "bundle 表"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断（列表不截断）"),
        ],
    },
    Shape {
        id: "device.capture.data",
        doc: "`device.capture` 的结果载荷：PNG、尺寸与 manifest",
        fields: &[
            field("path", Ty::Str, Presence::Required, "本地 PNG 路径"),
            field("bytes", Ty::UInt, Presence::Required, "PNG 字节数"),
            field("sha256", Ty::Str, Presence::Required, "PNG 摘要"),
            field("manifest_path", Ty::Str, Presence::Required, "manifest 路径"),
            field("manifest_sha256", Ty::Str, Presence::Required, "manifest 摘要"),
            field("width", Ty::UInt, Presence::Required, "像素宽"),
            field("height", Ty::UInt, Presence::Required, "像素高"),
            field("mime", Ty::Str, Presence::Required, "MIME（image/png）"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断（本工具不截断）"),
        ],
    },
    Shape {
        id: "device.perf.hlist.category",
        doc: "hiperf list 的一个事件分组",
        fields: &[
            field("name", Ty::Str, Presence::Required, "分组名（hardware/software/...）"),
            field("count", Ty::UInt, Presence::Required, "事件数"),
            field("events", Ty::StrList, Presence::Required, "事件名"),
        ],
    },
    Shape {
        id: "device.perf.hlist.data",
        doc: "`device.perf.hlist` 的结果载荷：hiperf 事件枚举（只读、无文件）",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.perf.hlist/v1"),
            field("source", Ty::Str, Presence::Required, "hiperf"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("raw_count", Ty::UInt, Presence::Required, "原始行数"),
            field(
                "categories",
                Ty::RefList("device.perf.hlist.category"),
                Presence::Required,
                "分组",
            ),
            field("unsupported", Ty::StrList, Presence::Required, "event not support 行"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断"),
            field("raw_text", Ty::Str, Presence::Required, "hiperf list 原文"),
        ],
    },
    Shape {
        id: "device.perf.sp.core",
        doc: "SmartPerf 一个核心的样本",
        fields: &[
            field("id", Ty::UInt, Presence::Required, "核号"),
            field("freq_hz", Ty::UInt, Presence::Nullable, "频率（Hz）"),
            field("pct", Ty::Str, Presence::Nullable, "占用（两位小数字符串）"),
        ],
    },
    Shape {
        id: "device.perf.sp.sample",
        doc: "SmartPerf 一个样本块",
        fields: &[
            field("index", Ty::UInt, Presence::Required, "样本序号"),
            field("ts_ms", Ty::UInt, Presence::Nullable, "设备时间戳（无则为 null）"),
            field("cpu_total_pct", Ty::Str, Presence::Nullable, "总 CPU（两位小数字符串）"),
            field(
                "cpu_cores",
                Ty::RefList("device.perf.sp.core"),
                Presence::Required,
                "每核",
            ),
        ],
    },
    Shape {
        id: "device.perf.sp.data",
        doc: "`device.perf.sp` 的结果载荷：SP_daemon 最小采集与清理核验",
        fields: &[
            field("tool_version", Ty::Str, Presence::Required, "SP_daemon --version 原文"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("samples", Ty::RefList("device.perf.sp.sample"), Presence::Required, "样本"),
            field("count", Ty::UInt, Presence::Required, "样本数"),
            field("raw_keys", Ty::StrList, Presence::Required, "原样保留的键"),
            field("boundaries", Ty::StrList, Presence::Required, "边界/缺失说明"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断"),
            field("path", Ty::Str, Presence::Required, "序列 JSON 路径"),
            field("bytes", Ty::UInt, Presence::Required, "字节数"),
            field("sha256", Ty::Str, Presence::Required, "摘要"),
            field("manifest_path", Ty::Str, Presence::Required, "manifest 路径"),
            field("manifest_sha256", Ty::Str, Presence::Required, "manifest 摘要"),
            field("cleanup_verified", Ty::Bool, Presence::Required, "设备 data.csv 已删除并核验"),
        ],
    },
    Shape {
        id: "device.media.ls.entry",
        doc: "mediatool ls -l 的一行",
        fields: &[
            field("name", Ty::Str, Presence::Required, "名字（可含空格）"),
            field("is_dir", Ty::Bool, Presence::Required, "是否目录"),
            field("size", Ty::UInt, Presence::Required, "字节数"),
            field("mtime", Ty::Str, Presence::Required, "yyyy-mm-dd hh:mm"),
            field("mode", Ty::Str, Presence::Required, "ls -l 权限串"),
        ],
    },
    Shape {
        id: "device.media.ls.data",
        doc: "`device.media.ls` 的结果载荷：只读媒体目录列举",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.media.ls/v1"),
            field("path", Ty::Str, Presence::Required, "列举的媒体路径"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field(
                "entries",
                Ty::RefList("device.media.ls.entry"),
                Presence::Required,
                "条目",
            ),
            field("count", Ty::UInt, Presence::Required, "条目数"),
            field("raw_count", Ty::UInt, Presence::Required, "原始行数"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断"),
            field("raw_text", Ty::Str, Presence::Required, "ls -l 原文"),
        ],
    },
    Shape {
        id: "device.perf.core",
        doc: "一个核心在一个采样间隔内的占用",
        fields: &[
            field("core", Ty::Str, Presence::Required, "核名（core0、core1…）"),
            field(
                "pct",
                Ty::Str,
                Presence::Nullable,
                "占用百分比（两位小数字符串）；首个样本为 null",
            ),
        ],
    },
    Shape {
        id: "device.perf.sample",
        doc: "一个采样点的 CPU/负载/内存读数",
        fields: &[
            field(
                "t_ms",
                Ty::UInt,
                Presence::Required,
                "设备时钟（unix 毫秒）",
            ),
            field(
                "cpu_pct",
                Ty::Str,
                Presence::Nullable,
                "总 CPU 占用（两位小数字符串）；首个样本为 null",
            ),
            field(
                "load1",
                Ty::Str,
                Presence::Nullable,
                "1 分钟负载（两位小数字符串）；设备拒绝时为 null",
            ),
            field(
                "load5",
                Ty::Str,
                Presence::Nullable,
                "5 分钟负载（两位小数字符串）",
            ),
            field(
                "load15",
                Ty::Str,
                Presence::Nullable,
                "15 分钟负载（两位小数字符串）",
            ),
            field(
                "mem_total_kb",
                Ty::UInt,
                Presence::Required,
                "内存总量（KB）",
            ),
            field(
                "mem_available_kb",
                Ty::UInt,
                Presence::Required,
                "可用内存（KB）",
            ),
            field(
                "cores",
                Ty::RefList("device.perf.core"),
                Presence::Required,
                "每核占用",
            ),
        ],
    },
    Shape {
        id: "device.perf.data",
        doc: "`device.perf sample` 的结果载荷：时间序列、CSV 与 manifest",
        fields: &[
            field("path", Ty::Str, Presence::Required, "序列 JSON 路径"),
            field("bytes", Ty::UInt, Presence::Required, "序列字节数"),
            field("sha256", Ty::Str, Presence::Required, "序列摘要"),
            field(
                "manifest_path",
                Ty::Str,
                Presence::Required,
                "manifest 路径",
            ),
            field(
                "manifest_sha256",
                Ty::Str,
                Presence::Required,
                "manifest 摘要",
            ),
            field(
                "csv_path",
                Ty::Str,
                Presence::Nullable,
                "CSV 路径（未请求为 null）",
            ),
            field("csv_sha256", Ty::Str, Presence::Nullable, "CSV 摘要"),
            field("duration_s", Ty::UInt, Presence::Required, "采样窗口（秒）"),
            field(
                "interval_ms",
                Ty::UInt,
                Presence::Required,
                "采样间隔（毫秒）",
            ),
            field(
                "samples",
                Ty::RefList("device.perf.sample"),
                Presence::Required,
                "时间序列",
            ),
            field("count", Ty::UInt, Presence::Required, "样本数"),
            field("cores", Ty::StrList, Presence::Required, "核列表"),
            field(
                "permission_boundaries",
                Ty::StrList,
                Presence::Required,
                "设备拒绝的字段",
            ),
            field(
                "truncated",
                Ty::Bool,
                Presence::Required,
                "是否截断（超限拒绝而非截断）",
            ),
        ],
    },
    Shape {
        id: "device.ui.type",
        doc: "布局树里一类节点的计数",
        fields: &[
            field("type", Ty::Str, Presence::Required, "节点类型"),
            field("count", Ty::UInt, Presence::Required, "出现次数"),
        ],
    },
    Shape {
        id: "device.ui.node",
        doc: "布局树摘要里的一个节点",
        fields: &[
            field("type", Ty::Str, Presence::Required, "节点类型"),
            field("bounds", Ty::Str, Presence::Nullable, "边界"),
            field("text", Ty::Str, Presence::Nullable, "文本"),
        ],
    },
    Shape {
        id: "device.ui.data",
        doc: "`device.ui dump` 的结果载荷：原始导出与结构化摘要",
        fields: &[
            field(
                "raw_path",
                Ty::Str,
                Presence::Required,
                "原始 uitest JSON 路径",
            ),
            field("bytes", Ty::UInt, Presence::Required, "原始导出字节数"),
            field("sha256", Ty::Str, Presence::Required, "原始导出摘要"),
            field("node_count", Ty::UInt, Presence::Required, "节点总数"),
            field("depth", Ty::UInt, Presence::Required, "树深"),
            field("root_type", Ty::Str, Presence::Nullable, "根节点类型"),
            field("root_bounds", Ty::Str, Presence::Nullable, "根节点边界"),
            field(
                "types",
                Ty::RefList("device.ui.type"),
                Presence::Required,
                "类型直方图",
            ),
            field(
                "nodes",
                Ty::RefList("device.ui.node"),
                Presence::Required,
                "摘要节点（前 N 个）",
            ),
            field("truncated", Ty::Bool, Presence::Required, "摘要是否截断"),
        ],
    },
    Shape {
        id: "device.trace.category",
        doc: "hitrace 的一个类别（tag 与说明）",
        fields: &[
            field("tag", Ty::Str, Presence::Required, "类别 tag"),
            field("description", Ty::Str, Presence::Required, "说明"),
        ],
    },
    Shape {
        id: "device.trace.list.data",
        doc: "`device.trace list` 的结果载荷：类别与当前级别阈值",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "类别数"),
            field("categories", Ty::RefList("device.trace.category"), Presence::Required, "类别表"),
            field("level", Ty::Str, Presence::Nullable, "当前 trace level 阈值"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断（列举不截断）"),
        ],
    },
    Shape {
        id: "device.trace.data",
        doc: "`device.trace record` 的结果载荷：本地文件、manifest 与边界",
        fields: &[
            field("path", Ty::Str, Presence::Required, "本地 trace 文件"),
            field("bytes", Ty::UInt, Presence::Required, "文件字节数"),
            field("sha256", Ty::Str, Presence::Required, "文件摘要"),
            field(
                "manifest_path",
                Ty::Str,
                Presence::Required,
                "manifest 路径",
            ),
            field(
                "manifest_sha256",
                Ty::Str,
                Presence::Required,
                "manifest 摘要",
            ),
            field("categories", Ty::StrList, Presence::Required, "采集类别"),
            field("duration_s", Ty::UInt, Presence::Required, "时长（秒）"),
            field("buffer_kb", Ty::UInt, Presence::Required, "缓冲（KB）"),
            field(
                "command",
                Ty::StrList,
                Presence::Required,
                "实际执行的 argv",
            ),
            field(
                "created_at_utc",
                Ty::Str,
                Presence::Required,
                "创建时刻（UTC）",
            ),
            field(
                "truncated",
                Ty::Bool,
                Presence::Required,
                "是否截断（本工具拒绝超限而非截断）",
            ),
        ],
    },
    Shape {
        id: "device.diag.section",
        doc: "诊断归档里的一个成员与它的摘要",
        fields: &[
            field("name", Ty::Str, Presence::Required, "成员名"),
            field("bytes", Ty::UInt, Presence::Required, "字节数"),
            field("sha256", Ty::Str, Presence::Required, "成员内容摘要"),
            field(
                "truncated",
                Ty::Bool,
                Presence::Required,
                "是否因上限被截断",
            ),
            field("reason", Ty::Str, Presence::Nullable, "截断原因"),
        ],
    },
    Shape {
        id: "device.diag.failure",
        doc: "诊断归档里失败的一段与原因",
        fields: &[
            field("section", Ty::Str, Presence::Required, "段名"),
            field("reason", Ty::Str, Presence::Required, "失败原因"),
        ],
    },
    Shape {
        id: "device.diag.data",
        doc: "`device.diag` 的结果载荷：归档路径、摘要、成员清单与失败清单",
        fields: &[
            field("path", Ty::Str, Presence::Required, "归档路径"),
            field("bytes", Ty::UInt, Presence::Required, "归档字节数"),
            field("sha256", Ty::Str, Presence::Required, "归档摘要"),
            field("serial", Ty::Str, Presence::Nullable, "设备序列号"),
            field(
                "created_at",
                Ty::UInt,
                Presence::Required,
                "创建时刻（unix 秒）",
            ),
            field(
                "created_at_utc",
                Ty::Str,
                Presence::Required,
                "创建时刻（UTC）",
            ),
            field(
                "sections",
                Ty::RefList("device.diag.section"),
                Presence::Required,
                "成员清单",
            ),
            field(
                "failed",
                Ty::RefList("device.diag.failure"),
                Presence::Required,
                "失败段",
            ),
            field("count", Ty::UInt, Presence::Required, "成员数"),
            field("failed_count", Ty::UInt, Presence::Required, "失败段数"),
            field("limits", Ty::Obj, Presence::Required, "本次使用的上限"),
        ],
    },
    Shape {
        id: "device.info.section",
        doc: "`device info --<view>` 的一段 hidumper 输出：来源、argv、原文与缺失原因",
        fields: &[
            field("name", Ty::Str, Presence::Required, "分节名（services/cpu/memory/network/storage/ipc）"),
            field("source", Ty::Str, Presence::Required, "产生它的命令"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("bytes", Ty::UInt, Presence::Required, "原文字节数"),
            field("missing", Ty::Bool, Presence::Required, "设备拒绝或输出为空"),
            field("warning", Ty::Str, Presence::Nullable, "缺失原因（含设备原文）"),
            field("raw", Ty::Str, Presence::Required, "设备原文，不伪造"),
        ],
    },
    Shape {
        id: "device.info.field",
        doc: "`device info` 的一个真实字段与产出它的命令",
        fields: &[
            field("key", Ty::Str, Presence::Required, "字段名"),
            field("value", Ty::Str, Presence::Required, "设备给出的值"),
            field("source", Ty::Str, Presence::Required, "产出该值的命令"),
        ],
    },
    Shape {
        id: "device.info.missing",
        doc: "`device info` 拿不到的字段与设备给出的原因",
        fields: &[
            field("key", Ty::Str, Presence::Required, "字段名"),
            field(
                "reason",
                Ty::Str,
                Presence::Required,
                "缺失原因（权限/未暴露/解析失败）",
            ),
        ],
    },
    Shape {
        id: "device.info.data",
        doc: "`device.info` 的结果载荷：命名副本 + 逐字段来源 + 缺失清单",
        fields: &[
            field("model", Ty::Str, Presence::Nullable, "型号"),
            field("brand", Ty::Str, Presence::Nullable, "品牌"),
            field("name", Ty::Str, Presence::Nullable, "产品名"),
            field("os_version", Ty::Str, Presence::Nullable, "系统版本"),
            field("api_version", Ty::Str, Presence::Nullable, "API 版本"),
            field("abi", Ty::Str, Presence::Nullable, "ABI 列表"),
            field("build_type", Ty::Str, Presence::Nullable, "构建类型"),
            field("kernel", Ty::Str, Presence::Nullable, "内核版本"),
            field("arch", Ty::Str, Presence::Nullable, "架构"),
            field("serial", Ty::Str, Presence::Nullable, "设备序列号"),
            field("cores", Ty::UInt, Presence::Nullable, "CPU 核数"),
            field("uptime", Ty::Str, Presence::Nullable, "uptime 原文"),
            field(
                "uptime_s",
                Ty::UInt,
                Presence::Nullable,
                "开机秒数（解析值）",
            ),
            field("memory_total_kb", Ty::UInt, Presence::Nullable, "MemTotal"),
            field(
                "memory_available_kb",
                Ty::UInt,
                Presence::Nullable,
                "MemAvailable",
            ),
            field(
                "storage_total_kb",
                Ty::UInt,
                Presence::Nullable,
                "/data 总容量",
            ),
            field(
                "storage_used_kb",
                Ty::UInt,
                Presence::Nullable,
                "/data 已用",
            ),
            field(
                "storage_available_kb",
                Ty::UInt,
                Presence::Nullable,
                "/data 可用",
            ),
            field(
                "fields",
                Ty::RefList("device.info.field"),
                Presence::Required,
                "逐字段来源",
            ),
            field(
                "missing",
                Ty::RefList("device.info.missing"),
                Presence::Required,
                "缺失清单",
            ),
            field("count", Ty::UInt, Presence::Required, "字段数"),
            field("missing_count", Ty::UInt, Presence::Required, "缺失字段数"),
            field(
                "sections",
                Ty::RefList("device.info.section"),
                Presence::Required,
                "请求的 hidumper 分节（默认空数组）",
            ),
        ],
    },
    Shape {
        id: "device.process.entry",
        doc: "进程表的一行",
        fields: &[
            field("pid", Ty::UInt, Presence::Required, "进程号"),
            field("ppid", Ty::UInt, Presence::Required, "父进程号"),
            field("user", Ty::Str, Presence::Required, "用户"),
            field("stat", Ty::Str, Presence::Required, "状态"),
            field("rss_kb", Ty::UInt, Presence::Required, "常驻内存（kB）"),
            field("vsz_kb", Ty::UInt, Presence::Required, "虚拟内存（kB）"),
            field("args", Ty::Str, Presence::Required, "命令行"),
        ],
    },
    Shape {
        id: "device.process.data",
        doc: "`device.process` 的结果载荷",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "进程数"),
            field(
                "processes",
                Ty::RefList("device.process.entry"),
                Presence::Required,
                "进程表",
            ),
        ],
    },
    Shape {
        id: "device.log.line",
        doc: "一行日志：始终带原始文本，表头可解析时附结构化事件",
        fields: &[
            field("raw", Ty::Str, Presence::Required, "设备打印的原始行"),
            field(
                "event",
                Ty::Ref("device.log.event"),
                Presence::Nullable,
                "表头可解析时的事件；不可解析为 null",
            ),
        ],
    },
    Shape {
        id: "device.log.event",
        doc: "hilog 表头的结构化读法",
        fields: &[
            field(
                "ts",
                Ty::Str,
                Presence::Required,
                "打印的时间戳（不含年份）",
            ),
            field("pid", Ty::UInt, Presence::Nullable, "进程号"),
            field("tid", Ty::UInt, Presence::Nullable, "线程号"),
            field("level", Ty::Str, Presence::Required, "D|I|W|E|F"),
            field("domain", Ty::Str, Presence::Required, "hilog domain"),
            field("process", Ty::Str, Presence::Required, "进程名（表头段）"),
            field("tag", Ty::Str, Presence::Required, "hilog tag"),
            field("message", Ty::Str, Presence::Required, "正文"),
        ],
    },
    Shape {
        id: "device.log.data",
        doc: "`device.log` 的结果载荷：设备侧过滤后的行，原始流字节数单独记录",
        fields: &[
            field(
                "lines",
                Ty::RefList("device.log.line"),
                Presence::Required,
                "保留下来的行",
            ),
            field("count", Ty::UInt, Presence::Required, "保留的行数"),
            field(
                "unparsed",
                Ty::UInt,
                Presence::Required,
                "表头不可解析的行数",
            ),
            field(
                "raw_bytes",
                Ty::UInt,
                Presence::Required,
                "设备原始输出的字节数（--out 写出的就是它）",
            ),
            field("filter", Ty::Obj, Presence::Required, "本次过滤条件的回显"),
        ],
    },
    Shape {
        id: "device.fault.record",
        doc: "一条故障记录；设备 API 不提供的字段为 null",
        fields: &[
            field(
                "record_id",
                Ty::Str,
                Presence::Nullable,
                "modern 表的记录 id（legacy 为 null）",
            ),
            field(
                "name",
                Ty::Str,
                Presence::Nullable,
                "legacy 文件名（modern 为 null）",
            ),
            field("time", Ty::Str, Presence::Nullable, "记录时间"),
            field(
                "foreground",
                Ty::Bool,
                Presence::Nullable,
                "是否前台崩溃（modern 才有）",
            ),
            field(
                "reason",
                Ty::Str,
                Presence::Nullable,
                "modern 表的 reason（legacy 为 null）",
            ),
            field("process", Ty::Str, Presence::Nullable, "进程/模块名"),
            field(
                "fault_type",
                Ty::Str,
                Presence::Nullable,
                "legacy 文件名里的类型（cppcrash/jscrash…）",
            ),
            field(
                "path",
                Ty::Str,
                Presence::Nullable,
                "legacy 记录在设备上的完整路径",
            ),
        ],
    },
    Shape {
        id: "device.fault.data",
        doc: "`device.fault` 的结果载荷：list/show/export 共用，按 action 取用",
        fields: &[
            field("action", Ty::Str, Presence::Required, "list|show|export"),
            field(
                "backend",
                Ty::Str,
                Presence::Required,
                "hidumper-e|faultlogger-sa",
            ),
            field(
                "records",
                Ty::RefList("device.fault.record"),
                Presence::Optional,
                "list 的记录",
            ),
            field(
                "record",
                Ty::Ref("device.fault.record"),
                Presence::Optional,
                "show/export 的目标记录",
            ),
            field("body", Ty::Str, Presence::Optional, "show 的正文"),
            field("bytes", Ty::UInt, Presence::Optional, "export 的字节数"),
            field("sha256", Ty::Str, Presence::Optional, "export 的字节摘要"),
            field(
                "bytes_from",
                Ty::Str,
                Presence::Optional,
                "file-pull（原始字节）或 hidumper-print（dump 文本）",
            ),
            field("local", Ty::Str, Presence::Optional, "export 的本机路径"),
            field("count", Ty::UInt, Presence::Optional, "list 的条数"),
            field(
                "truncated",
                Ty::Bool,
                Presence::Optional,
                "list 是否被 -n 截断",
            ),
        ],
    },
    Shape {
        id: "device.file.entry",
        doc: "目录传输清单里的一条：单个文件的独立结果",
        fields: &[
            field("path", Ty::Str, Presence::Required, "相对传输根的路径"),
            field(
                "status",
                Ty::Str,
                Presence::Required,
                "transferred|skipped|failed",
            ),
            field("bytes", Ty::UInt, Presence::Required, "该文件的字节数"),
            field(
                "sha256",
                Ty::Str,
                Presence::Nullable,
                "该文件的 SHA-256；跳过或失败为 null",
            ),
            field("reason", Ty::Str, Presence::Nullable, "跳过/失败的原因"),
        ],
    },
    Shape {
        id: "device.file.push.data",
        doc: "`device.file.push` 的结果载荷（单文件，或目录的逐文件清单）",
        fields: &[
            field(
                "kind",
                Ty::Str,
                Presence::Optional,
                "file|directory；目录传输带逐文件清单",
            ),
            field(
                "files",
                Ty::RefList("device.file.entry"),
                Presence::Optional,
                "目录清单",
            ),
            field("dirs", Ty::UInt, Presence::Optional, "创建的目录数"),
            field("transferred", Ty::UInt, Presence::Optional, "成功文件数"),
            field(
                "skipped",
                Ty::UInt,
                Presence::Optional,
                "较新同步跳过的文件数",
            ),
            field("failed", Ty::UInt, Presence::Optional, "失败文件数"),
            field("local", Ty::Str, Presence::Required, "本机源路径"),
            field("remote", Ty::Str, Presence::Required, "设备侧目标路径"),
            field("bytes", Ty::UInt, Presence::Required, "发送字节数"),
            field(
                "sha256",
                Ty::Str,
                Presence::Required,
                "流式计算的本机内容摘要（小写十六进制）",
            ),
            field(
                "device_message",
                Ty::Str,
                Presence::Nullable,
                "设备在成功传输时附带的消息；没有为 null",
            ),
            field(
                "bundle",
                Ty::Str,
                Presence::Nullable,
                "沙箱包名（-b）；未指定为 null",
            ),
        ],
    },
    Shape {
        id: "device.file.pull.data",
        doc: "`device.file.pull` 的结果载荷（单文件，或目录的逐文件清单）",
        fields: &[
            field(
                "kind",
                Ty::Str,
                Presence::Optional,
                "file|directory；目录传输带逐文件清单",
            ),
            field(
                "files",
                Ty::RefList("device.file.entry"),
                Presence::Optional,
                "目录清单",
            ),
            field("dirs", Ty::UInt, Presence::Optional, "创建的目录数"),
            field("transferred", Ty::UInt, Presence::Optional, "成功文件数"),
            field(
                "skipped",
                Ty::UInt,
                Presence::Optional,
                "较新同步跳过的文件数",
            ),
            field("failed", Ty::UInt, Presence::Optional, "失败文件数"),
            field("remote", Ty::Str, Presence::Required, "设备侧源路径"),
            field("local", Ty::Str, Presence::Required, "本机落盘路径"),
            field("bytes", Ty::UInt, Presence::Required, "接收字节数"),
            field(
                "sha256",
                Ty::Str,
                Presence::Required,
                "流式计算的接收内容摘要（小写十六进制）",
            ),
            field(
                "device_message",
                Ty::Str,
                Presence::Nullable,
                "设备在成功传输时附带的消息；没有为 null",
            ),
        ],
    },
    Shape {
        id: "skill.check.data",
        doc: "`skill.check` 的结果载荷：注册表自检",
        fields: &[
            field("ok", Ty::Bool, Presence::Required, "自检是否通过"),
            field(
                "registry_hash",
                Ty::Str,
                Presence::Required,
                "命令注册表指纹",
            ),
            field("commands", Ty::UInt, Presence::Required, "登记的命令数"),
            field(
                "capabilities",
                Ty::UInt,
                Presence::Required,
                "登记的能力行数",
            ),
            field(
                "errors",
                Ty::StrList,
                Presence::Required,
                "发现的问题；为空即通过",
            ),
        ],
    },
    Shape {
        id: "test.data",
        doc: "`test` 的结果载荷：声明套件与每一步的只读断言",
        fields: &[
            field("task_id", Ty::Str, Presence::Required, "本次运行的目录名"),
            field("device", Ty::Str, Presence::Nullable, "目标设备"),
            field(
                "suites",
                Ty::RefList("test.suite"),
                Presence::Required,
                "每个套件的汇总",
            ),
            field(
                "steps",
                Ty::RefList("test.step"),
                Presence::Required,
                "按执行顺序的步骤结果",
            ),
            field(
                "license",
                Ty::Ref("test.license"),
                Presence::Nullable,
                "本次运行的单任务输入许可",
            ),
            field(
                "monkey",
                Ty::RefList("test.monkey"),
                Presence::Required,
                "monkey 套件的运行结果",
            ),
            field(
                "counts",
                Ty::Ref("test.counts"),
                Presence::Required,
                "步骤计数",
            ),
            field("stop", Ty::Ref("test.stop"), Presence::Required, "停止原因"),
        ],
    },
    Shape {
        id: "test.suite",
        doc: "一个套件的执行汇总",
        fields: &[
            field("name", Ty::Str, Presence::Required, "套件名"),
            field("kind", Ty::Str, Presence::Required, "套件类型"),
            field("bundle", Ty::Str, Presence::Required, "目标 bundle"),
            field("seed", Ty::UInt, Presence::Nullable, "monkey 随机种子"),
            field("steps", Ty::UInt, Presence::Required, "声明的步骤数"),
            field("passed", Ty::UInt, Presence::Required, "通过数"),
            field("failed", Ty::UInt, Presence::Required, "失败数"),
        ],
    },
    Shape {
        id: "test.step",
        doc: "一步只读断言的执行结果与证据",
        fields: &[
            field("index", Ty::UInt, Presence::Required, "步骤序号"),
            field("suite", Ty::Str, Presence::Required, "所属套件"),
            field("action", Ty::Str, Presence::Required, "步骤动作"),
            field("ok", Ty::Bool, Presence::Required, "断言是否成立"),
            field("duration_ms", Ty::UInt, Presence::Required, "耗时（毫秒）"),
            field(
                "selector",
                Ty::Ref("test.selector"),
                Presence::Required,
                "使用的选择器",
            ),
            field(
                "match",
                Ty::Ref("test.match"),
                Presence::Nullable,
                "命中的节点",
            ),
            field(
                "input",
                Ty::Ref("test.input"),
                Presence::Nullable,
                "注入结果",
            ),
            field(
                "license_seq",
                Ty::UInt,
                Presence::Nullable,
                "该步扣减许可后的操作序号",
            ),
            field(
                "artifacts",
                Ty::RefList("test.artifact"),
                Presence::Required,
                "该步产出的文件",
            ),
            field(
                "error",
                Ty::Ref("test.error"),
                Presence::Nullable,
                "失败原因",
            ),
        ],
    },
    Shape {
        id: "test.selector",
        doc: "选择器：每个设置了的字段都必须匹配",
        fields: &[
            field("resource_id", Ty::Str, Presence::Nullable, "组件 id"),
            field("text", Ty::Str, Presence::Nullable, "文本（精确）"),
            field("text_contains", Ty::Str, Presence::Nullable, "文本（子串）"),
            field("node_type", Ty::Str, Presence::Nullable, "组件类型"),
            field("index", Ty::UInt, Presence::Nullable, "多命中时的下标"),
        ],
    },
    Shape {
        id: "test.match",
        doc: "命中的节点与命中数",
        fields: &[
            field("node_path", Ty::Str, Presence::Required, "树内路径"),
            field("node_type", Ty::Str, Presence::Nullable, "组件类型"),
            field("bounds", Ty::Str, Presence::Nullable, "边界字符串"),
            field("text", Ty::Str, Presence::Nullable, "文本"),
            field("resource_id", Ty::Str, Presence::Nullable, "组件 id"),
            field(
                "matches",
                Ty::UInt,
                Presence::Required,
                "选择器命中的节点数",
            ),
        ],
    },
    Shape {
        id: "test.artifact",
        doc: "本次运行产出的一个文件",
        fields: &[
            field("kind", Ty::Str, Presence::Required, "文件种类"),
            field("path", Ty::Str, Presence::Required, "相对运行目录的路径"),
            field("bytes", Ty::UInt, Presence::Required, "字节数"),
            field("sha256", Ty::Str, Presence::Required, "摘要"),
        ],
    },
    Shape {
        id: "test.counts",
        doc: "步骤计数",
        fields: &[
            field("steps", Ty::UInt, Presence::Required, "执行步数"),
            field("passed", Ty::UInt, Presence::Required, "通过"),
            field("failed", Ty::UInt, Presence::Required, "失败"),
        ],
    },
    Shape {
        id: "test.stop",
        doc: "停止原因与出错步骤",
        fields: &[
            field("reason", Ty::Str, Presence::Required, "停止原因"),
            field("at_step", Ty::UInt, Presence::Nullable, "停止时所在的步骤"),
        ],
    },
    Shape {
        id: "test.license",
        doc: "本次运行的单任务输入许可（不含任何秘密）",
        fields: &[
            field("granted", Ty::Bool, Presence::Required, "是否已授予"),
            field("task_id", Ty::Str, Presence::Required, "任务令牌"),
            field("ops_used", Ty::UInt, Presence::Required, "已用操作数"),
            field("max_ops", Ty::UInt, Presence::Required, "操作上限"),
            field(
                "sensitive_ops",
                Ty::UInt,
                Presence::Required,
                "其中文本注入次数",
            ),
        ],
    },
    Shape {
        id: "test.input",
        doc: "一次注入的结果；文本只记录长度，不记录内容",
        fields: &[
            field("ops", Ty::UInt, Presence::Required, "扣减后的操作序号"),
            field(
                "point",
                Ty::UIntList,
                Presence::Required,
                "实际注入的坐标（无可解析坐标时为空）",
            ),
            field("remote_exit", Ty::Int, Presence::Nullable, "远端退出码"),
            field(
                "text_chars",
                Ty::UInt,
                Presence::Nullable,
                "注入文本的字符数（不含内容）",
            ),
            field("sensitive", Ty::Bool, Presence::Required, "是否为文本注入"),
            field("window_id", Ty::UInt, Presence::Nullable, "目标窗口 ID"),
        ],
    },
    Shape {
        id: "test.monkey",
        doc: "一个 monkey 套件的运行结果",
        fields: &[
            field("suite", Ty::Str, Presence::Required, "套件名"),
            field("bundle", Ty::Str, Presence::Required, "强制允许的 bundle"),
            field("seed", Ty::UInt, Presence::Required, "随机种子（可重放）"),
            field("count", Ty::UInt, Presence::Nullable, "迭代次数"),
            field("duration_s", Ty::UInt, Presence::Nullable, "时长（秒）"),
            field("interval_ms", Ty::UInt, Presence::Required, "事件间隔"),
            field(
                "crashed",
                Ty::Bool,
                Presence::Required,
                "运行期间是否出现崩溃记录",
            ),
            field(
                "faults_before",
                Ty::UInt,
                Presence::Required,
                "运行前崩溃记录数",
            ),
            field(
                "faults_after",
                Ty::UInt,
                Presence::Required,
                "运行后崩溃记录数",
            ),
            field("report_dir", Ty::Str, Presence::Nullable, "设备侧报告目录"),
            field(
                "report_files",
                Ty::UInt,
                Presence::Required,
                "拉回的报告文件数",
            ),
            field(
                "fault_record",
                Ty::Str,
                Presence::Nullable,
                "使本次运行停止的 fault record id",
            ),
            field(
                "fault_reason",
                Ty::Str,
                Presence::Nullable,
                "该 record 的 reason（如 CppCrash）",
            ),
            field(
                "elapsed_ms",
                Ty::UInt,
                Presence::Required,
                "工具运行/被停止前的耗时（ms）",
            ),
            field("auto_stop", Ty::Str, Presence::Required, "停止方式"),
        ],
    },
    Shape {
        id: "test.error",
        doc: "一步失败的错误码与原文",
        fields: &[
            field("code", Ty::Str, Presence::Required, "错误码"),
            field("message", Ty::Str, Presence::Required, "失败原因"),
        ],
    },
];

/// The event shapes registered so far: the pipeline events `result::event` emits. Nested
/// objects (`result::Diagnostic` etc.) stay `Obj` until the batch that owns them registers
/// their own shape.
pub static EVENTS: &[EventSpec] = &[
    EventSpec {
        id: "run",
        doc: "流的开头：本次运行的命令与进程",
        fields: &[
            field("command", Ty::Str, Presence::Required, "命令路径"),
            field("pid", Ty::UInt, Presence::Required, "进程 id"),
            field(
                "started_at_unix_ms",
                Ty::UInt,
                Presence::Required,
                "开始时刻（Unix 毫秒）",
            ),
        ],
    },
    EventSpec {
        id: "stage",
        doc: "一个阶段的生命周期",
        fields: &[
            field("id", Ty::Str, Presence::Required, "阶段 id"),
            field("state", Ty::Str, Presence::Required, "start|ok|failed"),
            field(
                "ms",
                Ty::UInt,
                Presence::Optional,
                "已用时毫秒；start 行没有",
            ),
        ],
    },
    EventSpec {
        id: "diagnostic",
        doc: "一条结构化发现",
        fields: &[field(
            "diagnostic",
            Ty::Obj,
            Presence::Required,
            "result::Diagnostic 对象（code/severity/stage/message/…）",
        )],
    },
    EventSpec {
        id: "progress",
        doc: "一次进度汇报",
        fields: &[
            field("id", Ty::Str, Presence::Required, "进度项 id"),
            field("done", Ty::UInt, Presence::Required, "已完成量"),
            field("total", Ty::UInt, Presence::Required, "总量"),
            field("unit", Ty::Str, Presence::Required, "计量单位"),
        ],
    },
    EventSpec {
        id: "artifact",
        doc: "一个已写出的产物",
        fields: &[field(
            "artifact",
            Ty::Obj,
            Presence::Required,
            "result::Artifact 对象（path/bytes）",
        )],
    },
    EventSpec {
        id: "summary",
        doc: "流的收尾行：终态投影",
        fields: &[field(
            "summary",
            Ty::Obj,
            Presence::Required,
            "result::Summary 对象（ok/exit_code/duration_ms/diagnostics/artifacts/error）",
        )],
    },
];

/// Look a shape up by id.
pub fn shape(id: &str) -> Option<&'static Shape> {
    SHAPES.iter().find(|shape| shape.id == id)
}

/// Look an event shape up by id.
pub fn event(id: &str) -> Option<&'static EventSpec> {
    EVENTS.iter().find(|event| event.id == id)
}

/// The whole shape table, in registration order.
pub fn shapes() -> &'static [Shape] {
    SHAPES
}

/// The whole event table, in registration order.
pub fn events() -> &'static [EventSpec] {
    EVENTS
}

/// Content fingerprint of both tables (16 hex). Any field, presence or doc change turns it,
/// so a cached schema consumer can tell the contract moved without reading a changelog.
pub fn hash() -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    SHAPES.hash(&mut h);
    EVENTS.hash(&mut h);
    format!("{:016x}", h.finish())
}
