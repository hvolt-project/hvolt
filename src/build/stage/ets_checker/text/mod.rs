//! 早期（解析失败也走）的文本级诊断规则，按族拆分。
//!
//! 每个 fn 只产原始读数（`TextFinding`），行列换算与 `Diagnostic` 组装统一由父模块的
//! `text_diags` 做；`early_text_diagnostics` 里的调用顺序就是诊断顺序。
//!
//! 可见性：fn 是 `pub(in super::super)`（即 `pub(in crate::build::stage::ets_checker)`），与 `rules/`
//! 里的规则同一条口径 —— 族文件是本模块的子模块，`pub(super)` 只到本模块，再导出到 `ets_checker`
//! 会因「没有足够可见的条目」而失败（实测：父文件报 34 条 `cannot find function`）。
//! 再导出是 `pub(super) use <族>::*;`。

mod arkui_member;
mod arkui_page;
mod builder;
mod component;
mod misc;
mod sendable;

pub(super) use arkui_member::*;
pub(super) use arkui_page::*;
pub(super) use builder::*;
pub(super) use component::*;
pub(super) use misc::*;
pub(super) use sendable::*;
