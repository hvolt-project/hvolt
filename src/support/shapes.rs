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
        doc: "`check` 的只读检查结果：工具、版本、文件、诊断与退出码（--fmt/--tidy/--syscap）",
        fields: &[
            field("tool", Ty::Str, Presence::Required, "主工具或数据文件路径（clang-format/clang-tidy/nativeapi_syscap_config.json）"),
            field("tool_version", Ty::Str, Presence::Required, "主工具或 SDK 版本"),
            field("files", Ty::UInt, Presence::Required, "检查文件数"),
            field("sources", Ty::StrList, Presence::Required, "检查的源文件"),
            field(
                "diagnostics",
                Ty::RefList("check.fmt.diagnostic"),
                Presence::Required,
                "格式诊断",
            ),
            field("exit_code", Ty::Int, Presence::Required, "主工具退出码"),
            field(
                "tidy",
                Ty::Ref("check.tidy.data"),
                Presence::Optional,
                "`--tidy` 的 clang-tidy 结构化诊断（未请求时缺省）",
            ),
            field(
                "syscap",
                Ty::Ref("check.syscap.data"),
                Presence::Optional,
                "`--syscap` 的 native API↔syscap 查询与 TEEKit 清单（未请求时缺省）",
            ),
        ],
    },
    Shape {
        id: "check.tidy.diagnostic",
        doc: "clang-tidy 的一条结构化诊断：文件、行列、规则名与严重级",
        fields: &[
            field("file", Ty::Str, Presence::Required, "源文件"),
            field("line", Ty::UInt, Presence::Required, "行号"),
            field("column", Ty::UInt, Presence::Required, "列号"),
            field(
                "rule",
                Ty::Str,
                Presence::Required,
                "clang-tidy 规则名（如 clang-analyzer-core.NullDereference）",
            ),
            field(
                "severity",
                Ty::Str,
                Presence::Required,
                "严重级（error/warning/note/remark）",
            ),
            field("message", Ty::Str, Presence::Required, "诊断消息"),
        ],
    },
    Shape {
        id: "check.tidy.data",
        doc: "`check --tidy` 的只读静态分析结果：工具、文件、结构化诊断与退出码",
        fields: &[
            field("tool", Ty::Str, Presence::Required, "clang-tidy 路径"),
            field("tool_version", Ty::Str, Presence::Required, "clang-tidy 版本"),
            field("files", Ty::UInt, Presence::Required, "分析文件数"),
            field("sources", Ty::StrList, Presence::Required, "分析的源文件"),
            field(
                "diagnostics",
                Ty::RefList("check.tidy.diagnostic"),
                Presence::Required,
                "结构化静态分析诊断",
            ),
            field("exit_code", Ty::Int, Presence::Required, "clang-tidy 退出码"),
        ],
    },
    Shape {
        id: "check.syscap.stats",
        doc: "native 头文件与 syscap 映射的覆盖面读数",
        fields: &[
            field("syscaps", Ty::UInt, Presence::Required, "config 中的 SystemCapability 数"),
            field(
                "mapped_headers",
                Ty::UInt,
                Presence::Required,
                "去重后的映射头文件数",
            ),
            field(
                "resolved",
                Ty::UInt,
                Presence::Required,
                "在 sysroot 找到的映射头文件数",
            ),
            field(
                "missing",
                Ty::UInt,
                Presence::Required,
                "映射存在但 sysroot 缺文件的条目数",
            ),
            field(
                "sysroot_headers",
                Ty::UInt,
                Presence::Required,
                "sysroot include 下的头文件总数",
            ),
            field(
                "unmapped",
                Ty::UInt,
                Presence::Required,
                "未被 config 映射的头文件数",
            ),
        ],
    },
    Shape {
        id: "check.teekit.dir",
        doc: "TEEKit 构建树的一个子目录及其文件数",
        fields: &[
            field("name", Ty::Str, Presence::Required, "子目录名"),
            field("files", Ty::UInt, Presence::Required, "递归文件数"),
        ],
    },
    Shape {
        id: "check.teekit.data",
        doc: "SDK TEEKit 构建树清单（cmake/cmake_ide/ld/mk/script/tools/TA_demo/config/thirdparty）",
        fields: &[
            field("root", Ty::Str, Presence::Required, "TEEKit 根目录"),
            field(
                "dirs",
                Ty::RefList("check.teekit.dir"),
                Presence::Required,
                "存在的子目录",
            ),
            field("missing", Ty::StrList, Presence::Required, "缺失的已知子目录"),
            field(
                "key_files",
                Ty::StrList,
                Presence::Required,
                "存在的关键工具链/链接/签名文件",
            ),
        ],
    },
    Shape {
        id: "check.syscap.data",
        doc: "`check --syscap` 的 native API↔syscap 双向查询与 TEEKit 清单",
        fields: &[
            field(
                "config",
                Ty::Str,
                Presence::Required,
                "nativeapi_syscap_config.json 路径",
            ),
            field(
                "sdk_version",
                Ty::Str,
                Presence::Required,
                "native 组件版本（oh-uni-package.json）",
            ),
            field(
                "query",
                Ty::Str,
                Presence::Required,
                "查询参数（头文件、SystemCapability 或 dir: 目录）",
            ),
            field("syscaps", Ty::StrList, Presence::Required, "命中的 SystemCapability"),
            field("headers", Ty::StrList, Presence::Required, "命中的头文件"),
            field(
                "stats",
                Ty::Ref("check.syscap.stats"),
                Presence::Required,
                "覆盖面读数",
            ),
            field(
                "missing",
                Ty::StrList,
                Presence::Required,
                "映射存在但 sysroot 缺文件的条目",
            ),
            field(
                "teekit",
                Ty::Ref("check.teekit.data"),
                Presence::Optional,
                "TEEKit 构建树清单（SDK 不提供时缺省）",
            ),
        ],
    },
    Shape {
        id: "check.filecheck.failure",
        doc: "一条未通过的 FileCheck 指令：指令名、模式、check 文件行与输入扫描位置",
        fields: &[
            field(
                "kind",
                Ty::Str,
                Presence::Required,
                "指令名（CHECK/CHECK-NEXT/CHECK-SAME/CHECK-DAG/CHECK-NOT/CHECK-LABEL/CHECK-EMPTY）",
            ),
            field("pattern", Ty::Str, Presence::Required, "未匹配的模式原文"),
            field("check_line", Ty::UInt, Presence::Required, "失败指令在 check 文件中的行号"),
            field(
                "input_line",
                Ty::UInt,
                Presence::Nullable,
                "引擎停止扫描的输入行号（无位置时为 null）",
            ),
            field("message", Ty::Str, Presence::Required, "参考实现措辞的失败原因"),
        ],
    },
    Shape {
        id: "check.filecheck.data",
        doc: "`check --filecheck` 的只读判决：check 文件、输入身份、指令计数与首个失败",
        fields: &[
            field("check_file", Ty::Str, Presence::Required, "check 文件路径"),
            field("input_file", Ty::Str, Presence::Required, "被检输入文本路径"),
            field("input_bytes", Ty::UInt, Presence::Required, "输入字节数"),
            field("input_sha256", Ty::Str, Presence::Required, "输入摘要"),
            field("input_lines", Ty::UInt, Presence::Required, "输入行数"),
            field(
                "directives",
                Ty::UInt,
                Presence::Required,
                "从 check 文件解析出的指令数",
            ),
            field(
                "matched",
                Ty::UInt,
                Presence::Nullable,
                "已匹配的正向指令数（失败时为 null）",
            ),
            field("passed", Ty::Bool, Presence::Required, "全部指令是否成立"),
            field(
                "failure",
                Ty::Ref("check.filecheck.failure"),
                Presence::Nullable,
                "首个未通过的指令（通过时为 null）",
            ),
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
            // The CLI adapter adds this key; the kit's own payload (which the shape also
            // describes) does not know which flag selected it.
            field(
                "mode",
                Ty::Str,
                Presence::Optional,
                "选中的模式（auto/lint/disasm/dwarf/symbolize/rawheap/idl/taihe/syscap/elf-sign）",
            ),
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
                "mode",
                Ty::Str,
                Presence::Optional,
                "选中的模式（elf-sign）",
            ),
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
        id: "sign.verify.profile",
        doc: "`sign --verify` 报出的 provisioning profile 事实：bundle、app-id、类型与设备限制",
        fields: &[
            field(
                "bundle_name",
                Ty::Str,
                Presence::Required,
                "profile 的 bundle-info.bundle-name",
            ),
            field(
                "app_id",
                Ty::Str,
                Presence::Nullable,
                "profile 的 bundle-info.app-id（未声明时为空）",
            ),
            field(
                "type",
                Ty::Str,
                Presence::Nullable,
                "profile type（debug/release/…）",
            ),
            field(
                "device_udids",
                Ty::StrList,
                Presence::Required,
                "profile 的 debug-info.device-ids",
            ),
            field(
                "device_udid_consistent",
                Ty::Bool,
                Presence::Required,
                "设备限制与 profile type 是否自洽：debug/development 需非空 udid 列表，其余类型需为空",
            ),
        ],
    },
    Shape {
        id: "sign.verify.cert_chain",
        doc: "`sign --verify` 报出的签名证书链事实",
        fields: &[
            field(
                "present",
                Ty::Bool,
                Presence::Required,
                "签名是否携带证书链",
            ),
            field(
                "expired",
                Ty::Bool,
                Presence::Required,
                "链中是否有证书已过 notAfter",
            ),
        ],
    },
    Shape {
        id: "sign.verify.diagnostic",
        doc: "`sign --verify` 的载荷级发现：id/severity/message（不决定退出码，退出码由 SIGN.* 契约错误决定）",
        fields: &[
            field(
                "id",
                Ty::Str,
                Presence::Required,
                "发现 id（sign.cert.expired / sign.profile.device / sign.profile.absent）",
            ),
            field("severity", Ty::Str, Presence::Required, "info|warning"),
            field("message", Ty::Str, Presence::Required, "一句话说明"),
        ],
    },
    Shape {
        id: "sign.verify.data",
        doc: "`sign --verify` 的只读结果：输入身份、验签结论、算法、证书链、profile 与载荷级发现",
        fields: &[
            field(
                "schema",
                Ty::Str,
                Presence::Required,
                "载荷版本（hvolt.sign.verify/v1）",
            ),
            field(
                "input",
                Ty::Ref("analyze.input"),
                Presence::Required,
                "被验签文件的身份（路径、字节数、摘要与识别出的格式）",
            ),
            field(
                "valid",
                Ty::Bool,
                Presence::Required,
                "验签是否通过（不通过走 SIGN.VERIFY 契约错误，不出载荷）",
            ),
            field(
                "format",
                Ty::Str,
                Presence::Required,
                "输入形态 hap|app|hsp|elf（与 input.format 相同，便于不展开 input 的消费者）",
            ),
            field(
                "input_form",
                Ty::Str,
                Presence::Required,
                "hapsigner 验签的输入形态（Zip|Elf）",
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
                "证书链条数",
            ),
            field(
                "profile",
                Ty::Ref("sign.verify.profile"),
                Presence::Nullable,
                "签名覆盖的 provisioning profile（ELF 可无 profile）",
            ),
            field(
                "cert_chain",
                Ty::Ref("sign.verify.cert_chain"),
                Presence::Required,
                "证书链的在场与有效期事实",
            ),
            field(
                "diagnostics",
                Ty::RefList("sign.verify.diagnostic"),
                Presence::Required,
                "载荷级发现（不决定退出码）",
            ),
        ],
    },
    Shape {
        id: "sign.verify-profile.input",
        doc: "`sign --verify-profile` 的输入身份：被验签 profile 文件的路径、字节数与摘要",
        fields: &[
            field("path", Ty::Str, Presence::Required, "输入路径（去掉前缀 ./）"),
            field("bytes", Ty::UInt, Presence::Required, "文件字节数"),
            field("sha256", Ty::Str, Presence::Required, "文件摘要（64 hex）"),
        ],
    },
    Shape {
        id: "sign.verify-profile.profile",
        doc: "`sign --verify-profile` 报出的 profile 内容事实",
        fields: &[
            field(
                "type",
                Ty::Str,
                Presence::Required,
                "profile type（debug/development/release）",
            ),
            field(
                "bundle_name",
                Ty::Str,
                Presence::Required,
                "profile 的 bundle-info.bundle-name",
            ),
            field(
                "app_id",
                Ty::Str,
                Presence::Nullable,
                "bundle-info.app-id，缺省时回落到 app-identifier（未声明时为空）",
            ),
            field(
                "developer_id",
                Ty::Str,
                Presence::Nullable,
                "bundle-info.developer-id",
            ),
            field("apl", Ty::Str, Presence::Nullable, "bundle-info.apl"),
            field(
                "app_feature",
                Ty::Str,
                Presence::Nullable,
                "bundle-info.app-feature",
            ),
            field(
                "issuer",
                Ty::Str,
                Presence::Nullable,
                "profile 的 issuer（app_gallery/pki_internal 等）",
            ),
            field("uuid", Ty::Str, Presence::Nullable, "profile uuid"),
        ],
    },
    Shape {
        id: "sign.verify-profile.validity",
        doc: "profile 自身的有效期窗口（Unix 秒）与以当前时间判定的两个布尔",
        fields: &[
            field(
                "not_before",
                Ty::Int,
                Presence::Required,
                "validity.not-before（Unix 秒）",
            ),
            field(
                "not_after",
                Ty::Int,
                Presence::Required,
                "validity.not-after（Unix 秒）",
            ),
            field(
                "expired",
                Ty::Bool,
                Presence::Required,
                "当前时间是否已过 not-after",
            ),
            field(
                "not_yet_valid",
                Ty::Bool,
                Presence::Required,
                "当前时间是否早于 not-before",
            ),
        ],
    },
    Shape {
        id: "sign.verify-profile.device",
        doc: "profile 声明的设备限制：UDID 列表与 device-id-type",
        fields: &[
            field(
                "restriction",
                Ty::Str,
                Presence::Required,
                "restricted（带 UDID 列表）或 unrestricted（任何信任该链的设备可安装）",
            ),
            field(
                "id_type",
                Ty::Str,
                Presence::Nullable,
                "debug-info.device-id-type（未声明时为空）",
            ),
            field(
                "ids",
                Ty::StrList,
                Presence::Required,
                "debug-info.device-ids，保持 profile 原序",
            ),
        ],
    },
    Shape {
        id: "sign.verify-profile.certificate",
        doc: "一本证书的报告事实（签名链成员与 profile 授权的应用证书共用这一投影）",
        fields: &[
            field("subject", Ty::Str, Presence::Required, "subject（RFC 4514）"),
            field("issuer", Ty::Str, Presence::Required, "issuer（RFC 4514）"),
            field(
                "common_name",
                Ty::Str,
                Presence::Nullable,
                "subject 的 commonName（无则为空）",
            ),
            field(
                "not_before",
                Ty::Int,
                Presence::Required,
                "notBefore（Unix 秒）",
            ),
            field("not_after", Ty::Int, Presence::Required, "notAfter（Unix 秒）"),
            field(
                "expired",
                Ty::Bool,
                Presence::Required,
                "当前时间是否已过 notAfter",
            ),
            field(
                "not_yet_valid",
                Ty::Bool,
                Presence::Required,
                "当前时间是否早于 notBefore",
            ),
            field(
                "sha256",
                Ty::Str,
                Presence::Required,
                "证书 DER 的 SHA-256（64 hex）",
            ),
        ],
    },
    Shape {
        id: "sign.verify-profile.application_certificate",
        doc: "profile 授权的应用证书：字段里的证书本数与按链关系定位的 leaf",
        fields: &[
            field(
                "chain_count",
                Ty::UInt,
                Presence::Required,
                "development/distribution-certificate 字段里的证书本数（官方 profile 可装整条链）",
            ),
            field(
                "leaf",
                Ty::Ref("sign.verify-profile.certificate"),
                Presence::Required,
                "按签发关系定位的 leaf（不是按位置）",
            ),
        ],
    },
    Shape {
        id: "sign.verify-profile.certificate_chain",
        doc: "profile 的 CMS 签名证书链：本数、算法与逐本事实（leaf 在前）",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "链中证书本数"),
            field(
                "algorithm",
                Ty::Str,
                Presence::Required,
                "CMS 签名算法（SHA256withECDSA 等）",
            ),
            field(
                "certificates",
                Ty::RefList("sign.verify-profile.certificate"),
                Presence::Required,
                "逐本证书事实，leaf 在前",
            ),
        ],
    },
    Shape {
        id: "sign.verify-profile.diagnostic",
        doc: "`sign --verify-profile` 的载荷级发现：id/severity/message（不决定退出码，退出码由 SIGN.* 契约错误决定）",
        fields: &[
            field(
                "id",
                Ty::Str,
                Presence::Required,
                "发现 id（sign.cert.expiring / sign.profile.device.unrestricted / sign.profile.device.format / sign.profile.apl.absent）",
            ),
            field("severity", Ty::Str, Presence::Required, "info|warning"),
            field("message", Ty::Str, Presence::Required, "一句话说明"),
        ],
    },
    Shape {
        id: "sign.verify-profile.data",
        doc: "`sign --verify-profile` 的只读结果：输入身份、profile 内容、有效期、设备限制、应用证书与签名链",
        fields: &[
            field(
                "schema",
                Ty::Str,
                Presence::Required,
                "载荷版本（hvolt.sign.verify-profile/v1）",
            ),
            field(
                "input",
                Ty::Ref("sign.verify-profile.input"),
                Presence::Required,
                "被验签 profile 的身份（路径、字节数、摘要）",
            ),
            field(
                "valid",
                Ty::Bool,
                Presence::Required,
                "验签是否通过（不通过走 SIGN.* 契约错误，不出载荷）",
            ),
            field(
                "profile",
                Ty::Ref("sign.verify-profile.profile"),
                Presence::Required,
                "profile 内容事实（type/bundle/app-id/apl/issuer/uuid）",
            ),
            field(
                "validity",
                Ty::Ref("sign.verify-profile.validity"),
                Presence::Required,
                "profile 有效期窗口与当前时间上的判定",
            ),
            field(
                "device",
                Ty::Ref("sign.verify-profile.device"),
                Presence::Required,
                "设备限制事实",
            ),
            field(
                "application_certificate",
                Ty::Ref("sign.verify-profile.application_certificate"),
                Presence::Required,
                "profile 授权的应用证书（链长 + leaf）",
            ),
            field(
                "certificate_chain",
                Ty::Ref("sign.verify-profile.certificate_chain"),
                Presence::Required,
                "CMS 签名证书链（本数、算法、逐本事实）",
            ),
            field(
                "diagnostics",
                Ty::RefList("sign.verify-profile.diagnostic"),
                Presence::Required,
                "载荷级发现（不决定退出码）",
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
        id: "stage.record",
        doc: "一个已完成的构建阶段：稳定 id、耗时与是否成功（与信封 stages[] 同一事实）",
        fields: &[
            field("id", Ty::Str, Presence::Required, "阶段 id（resolve/native/imports/compile/pack）"),
            field("ms", Ty::UInt, Presence::Required, "该阶段耗时（毫秒）"),
            field("ok", Ty::Bool, Presence::Required, "该阶段是否成功"),
        ],
    },
    Shape {
        id: "build.data",
        doc: "`build` 的结果载荷：入口产物（路径/字节/摘要）、ABC 记录与源文件单元、本次真实阶段",
        fields: &[
            field(
                "output",
                Ty::Str,
                Presence::Required,
                "入口产物路径：有签名产物时为签名包，否则为未签名包（读自磁盘）",
            ),
            field("bytes", Ty::UInt, Presence::Required, "该产物文件的字节数"),
            field("sha256", Ty::Str, Presence::Required, "该产物文件的 SHA-256"),
            field(
                "records",
                Ty::UInt,
                Presence::Optional,
                "入口包 ets/modules.abc 的记录数（由 abc_records::read 读回）；没有 abc 时不写该键",
            ),
            field(
                "units",
                Ty::UInt,
                Presence::Optional,
                "上述记录归属的不同源文件数（编译单元口径）；没有 abc 时不写该键",
            ),
            field(
                "stages",
                Ty::RefList("stage.record"),
                Presence::Required,
                "本次构建真实完成的阶段（id/ms/ok）",
            ),
        ],
    },
    Shape {
        id: "doctor.finding",
        doc: "`doctor` 的一条不通过检查：严重度、分区、检查名、实测与修复命令",
        fields: &[
            field("severity", Ty::Str, Presence::Required, "error（✗）或 warning（⚠）"),
            field("section", Ty::Str, Presence::Required, "检查分区（env/sdk/device/auth/project）"),
            field("name", Ty::Str, Presence::Required, "检查名"),
            field("detail", Ty::Str, Presence::Required, "实测结果（人读）"),
            field("fix", Ty::Str, Presence::Optional, "修复命令；检查没有给命令时不写该键"),
        ],
    },
    Shape {
        id: "doctor.data",
        doc: "`doctor` 的结果载荷：错误/警告计数、总判定与不通过项列表",
        fields: &[
            field("errors", Ty::UInt, Presence::Required, "✗ 项数"),
            field("warnings", Ty::UInt, Presence::Required, "⚠ 项数"),
            field("ok", Ty::Bool, Presence::Required, "命令判定：errors 为 0（警告只降级不改退出码）"),
            field(
                "findings",
                Ty::RefList("doctor.finding"),
                Presence::Required,
                "不通过项（✓ 项不在其中）",
            ),
        ],
    },
    Shape {
        id: "run.data",
        doc: "`run` 的结果载荷：构建、安装与启动三段真实结果",
        fields: &[
            field(
                "built",
                Ty::Bool,
                Presence::Required,
                "本次是否执行了构建+签名；无签名配置时 run 复用既有签名包，为 false",
            ),
            field(
                "build",
                Ty::Ref("build.data"),
                Presence::Optional,
                "构建结果（同 `build` 的载荷）；built=false 时不写该键",
            ),
            field("installed", Ty::Bool, Presence::Required, "签名包是否全部安装成功"),
            field(
                "packages",
                Ty::RefList("push.package"),
                Presence::Required,
                "安装的包（路径/字节/摘要/bundle/version，读自包文件）",
            ),
            field("bundle", Ty::Str, Presence::Required, "启动的 bundle 名"),
            field(
                "started",
                Ty::Bool,
                Presence::Required,
                "是否执行了 aa start；无签名配置或无签名声明时为 false",
            ),
            field(
                "pid",
                Ty::UInt,
                Presence::Optional,
                "启动后 pidof <bundle> 读到的进程号；读不到时不写该键",
            ),
        ],
    },
    Shape {
        id: "pack.data",
        doc: "`pack` 的结果载荷：一次不重编译的重组装，或一次工具模式的打包/解包",
        fields: &[
            field(
                "mode",
                Ty::Str,
                Presence::Required,
                "replay（项目重组装）或工具模式 hap|hsp|app|multiApp|versionNormalize|packageNormalize|generalNormalize|unpack",
            ),
            field(
                "unpack",
                Ty::Bool,
                Presence::Required,
                "是否走解包面（--unpack）；打包为 false",
            ),
            field(
                "output",
                Ty::Str,
                Presence::Required,
                "主产物路径：单文件模式为产物文件，目录模式为输出目录",
            ),
            field(
                "bytes",
                Ty::UInt,
                Presence::Required,
                "主产物字节数：单文件为文件大小，目录模式为本次写出文件的字节合计",
            ),
            field(
                "sha256",
                Ty::Str,
                Presence::Optional,
                "主产物 SHA-256；目录模式不写该键",
            ),
            field(
                "entries",
                Ty::UInt,
                Presence::Optional,
                "单文件模式的归档条目数；解包/归一化为写出文件数",
            ),
            field("product", Ty::Str, Presence::Optional, "replay 的产品名；工具模式不写该键"),
            field("package", Ty::Str, Presence::Optional, "replay 的入口包名；工具模式不写该键"),
            field("unsigned", Ty::Str, Presence::Optional, "replay 的未签名产物路径；工具模式不写该键"),
            field(
                "signed",
                Ty::Str,
                Presence::Optional,
                "replay 的签名产物路径；无签名声明或工具模式不写该键",
            ),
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
            field(
                "stdout",
                Ty::Str,
                Presence::Required,
                "stdout（UTF-8 lossy；split=true 时与 output 相同）",
            ),
            field("stderr", Ty::Str, Presence::Required, "stderr（UTF-8 lossy）"),
            field("stdout_bytes", Ty::UInt, Presence::Required, "stdout 字节数"),
            field("stderr_bytes", Ty::UInt, Presence::Required, "stderr 字节数"),
            field(
                "split",
                Ty::Bool,
                Presence::Required,
                "设备侧是否按流分离（-b/普通 shell 均为 true）",
            ),
            field(
                "sandbox",
                Ty::Str,
                Presence::Nullable,
                "`-b <bundle>` 的 bundle；未给时为 null",
            ),
            field(
                "sandbox_failed",
                Ty::Bool,
                Presence::Required,
                "沙箱目录不可达、命令未执行（exit 125）",
            ),
        ],
    },
    Shape {
        id: "device.entry",
        doc: "`device list` 的一行：枚举到的设备或持久目标",
        fields: &[
            field(
                "address",
                Ty::Str,
                Presence::Required,
                "传输地址（USB 序列号或 ip:port）",
            ),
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
            field(
                "tcp_count",
                Ty::UInt,
                Presence::Required,
                "TCP 注册表行数（source=tcp）",
            ),
            field(
                "scan",
                Ty::Ref("device.scan.data"),
                Presence::Optional,
                "`--scan` 的网段发现结果（未扫描时缺省）",
            ),
        ],
    },
    Shape {
        id: "device.scan.data",
        doc: "`device list --scan <CIDR>` 的发现结果：覆盖范围与回答的 daemon",
        fields: &[
            field("network", Ty::Str, Presence::Required, "被扫描网段（掩码后的 a.b.c.d/prefix）"),
            field("port", Ty::UInt, Presence::Required, "探测的 TCP 端口"),
            field("budget_ms", Ty::UInt, Presence::Required, "整次扫描的预算（毫秒）"),
            field("count", Ty::UInt, Presence::Required, "命中的 daemon 数"),
            field(
                "devices",
                Ty::RefList("device.scan.device"),
                Presence::Required,
                "命中行（按地址排序）",
            ),
        ],
    },
    Shape {
        id: "device.scan.device",
        doc: "网段扫描命中的一台 daemon：地址与它回的协议版本",
        fields: &[
            field("addr", Ty::Str, Presence::Required, "ip:port"),
            field("version", Ty::Str, Presence::Required, "握手回的 Ver: 行（旧 daemon 为空）"),
        ],
    },
    Shape {
        id: "device.monkey.data",
        doc: "`device monkey` 的结果载荷：有界 monkey 运行的设备 argv 与原文",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.monkey/v1"),
            field("bundle", Ty::Str, Presence::Required, "被测试 bundle"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv（wukong exec …）"),
            field("report_dir", Ty::Str, Presence::Required, "设备侧报告目录"),
            field("ok", Ty::Bool, Presence::Required, "是否完成（exit main 行 + 无拒绝文本）"),
            field("output", Ty::Str, Presence::Required, "设备原文"),
            field("iterations", Ty::UInt, Presence::Nullable, "-c 迭代上限（-T 形式为 null）"),
            field("duration_s", Ty::UInt, Presence::Nullable, "-T 时间上限（秒）"),
            field("seed", Ty::UInt, Presence::Nullable, "-s 记录的种子"),
            field("interval_ms", Ty::UInt, Presence::Required, "-i 事件间隔（毫秒）"),
            field("screenshots", Ty::Bool, Presence::Required, "是否 -I 截图"),
            field("bw_check", Ty::Bool, Presence::Required, "是否 -B 黑白屏检测"),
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
            field(
                "version_code",
                Ty::UInt,
                Presence::Optional,
                "版本号（设备列表给出时才有这个键）",
            ),
            field(
                "uid",
                Ty::UInt,
                Presence::Optional,
                "uid（设备列表给出时才有这个键）",
            ),
        ],
    },
    Shape {
        id: "device.app.list.data",
        doc: "`device.app list` 的结果载荷：已安装 bundle 列表",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "bundle 数"),
            field("bundles", Ty::RefList("device.app.bundle"), Presence::Required, "bundle 表"),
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
            field(
                "resource_id",
                Ty::Str,
                Presence::Optional,
                "资源 id（`ui test` 的组件行携带；摘要节点没有该键）",
            ),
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
    // SIG-01 read half: `sign --materials` reports the material set without signing with it.
    // The certificate projection is the shared one every signing report uses, so the
    // fingerprints a payload carries and the ones a summary prints cannot drift.
    Shape {
        id: "sign.materials.basic_constraints",
        doc: "一本证书的 basicConstraints：是否 CA、路径长度与 critical 位",
        fields: &[
            field("ca", Ty::Bool, Presence::Required, "basicConstraints CA 位"),
            field(
                "path_len",
                Ty::UInt,
                Presence::Nullable,
                "pathLenConstraint（未声明时为空）",
            ),
            field("critical", Ty::Bool, Presence::Required, "该扩展是否 critical"),
        ],
    },
    Shape {
        id: "sign.materials.certificate",
        doc: "一本证书的报告事实：身份、两个指纹、公钥、keyUsage/extKeyUsage 与 basicConstraints",
        fields: &[
            field("subject", Ty::Str, Presence::Required, "subject（RFC 4514）"),
            field("issuer", Ty::Str, Presence::Required, "issuer（RFC 4514）"),
            field(
                "common_name",
                Ty::Str,
                Presence::Nullable,
                "subject 的 commonName（无则为空）",
            ),
            field(
                "serial",
                Ty::Str,
                Presence::Required,
                "序列号（大写 hex，无分隔符）",
            ),
            field("not_before", Ty::Int, Presence::Required, "notBefore（Unix 秒）"),
            field("not_after", Ty::Int, Presence::Required, "notAfter（Unix 秒）"),
            field(
                "expired",
                Ty::Bool,
                Presence::Required,
                "当前时间是否已过 notAfter",
            ),
            field(
                "not_yet_valid",
                Ty::Bool,
                Presence::Required,
                "当前时间是否早于 notBefore",
            ),
            field(
                "sha256",
                Ty::Str,
                Presence::Required,
                "DER 的 SHA-256（小写 hex，载荷形式）",
            ),
            field(
                "sha256_colon",
                Ty::Str,
                Presence::Required,
                "同一 SHA-256 的冒号大写形式（openssl/java 打印的形式）",
            ),
            field(
                "sha1_colon",
                Ty::Str,
                Presence::Required,
                "DER 的 SHA-1 冒号大写形式（keystore 工具打印的形式）",
            ),
            field(
                "key_algorithm",
                Ty::Str,
                Presence::Required,
                "公钥算法（RSA / EC / oid:<oid>）",
            ),
            field("key_bits", Ty::UInt, Presence::Nullable, "模数/曲线位数"),
            field(
                "curve",
                Ty::Str,
                Presence::Nullable,
                "EC 命名曲线（prime256v1 / secp384r1）",
            ),
            field(
                "key_usage",
                Ty::StrList,
                Presence::Nullable,
                "keyUsage 位，按 hap-sign-tool 帮助页拼写（未声明时为空）",
            ),
            field(
                "ext_key_usage",
                Ty::StrList,
                Presence::Nullable,
                "extendedKeyUsage，按帮助页拼写（未声明时为空）",
            ),
            field(
                "basic_constraints",
                Ty::Ref("sign.materials.basic_constraints"),
                Presence::Nullable,
                "basicConstraints（未声明时为空）",
            ),
            field(
                "self_signed",
                Ty::Bool,
                Presence::Required,
                "subject 是否等于 issuer（根证书）",
            ),
        ],
    },
    Shape {
        id: "sign.materials.certificate_chain",
        doc: "签名材料里的证书链：本数与逐本事实（文件原序）",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "链内证书数"),
            field(
                "certificates",
                Ty::RefList("sign.materials.certificate"),
                Presence::Required,
                "逐本证书事实，保持文件原序",
            ),
        ],
    },
    Shape {
        id: "sign.materials.input",
        doc: "`sign --materials` 的输入身份与选项面：文件、alias 与 -signAlg",
        fields: &[
            field(
                "store_file",
                Ty::Str,
                Presence::Nullable,
                "p12 路径（未给 --p12 时为空）",
            ),
            field("cert_chain_file", Ty::Str, Presence::Required, "证书链文件路径"),
            field("key_alias", Ty::Str, Presence::Required, "请求的 key alias"),
            field(
                "sign_alg",
                Ty::Str,
                Presence::Required,
                "请求的 -signAlg（SHA256withECDSA 等）",
            ),
        ],
    },
    Shape {
        id: "sign.materials.key",
        doc: "p12 半边：是否给了仓库、是否能用给定 alias/口令打开",
        fields: &[
            field("present", Ty::Bool, Presence::Required, "是否给了 --p12"),
            field(
                "opens",
                Ty::Bool,
                Presence::Required,
                "能否用给定 alias 与口令打开（未给 p12 时为 false）",
            ),
            field(
                "message",
                Ty::Str,
                Presence::Nullable,
                "没打开的原因，或未检查的说明",
            ),
        ],
    },
    Shape {
        id: "sign.materials.diagnostic",
        doc: "材料检查的一条发现（不决定退出码，usable_for_signing 决定可用性）",
        fields: &[
            field(
                "id",
                Ty::Str,
                Presence::Required,
                "发现 id（sign.cert.purpose / sign.cert.usage / sign.material.algorithm / sign.material.keystore 等）",
            ),
            field("severity", Ty::Str, Presence::Required, "info|warning|error"),
            field("message", Ty::Str, Presence::Required, "一句话说明"),
        ],
    },
    Shape {
        id: "sign.materials.verdict",
        doc: "材料可用性判定：证书用途（SIG-02）与文件/算法检查的合并结论",
        fields: &[
            field(
                "usable_for_signing",
                Ty::Bool,
                Presence::Required,
                "这份材料现在能否签名（用途检查 + 文件/算法检查都通过）",
            ),
            field(
                "purpose",
                Ty::Str,
                Presence::Required,
                "判定所依据的用途（code signing）",
            ),
            field(
                "findings",
                Ty::RefList("sign.materials.diagnostic"),
                Presence::Required,
                "不通过或需要说明的发现",
            ),
        ],
    },
    Shape {
        id: "sign.materials.data",
        doc: "`sign --materials` 的只读结果：输入与选项面、p12 判断、签名证书、整条链与可用性判定",
        fields: &[
            field(
                "schema",
                Ty::Str,
                Presence::Required,
                "载荷版本（hvolt.sign.materials/v1）",
            ),
            field(
                "input",
                Ty::Ref("sign.materials.input"),
                Presence::Required,
                "输入身份与选项面",
            ),
            field(
                "key",
                Ty::Ref("sign.materials.key"),
                Presence::Required,
                "p12 半边的检查结果",
            ),
            field(
                "leaf",
                Ty::Ref("sign.materials.certificate"),
                Presence::Required,
                "会签名的证书（按链关系定位，不是按位置）",
            ),
            field(
                "certificate_chain",
                Ty::Ref("sign.materials.certificate_chain"),
                Presence::Required,
                "整条证书链事实",
            ),
            field(
                "verdict",
                Ty::Ref("sign.materials.verdict"),
                Presence::Required,
                "可用性判定与发现",
            ),
        ],
    },
    Shape {
        id: "device.tool.data",
        doc: "文档化只读设备工具（param/power-shell/cem/anm/atm/toybox/devicedebug/hiprofiler_cmd/uinput/bugreport/jpid）的结果：确切的设备 argv、结束状态与解析结果",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.<tool>/v1"),
            field("tool", Ty::Str, Presence::Required, "设备工具名"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field(
                "end",
                Ty::Str,
                Presence::Required,
                "exited|exit_unknown|timed_out|transport_broken|closed|client_closed",
            ),
            field("remote_exit", Ty::UInt, Presence::Nullable, "远端退出码；没有时为 null"),
            field("raw_text", Ty::Str, Presence::Required, "设备原文（不伪造）"),
            field("raw_bytes", Ty::UInt, Presence::Required, "原文字节数"),
            field("truncated", Ty::Bool, Presence::Required, "是否截断"),
            field("parsed", Ty::Obj, Presence::Required, "工具特定的解析结果"),
        ],
    },
    Shape {
        id: "device.media.query.data",
        doc: "`device.media.query` 的结果载荷：按显示名只读查询媒体资产",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.media.query/v1"),
            field("display_name", Ty::Str, Presence::Required, "查询的显示名"),
            field("mode", Ty::Str, Presence::Required, "default|path|uri"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("found", Ty::UInt, Presence::Required, "命中数（find N result）"),
            field("paths", Ty::StrList, Presence::Required, "命中的源文件路径"),
            field("uris", Ty::StrList, Presence::Required, "命中的媒体 uri"),
            field("raw_text", Ty::Str, Presence::Required, "设备原文"),
        ],
    },
    Shape {
        id: "device.media.delete.data",
        doc: "`device.media.delete` 的结果载荷：一次 mediatool delete 与设备应答",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.media.delete/v1"),
            field("uri", Ty::Str, Presence::Required, "被删除资产的完整 uri"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("deleted", Ty::Bool, Presence::Required, "设备确认删除（[SUCCESS] 应答）"),
            field("answer", Ty::Str, Presence::Required, "设备成功行原文"),
            field("raw_text", Ty::Str, Presence::Required, "设备原文"),
        ],
    },
    Shape {
        id: "device.media.export.data",
        doc: "`device.media.export` 的结果载荷：一次 mediatool recv 与导出的文件路径",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.media.export/v1"),
            field("target", Ty::Str, Presence::Required, "导出目标（资产 uri 或 Photo 子树文件）"),
            field("dest", Ty::Str, Presence::Required, "/data/local/tmp 下的目标文件"),
            field("argv", Ty::StrList, Presence::Required, "设备 argv"),
            field("tables", Ty::StrList, Presence::Required, "设备打印的 `Table Name` 标签"),
            field("files", Ty::StrList, Presence::Required, "导出后的设备文件路径"),
            field("count", Ty::UInt, Presence::Required, "导出文件数"),
            field("raw_text", Ty::Str, Presence::Required, "设备原文"),
        ],
    },
    Shape {
        id: "device.media.import.data",
        doc: "`device.media.import` 的结果载荷：file send 到 media_fuse 后的登记核对",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.media.import/v1"),
            field("local", Ty::Str, Presence::Required, "本地源文件"),
            field("filename", Ty::Str, Presence::Required, "显示名（保留后缀）"),
            field("album", Ty::Str, Presence::Nullable, "目标相册；Photo 根为 null"),
            field("root", Ty::Str, Presence::Required, "设备媒体根 /mnt/data/<uid>/media_fuse/Photo"),
            field("remote", Ty::Str, Presence::Required, "设备上的物理目标路径"),
            field("bytes", Ty::UInt, Presence::Required, "发送字节数"),
            field("sha256", Ty::Str, Presence::Required, "源文件摘要"),
            field("registered", Ty::Bool, Presence::Required, "mediatool query -u 是否查到登记"),
            field("uri", Ty::Str, Presence::Nullable, "登记查询返回的资产 uri；未确认时为 null"),
            field("query_note", Ty::Str, Presence::Nullable, "未确认登记的原因；确认时为 null"),
        ],
    },
    Shape {
        id: "device.keygen.data",
        doc: "`device.keygen` 的结果载荷：本机 RSA 主机密钥对（不连设备）",
        fields: &[
            field("schema", Ty::Str, Presence::Required, "hvolt.keygen/v1"),
            field("path", Ty::Str, Presence::Required, "私钥文件"),
            field("public_path", Ty::Str, Presence::Required, "公钥文件（FILE.pub）"),
            field("algorithm", Ty::Str, Presence::Required, "算法（RSA）"),
            field("bits", Ty::UInt, Presence::Required, "密钥位数（3072）"),
            field("private_bytes", Ty::UInt, Presence::Required, "私钥 PEM 字节数"),
            field("public_bytes", Ty::UInt, Presence::Required, "公钥 PEM 字节数"),
            field(
                "public_pem_len",
                Ty::UInt,
                Presence::Required,
                "公钥 PEM 长度（守护进程认可 625）",
            ),
        ],
    },
    Shape {
        id: "device.discover.data",
        doc: "`device discover` 的结果载荷：LAN UDP 广播发现的 daemon 地址",
        fields: &[
            field("port", Ty::UInt, Presence::Required, "广播目标端口（默认 8710）"),
            field("timeout_ms", Ty::UInt, Presence::Required, "收集窗口（毫秒）"),
            field("count", Ty::UInt, Presence::Required, "回答的 daemon 数"),
            field("devices", Ty::StrList, Presence::Required, "发现的 `<ip>:<port>`"),
            field("addresses", Ty::StrList, Presence::Required, "同上（便于脚本直取）"),
        ],
    },
    Shape {
        id: "device.subserver.data",
        doc: "`device spawn-sub` 的结果载荷：子服务器进程与其监听地址",
        fields: &[
            field("pid", Ty::UInt, Presence::Required, "子进程 pid"),
            field("serial", Ty::Str, Presence::Required, "服务的设备串（TCP daemon 地址）"),
            field("listen", Ty::Str, Presence::Required, "监听地址"),
            field("state_path", Ty::Str, Presence::Required, "落盘的状态文件"),
        ],
    },
    Shape {
        id: "device.killallsub.data",
        doc: "`device killall-sub` 的结果载荷：被停止的子服务器",
        fields: &[
            field("count", Ty::UInt, Presence::Required, "停止数量"),
            field(
                "subservers",
                Ty::RefList("device.subserver.data"),
                Presence::Required,
                "被停止的子服务器（同 spawn-sub 字段）",
            ),
        ],
    },
    Shape {
        id: "device.ui.step",
        doc: "`device ui test` 的一个执行步：断言种类、结果码、尝试次数与结构化 detail",
        fields: &[
            field("index", Ty::UInt, Presence::Required, "1 基步序号"),
            field("kind", Ty::Str, Presence::Required, "report|exists|absent|text|state|bounds|coordinate|hit_test"),
            field("label", Ty::Str, Presence::Required, "步的人读标签（套件可覆盖）"),
            field("passed", Ty::Bool, Presence::Required, "该步是否成立"),
            field("code", Ty::Str, Presence::Nullable, "失败时的结果码；通过为 null"),
            field("attempts", Ty::UInt, Presence::Required, "该步执行的尝试次数"),
            field("elapsed_ms", Ty::UInt, Presence::Required, "该步用时（毫秒）"),
            field("timed_out", Ty::Bool, Presence::Required, "重试预算是否耗尽"),
            field("matched", Ty::UInt, Presence::Required, "该步命中的组件数"),
            field("detail", Ty::Obj, Presence::Required, "该步的选择器/期望/实测（断言各自的形状）"),
        ],
    },
    Shape {
        id: "device.ui.test.data",
        doc: "`device ui test` 的结果载荷：只读组件查找与断言",
        fields: &[
            field("raw_path", Ty::Str, Presence::Required, "原始 uitest JSON 路径"),
            field("bytes", Ty::UInt, Presence::Required, "原始导出字节数"),
            field("sha256", Ty::Str, Presence::Required, "原始导出摘要"),
            field("node_count", Ty::UInt, Presence::Required, "布局节点总数"),
            field("assertion", Ty::Str, Presence::Required, "exists|absent|report|suite"),
            field("passed", Ty::Bool, Presence::Required, "断言是否通过"),
            field("matched", Ty::UInt, Presence::Required, "命中的组件数"),
            field(
                "matches",
                Ty::RefList("device.ui.node"),
                Presence::Required,
                "命中的组件（type/bounds/text/resource_id）",
            ),
            field("query", Ty::Obj, Presence::Required, "本次断言的选择器（套件取第一条）"),
            field("total", Ty::UInt, Presence::Required, "计划步数"),
            field("failed_step", Ty::UInt, Presence::Nullable, "失败步的 1 基序号；全通过为 null"),
            field(
                "steps",
                Ty::RefList("device.ui.step"),
                Presence::Required,
                "逐条执行结果（失败即停，其后步不在其中）",
            ),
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
