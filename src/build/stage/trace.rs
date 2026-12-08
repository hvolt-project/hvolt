//! One switch table for the `HVOLT_*` environment variables the build reads.
//!
//! The build and its device bridge traced through `HVOLT_*` variables read inline at fifty-odd
//! sites: unnamed doors, no list of them, no single place to silence them, and the two
//! three-value switches (`HVOLT_SEMANTIC`, `HVOLT_TYPE_CHECK`) spelled `"off"` / `"0"` twice.
//! This module is the one reader; [`Switch::var`] **is** the list.
//!
//! A tracing switch never changes what the build decides — only whether a tracing line reaches
//! stderr — so every tracing switch defaults to off and the build's console output is unchanged
//! when none is set. The two routing switches (`HVOLT_AIM`, `HVOLT_AIM_BASE`) are not traces:
//! they keep their own defaults and are read for their value ([`Switch::value`]), exactly as
//! before. The variable names are kept as they were: they are the documented way to reproduce a
//! reading (`work/migrate-align/*.md` quotes them).

/// An environment-variable switch, named after the variable it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switch {
    /// `HVOLT_TYPE_CHECK_DEBUG`: which base the early rules took, per file.
    TypeCheckDebug,
    /// `HVOLT_GLOBAL_DEBUG`: each declared type name and whether the SDK declares it.
    GlobalDebug,
    /// `HVOLT_SEMANTIC`: the undefined-identifier pass; `off` / `0` silences it.
    Semantic,
    /// `HVOLT_CLASS_TRACE`: class bindings cleared by a mismatched annotation.
    #[cfg(any(test, not(feature = "typed-checker")))]
    ClassTrace,
    /// `HVOLT_OBJ_TRACE`: where an untyped object literal was reported.
    ObjTrace,
    /// `HVOLT_TYPE_CHECK`: the ArkTS checker pass; `off` / `0` silences it.
    TypeCheck,
    /// `HVOLT_UI_TRACE`: the UI view's outcome, one line.
    #[cfg(any(test, not(feature = "typed-checker")))]
    UiTrace,
    /// `HVOLT_RULE_TRACE`: one rule verdict, with its tag.
    RuleTrace,
    /// `HVOLT_READONLY_TRACE`: each `readonly` candidate line.
    ReadonlyTrace,
    /// `HVOLT_UI_BODY_TRACE`: each statement the `build()` body scan visited.
    UiBodyTrace,
    /// `HVOLT_DEBUG_VALUES`: the program model's module/value counts.
    DebugValues,
    /// `HVOLT_USB_DEBUG`: each step of the hdc handshake, shell and install exchange.
    UsbDebug,
    /// `HVOLT_TRACE_WRITE`: each staged app's file count and the source bytes written.
    TraceWrite,
    /// `HVOLT_DEBUG_INDEX`: the component index a page build assembles.
    DebugIndex,
    /// `HVOLT_DEBUG_RES`: resources the resource pass left unresolved.
    DebugRes,
    /// `HVOLT_TRACE_PKG`: the source paths an imported package resolves to.
    TracePkg,
    /// `HVOLT_TRACE_MISS`: each closure request that resolves to no source file.
    TraceMiss,
    /// `HVOLT_AIM`: the AIM bridge's mode (`off` / `0` bypass, `trace`, `1`); a routing switch.
    AimMode,
    /// `HVOLT_AIM_BASE`: the parser the AIM round trip uses (`typed`, the only base); a routing
    /// switch. Any other value is an error (`aim_stage::base_from`), never a silent fallback.
    AimBase,
}

impl Switch {
    /// The environment variable this switch reads.
    ///
    /// This `match` is the switch table: a new switch is added in the variant list and here, and
    /// nothing else has to learn the variable name.
    pub(crate) const fn var(self) -> &'static str {
        match self {
            Switch::TypeCheckDebug => "HVOLT_TYPE_CHECK_DEBUG",
            Switch::GlobalDebug => "HVOLT_GLOBAL_DEBUG",
            Switch::Semantic => "HVOLT_SEMANTIC",
            #[cfg(any(test, not(feature = "typed-checker")))]
            Switch::ClassTrace => "HVOLT_CLASS_TRACE",
            Switch::ObjTrace => "HVOLT_OBJ_TRACE",
            Switch::TypeCheck => "HVOLT_TYPE_CHECK",
            #[cfg(any(test, not(feature = "typed-checker")))]
            Switch::UiTrace => "HVOLT_UI_TRACE",
            Switch::RuleTrace => "HVOLT_RULE_TRACE",
            Switch::ReadonlyTrace => "HVOLT_READONLY_TRACE",
            Switch::UiBodyTrace => "HVOLT_UI_BODY_TRACE",
            Switch::DebugValues => "HVOLT_DEBUG_VALUES",
            Switch::UsbDebug => "HVOLT_USB_DEBUG",
            Switch::TraceWrite => "HVOLT_TRACE_WRITE",
            Switch::DebugIndex => "HVOLT_DEBUG_INDEX",
            Switch::DebugRes => "HVOLT_DEBUG_RES",
            Switch::TracePkg => "HVOLT_TRACE_PKG",
            Switch::TraceMiss => "HVOLT_TRACE_MISS",
            Switch::AimMode => "HVOLT_AIM",
            Switch::AimBase => "HVOLT_AIM_BASE",
        }
    }

    /// Whether the variable is set to valid UTF-8.
    ///
    /// This is the reading every `std::env::var(..).is_ok()` site had.
    pub(crate) fn on(self) -> bool {
        std::env::var(self.var()).is_ok()
    }

    /// Whether the variable is set at all, even to a value that is not valid UTF-8.
    ///
    /// The sites spelled `std::env::var_os(..).is_some()` keep exactly that reading through
    /// this method, so a non-UTF-8 value still counts as set.
    pub(crate) fn present(self) -> bool {
        std::env::var_os(self.var()).is_some()
    }

    /// The variable's value, for the switches that read more than "is it set".
    ///
    /// This is the reading every `std::env::var(..).ok()` site had: a non-UTF-8 value and an
    /// unset variable are both `None`.
    pub(crate) fn value(self) -> Option<String> {
        std::env::var(self.var()).ok()
    }
}

/// The three-value switches: unset, or any value other than `off` / `0`, leaves the pass on.
pub(crate) fn enabled(switch: Switch) -> bool {
    match switch.value() {
        Some(value) => value != "off" && value != "0",
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every variant names a `HVOLT_*` variable, and no two variants share one.
    #[test]
    fn every_switch_names_one_distinct_variable() {
        const ALL: [Switch; 19] = [
            Switch::TypeCheckDebug,
            Switch::GlobalDebug,
            Switch::Semantic,
            Switch::ClassTrace,
            Switch::ObjTrace,
            Switch::TypeCheck,
            Switch::UiTrace,
            Switch::RuleTrace,
            Switch::ReadonlyTrace,
            Switch::UiBodyTrace,
            Switch::DebugValues,
            Switch::UsbDebug,
            Switch::TraceWrite,
            Switch::DebugIndex,
            Switch::DebugRes,
            Switch::TracePkg,
            Switch::TraceMiss,
            Switch::AimMode,
            Switch::AimBase,
        ];
        let mut names: Vec<&'static str> = ALL.iter().map(|switch| switch.var()).collect();
        assert!(names.iter().all(|name| name.starts_with("HVOLT_")));
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "two switches read the same variable");
    }

    /// The three-value form: absent means on, `off` / `0` mean off, anything else means on.
    #[test]
    fn the_three_value_form_treats_absent_and_off_differently() {
        let probe = Switch::Semantic;
        // This test is the only writer of its own variable, and the value is removed again
        // before it returns. Edition 2021: `set_var` / `remove_var` are safe.
        std::env::remove_var(probe.var());
        assert!(enabled(probe));
        std::env::set_var(probe.var(), "0");
        assert!(!enabled(probe));
        std::env::set_var(probe.var(), "on");
        assert!(enabled(probe));
        std::env::remove_var(probe.var());
    }

    /// `present` reads the same variable as `on`, and a non-UTF-8 value counts as set.
    #[test]
    fn present_sees_a_value_that_is_not_utf8() {
        let probe = Switch::UsbDebug;
        std::env::remove_var(probe.var());
        assert!(!probe.present() && !probe.on());
        std::env::set_var(probe.var(), "1");
        assert!(probe.present() && probe.on());
        // Only a Unix `OsStr` can be built from bytes that are not UTF-8; on the other
        // platforms the two readings cannot disagree, so the case does not exist there.
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;

            let raw = OsStr::from_bytes(&[0x66, 0x66, 0xff]);
            std::env::set_var(probe.var(), raw);
            assert!(probe.present());
            assert!(
                !probe.on(),
                "`var` refuses the non-UTF-8 value, `var_os` does not"
            );
        }
        std::env::remove_var(probe.var());
    }
}
