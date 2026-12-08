//! diagnostics: the build tree's structured record of a failure.
//!
//! The console stays the source of the exact bytes a reader (and the oracle) matches. Every
//! record below is built from the same values that render those lines, so the structured form
//! never re-parses printed text. The failure summaries derive their counts from these records
//! rather than from separate counters: one fact has one owner.
//!
//! The public result contract (`support::result`) carries the only JSON a consumer sees: the
//! records below map onto its `Diagnostic` in [`result_diagnostic`], and nothing here prints a
//! second JSON shape. The console output is untouched by the mapping.

use std::cell::RefCell;
use std::path::Path;

/// The stages the build's entry points report against.
///
/// The identifiers are the ones `ffi::report` records (`resolve`, `compile`, `imports`); a stage
/// that gains a structured diagnostic later adds its id here, not a second vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Project config and dependency discovery, before any source is compiled.
    Resolve,
    /// Named imports resolve before the ArkTS pass (`pipeline.rs`'s `imports` stage).
    Imports,
    /// ArkTS checking, lowering and assembly (`pipeline.rs`'s `compile` stage).
    Compile,
}

/// How loud a record is. The console's own `ERROR`/`WARN` spelling is a renderer concern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Severity {
    Error,
    Warning,
}

/// Which failure summary a record belongs to.
///
/// A group is how the old per-failure atomics are replaced: `fail_on_undefined` counts the
/// records it owns, and a record cannot be counted twice by two summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    /// A project-config or dependency-discovery failure.
    Resolve,
    /// A finding from the ArkTS checker (`ets_checker`) or the visual pass.
    TypeCheck,
    /// A name the lowered text uses but does not declare (`semantic_check`).
    Undefined,
    /// A named import the import graph cannot resolve, or a declaration-only value import.
    Import,
    /// The terminal record a failure summary writes.
    Summary,
}

/// A stable build error code.
///
/// ArkTS findings keep the upstream number in the identifier (`BUILD.ARKTS.10605008`), which is
/// the family the public registry already reserves. `ArktsFile` is the reference's file-level
/// `-`; `ImportsOhmUrl` is the upstream `10311002` family. `Failed` is the terminal code a
/// summary carries, with its stage supplied by the caller (the same code can stop at imports or
/// at compile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Code {
    /// `BUILD.ARKTS.<native>`; the number is the reference's console code.
    Arkts(String),
    /// The reference prints `-` for this finding (whole-file diagnostics).
    ArktsFile,
    /// The fixed FAQ warning the linter prints once.
    ArktsFaq,
    /// A relative named import that cannot be resolved.
    ImportsUnresolved,
    /// A value import that resolves only to a declaration-only module (`10311002`).
    ImportsOhmUrl,
    /// A project `hvolt.toml` that cannot be read because it is absent.
    ConfigMissing,
    /// A project `hvolt.toml` that exists but does not parse or type-check.
    ConfigInvalid,
    /// A `[dependencies]` entry that cannot be resolved to a usable tree.
    ResolveDependency,
    /// The stage's terminal failure summary.
    Failed,
}

impl Code {
    /// An ArkTS finding's code. A non-numeric upstream token becomes the file-level code: the
    /// reference prints `-` for those, and inventing a numeric family for them would be a lie.
    pub(crate) fn arkts(native: &str) -> Self {
        if !native.is_empty() && native.bytes().all(|byte| byte.is_ascii_digit()) {
            Code::Arkts(native.to_string())
        } else {
            Code::ArktsFile
        }
    }

    /// The identifier the record carries.
    pub(crate) fn text(&self) -> String {
        match self {
            Code::Arkts(native) => format!("BUILD.ARKTS.{native}"),
            Code::ArktsFile => "BUILD.ARKTS.FILE".to_string(),
            Code::ArktsFaq => "BUILD.ARKTS.FAQ".to_string(),
            Code::ImportsUnresolved => "BUILD.IMPORTS.UNRESOLVED".to_string(),
            Code::ImportsOhmUrl => "BUILD.IMPORTS.OHMURL".to_string(),
            Code::ConfigMissing => "BUILD.CONFIG.MISSING".to_string(),
            Code::ConfigInvalid => "BUILD.CONFIG.INVALID".to_string(),
            Code::ResolveDependency => "BUILD.RESOLVE.DEPENDENCY".to_string(),
            Code::Failed => "BUILD.FAILED".to_string(),
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text())
    }
}

/// What kind of detail a cause carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CauseKind {
    /// An upstream tool reported it; `detail` is that tool's own token.
    Upstream,
    /// A local filesystem or OS operation failed.
    Io,
    /// A value could not be read in the shape it was expected to have.
    Parse,
}

/// The underlying reason, kept apart from the message a reader sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cause {
    pub(crate) kind: CauseKind,
    pub(crate) detail: String,
    pub(crate) native_code: Option<String>,
}

impl Cause {
    /// An upstream diagnostic with its own code.
    pub(crate) fn upstream(native_code: &str) -> Self {
        Self {
            kind: CauseKind::Upstream,
            detail: native_code.to_string(),
            native_code: Some(native_code.to_string()),
        }
    }

    /// A local filesystem or OS failure.
    pub(crate) fn io(detail: impl Into<String>) -> Self {
        Self {
            kind: CauseKind::Io,
            detail: detail.into(),
            native_code: None,
        }
    }

    /// A source-level failure the reference prints without an upstream code.
    pub(crate) fn parse(detail: impl Into<String>) -> Self {
        Self {
            kind: CauseKind::Parse,
            detail: detail.into(),
            native_code: None,
        }
    }
}

/// One structured finding: code, stage, position, message and cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuildDiagnostic {
    pub(crate) code: Code,
    pub(crate) severity: Severity,
    pub(crate) stage: Stage,
    pub(crate) file: Option<String>,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) message: String,
    pub(crate) cause: Option<Cause>,
    /// Dotted declaration path (`app.bundle`, `dependencies.foo.path`) when the failure
    /// belongs to a TOML field rather than to a source line.
    pub(crate) field: Option<String>,
    pub(crate) group: Group,
}

impl BuildDiagnostic {
    /// A finding with no position yet. `line`/`column` 0 mean "no position", the form the
    /// reference's `-:-` already carries.
    pub(crate) fn new(
        code: Code,
        severity: Severity,
        stage: Stage,
        group: Group,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity,
            stage,
            file: None,
            line: 0,
            column: 0,
            message: message.into(),
            cause: None,
            field: None,
            group,
        }
    }

    /// Attach a source position. `line` and `column` are 1-based; 0 still means "no position".
    pub(crate) fn at(mut self, file: impl Into<String>, line: u32, column: u32) -> Self {
        self.file = Some(file.into());
        self.line = line;
        self.column = column;
        self
    }

    /// Attach the underlying reason.
    pub(crate) fn cause(mut self, cause: Cause) -> Self {
        self.cause = Some(cause);
        self
    }

    /// Attach the declaration path the failure belongs to.
    pub(crate) fn at_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }
}

thread_local! {
    /// The records of the build running on this thread. A build is single-threaded
    /// (`ffi::report`'s stage record has the same assumption), so a thread-local keeps two
    /// builds in one test process from reading each other's findings.
    static RECORDED: RefCell<Vec<BuildDiagnostic>> = const { RefCell::new(Vec::new()) };
}

/// Start a fresh record set. Called where a build starts so a failed earlier command cannot
/// leave findings for the next one.
pub(crate) fn reset() {
    RECORDED.with(|recorded| recorded.borrow_mut().clear());
}

/// Add one finding.
pub(crate) fn record(diagnostic: BuildDiagnostic) {
    RECORDED.with(|recorded| recorded.borrow_mut().push(diagnostic));
}

/// How many error findings one summary owns.
pub(crate) fn count(group: Group) -> usize {
    RECORDED.with(|recorded| {
        recorded
            .borrow()
            .iter()
            .filter(|finding| finding.severity == Severity::Error && finding.group == group)
            .count()
    })
}

/// Whether any type-check finding carries an `arkts-*` rule, which is the reference's condition
/// for printing the FAQ line.
pub(crate) fn linter_seen() -> bool {
    RECORDED.with(|recorded| {
        recorded.borrow().iter().any(|finding| {
            finding.group == Group::TypeCheck
                && (finding.message.contains("(arkts-")
                    || matches!(&finding.code, Code::Arkts(native) if native == "10605999"))
        })
    })
}

/// Record a stage's terminal failure and answer the text the caller returns.
///
/// The console line is rendered by the caller from that text, so the summary's wording and the
/// record cannot drift.
pub(crate) fn fail(stage: Stage, message: String) -> String {
    record(BuildDiagnostic::new(
        Code::Failed,
        Severity::Error,
        stage,
        Group::Summary,
        message.clone(),
    ));
    message
}

/// Record one resolve-stage finding.
pub(crate) fn record_resolve(
    code: Code,
    file: Option<String>,
    line: u32,
    column: u32,
    field: Option<String>,
    message: String,
    cause: Cause,
) {
    let mut finding = BuildDiagnostic::new(
        code,
        Severity::Error,
        Stage::Resolve,
        Group::Resolve,
        message,
    )
    .cause(cause);
    if let Some(file) = file {
        finding = finding.at(file, line, column);
    }
    if let Some(field) = field {
        finding = finding.at_field(field);
    }
    record(finding);
}

/// Record a failed read of a project config file.
///
/// A missing file is `BUILD.CONFIG.MISSING`; any other read failure is `BUILD.CONFIG.INVALID`
/// with an IO cause. The caller's error text is unchanged.
pub(crate) fn record_config_read_error(path: &Path, error: &std::io::Error) {
    let code = if error.kind() == std::io::ErrorKind::NotFound {
        Code::ConfigMissing
    } else {
        Code::ConfigInvalid
    };
    record_resolve(
        code,
        Some(path.display().to_string()),
        0,
        0,
        None,
        format!("read {}: {}", path.display(), error),
        Cause::io(error.to_string()),
    );
}

/// Record a TOML parse/type error with the field path and the position its span names.
pub(crate) fn record_toml_invalid(
    path: &Path,
    content: &str,
    error: &toml::de::Error,
    message: String,
) {
    let (line, column) = error
        .span()
        .map(|span| offset_to_line_column(content, span.start))
        .unwrap_or((0, 0));
    let field = error
        .span()
        .and_then(|span| toml_field(content, span.start, error.message()));
    record_resolve(
        Code::ConfigInvalid,
        Some(path.display().to_string()),
        line,
        column,
        field,
        message,
        Cause::parse(error.to_string()),
    );
}

/// Record a failure against a declaration in the project's own `hvolt.toml`.
///
/// `field` is the dotted path (`dependencies.foo.path`); the position is the line that declares
/// the first key below its table. A field path the text cannot be found for keeps position 0.
pub(crate) fn declaration_failure(
    project_dir: &Path,
    code: Code,
    field: &str,
    message: String,
    cause: Cause,
) {
    let content = std::fs::read_to_string(project_dir.join("hvolt.toml")).unwrap_or_default();
    let (line, column) = declaration_position(&content, field).unwrap_or((0, 0));
    record_resolve(
        code,
        Some("hvolt.toml".to_string()),
        line,
        column,
        Some(field.to_string()),
        message,
        cause,
    );
}

/// Record a dependency-resolution failure against its `[dependencies]` declaration.
pub(crate) fn dependency_failure(
    project_dir: &Path,
    name: &str,
    suffix: Option<&str>,
    message: String,
    cause: Cause,
) {
    let field = match suffix {
        Some(suffix) => format!("dependencies.{name}.{suffix}"),
        None => format!("dependencies.{name}"),
    };
    declaration_failure(project_dir, Code::ResolveDependency, &field, message, cause);
}

/// Where a dotted declaration path starts in `content` (1-based line and column).
///
/// Only the first two segments are used: the table header and the key line below it. A key with
/// a different shape (quoted, dotted) keeps position 0 rather than guessing.
pub(crate) fn declaration_position(content: &str, field: &str) -> Option<(u32, u32)> {
    let mut segments = field.split('.');
    let table = segments.next()?;
    let Some(key) = segments.next() else {
        // A table-level field (`dependencies`) is positioned at its header.
        for (index, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            let name = trimmed
                .strip_prefix("[[")
                .and_then(|rest| rest.split(']').next())
                .or_else(|| {
                    trimmed
                        .strip_prefix('[')
                        .and_then(|rest| rest.split(']').next())
                });
            if name.is_some_and(|name| name.trim() == table) {
                return Some((index as u32 + 1, 1));
            }
        }
        return None;
    };
    let mut in_table = false;
    for (index, line) in content.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("[[") {
            in_table = rest
                .split(']')
                .next()
                .is_some_and(|name| name.trim() == table);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            in_table = rest
                .split(']')
                .next()
                .is_some_and(|name| name.trim() == table);
            continue;
        }
        if !in_table {
            continue;
        }
        let Some(after_key) = trimmed.strip_prefix(key) else {
            continue;
        };
        if !after_key.trim_start().starts_with('=') {
            continue;
        }
        let column = line.chars().count() - trimmed.chars().count() + 1;
        return Some((index as u32 + 1, column as u32));
    }
    None
}

/// The 1-based line and character column of a byte offset.
fn offset_to_line_column(content: &str, offset: usize) -> (u32, u32) {
    let upto = &content[..offset.min(content.len())];
    let line = upto.bytes().filter(|byte| *byte == b'\n').count() as u32 + 1;
    let column = upto
        .rsplit('\n')
        .next()
        .map(|text| text.chars().count() as u32 + 1)
        .unwrap_or(1);
    (line, column)
}

/// The TOML field path a parse error's span sits in.
///
/// The `toml` crate exposes the span and the plain message but not the key path; the path is
/// read from the document itself (the key left of the error line and the table header above it).
fn toml_field(content: &str, offset: usize, message: &str) -> Option<String> {
    let upto = &content[..offset.min(content.len())];
    let line_start = upto.rfind('\n').map(|at| at + 1).unwrap_or(0);
    let line = content[line_start..].split('\n').next().unwrap_or_default();
    let table = table_before(content, line_start);
    let key = line
        .split_once('=')
        .map(|(key, _)| key.trim().trim_matches(['"', '\'']))
        .filter(|key| !key.is_empty() && !key.starts_with('['));
    let mut field = match (table.is_empty(), key) {
        (true, Some(key)) => key.to_string(),
        (false, Some(key)) => format!("{table}.{key}"),
        (false, None) => table,
        (true, None) => return missing_field(message),
    };
    if let Some(missing) = missing_field(message) {
        if !field.ends_with(&format!(".{missing}")) && field != missing {
            field = format!("{field}.{missing}");
        }
    }
    Some(field)
}

/// `missing field \`x\`` names the key the document lacked.
fn missing_field(message: &str) -> Option<String> {
    let rest = message.split("missing field `").nth(1)?;
    Some(rest.split('`').next()?.to_string())
}

/// The table header in force at a byte offset (`app.build` for `[app.build]`).
fn table_before(content: &str, offset: usize) -> String {
    let mut table = String::new();
    for line in content[..offset.min(content.len())].lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("[[") {
            table = rest
                .split(']')
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
        } else if let Some(rest) = trimmed.strip_prefix('[') {
            table = rest
                .split(']')
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
        }
    }
    table
}

/// The findings of the current build, for tests and for the adapter a later batch adds.
#[cfg(test)]
pub(crate) fn snapshot() -> Vec<BuildDiagnostic> {
    RECORDED.with(|recorded| recorded.borrow().clone())
}

/// The current build's findings, mapped onto the public result contract.
///
/// The build answers on the console exactly as before; this is the only path a JSON consumer
/// takes, and the objects it returns are the contract's own, not a second vocabulary.
pub fn result_diagnostics() -> Vec<crate::support::result::Diagnostic> {
    RECORDED.with(|recorded| recorded.borrow().iter().map(result_diagnostic).collect())
}

/// The public result-contract view of one record (`support::result`).
///
/// Code, severity, position and cause carry over; the message does too. A family the public
/// registry does not know degrades exactly the way `Error::from` degrades: the internal code
/// carries the verdict and the refused text survives in the cause.
pub(crate) fn result_diagnostic(finding: &BuildDiagnostic) -> crate::support::result::Diagnostic {
    let (code, cause) = match crate::support::result::Code::new(public_code(finding)) {
        Ok(code) => (code, finding.cause.as_ref().map(result_cause)),
        Err(unknown) => (
            crate::support::result::Code::internal(),
            Some(crate::support::result::Cause::new(
                crate::support::result::CauseKind::Parse,
                unknown.text(),
            )),
        ),
    };
    let message = match &finding.field {
        Some(field) => format!("{} (field: {field})", finding.message),
        None => finding.message.clone(),
    };
    let mut out = match finding.severity {
        Severity::Error => crate::support::result::Diagnostic::new(code, message),
        Severity::Warning => crate::support::result::Diagnostic::warning(code, message),
    };
    if let Some(cause) = cause {
        out = out.cause(cause);
    }
    // A file with no position (`line == 0`, the reference's `file:-:-` form) keeps the file;
    // only a finding without any file loses it. `at()` does not validate the position.
    if let Some(file) = &finding.file {
        out = out.at(file.clone(), finding.line, finding.column);
    }
    out
}

/// The code text the public registry understands.
///
/// The terminal `BUILD.FAILED` summary is per-stage in this module, but the public registry's
/// row can only carry one stage — so an imports failure summary rides the imports family
/// (`BUILD.IMPORTS.FAILED`, same exit) and a compile failure keeps `BUILD.FAILED`.
fn public_code(finding: &BuildDiagnostic) -> String {
    match (&finding.code, finding.stage) {
        (Code::Failed, Stage::Imports) => "BUILD.IMPORTS.FAILED".to_string(),
        (Code::Failed, Stage::Resolve) => "BUILD.RESOLVE.FAILED".to_string(),
        (code, _) => code.text(),
    }
}

fn result_cause(cause: &Cause) -> crate::support::result::Cause {
    match cause.kind {
        CauseKind::Upstream => crate::support::result::Cause::upstream(cause.detail.as_str()),
        CauseKind::Io => crate::support::result::Cause::new(
            crate::support::result::CauseKind::Io,
            cause.detail.as_str(),
        ),
        CauseKind::Parse => crate::support::result::Cause::new(
            crate::support::result::CauseKind::Parse,
            cause.detail.as_str(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn an_arkts_code_keeps_its_upstream_number() {
        assert_eq!(
            Code::arkts("10605008").text(),
            "BUILD.ARKTS.10605008".to_string()
        );
        assert_eq!(Code::arkts("-").text(), "BUILD.ARKTS.FILE".to_string());
        assert_eq!(Code::arkts("").text(), "BUILD.ARKTS.FILE".to_string());
        assert_eq!(
            Code::arkts("ETS2BUNDLE").text(),
            "BUILD.ARKTS.FILE".to_string()
        );
    }

    #[test]
    fn a_record_maps_onto_the_public_diagnostic() {
        let finding = BuildDiagnostic::new(
            Code::arkts("10605008"),
            Severity::Error,
            Stage::Compile,
            Group::TypeCheck,
            "Use explicit types instead of \"any\"",
        )
        .at("ets/pages/Index.ets", 6, 20)
        .cause(Cause::upstream("10605008"));
        let mapped = result_diagnostic(&finding);
        assert_eq!(mapped.code().as_str(), "BUILD.ARKTS.10605008");
        assert_eq!(mapped.stage(), crate::support::result::Stage::Compile);
        assert_eq!(mapped.file(), Some("ets/pages/Index.ets"));
        assert_eq!((mapped.line(), mapped.column()), (6, 20));
        assert_eq!(mapped.message(), "Use explicit types instead of \"any\"");
        let cause = serde_json::to_value(&mapped).expect("diagnostic serialises")["cause"].clone();
        assert_eq!(cause["native_code"], "10605008");
    }

    #[test]
    fn a_warning_maps_as_a_warning() {
        let finding = BuildDiagnostic::new(
            Code::ArktsFaq,
            Severity::Warning,
            Stage::Compile,
            Group::TypeCheck,
            "For details about ArkTS syntax errors, see FAQs",
        );
        let mapped = result_diagnostic(&finding);
        assert_eq!(mapped.severity(), crate::support::result::Severity::Warning);
        assert_eq!(mapped.code().as_str(), "BUILD.ARKTS.FAQ");
    }

    #[test]
    fn the_failed_summary_rides_its_stage_family() {
        let compile = BuildDiagnostic::new(
            Code::Failed,
            Severity::Error,
            Stage::Compile,
            Group::Summary,
            "2 type error(s)",
        );
        assert_eq!(result_diagnostic(&compile).code().as_str(), "BUILD.FAILED");
        let imports = BuildDiagnostic::new(
            Code::Failed,
            Severity::Error,
            Stage::Imports,
            Group::Summary,
            "1 import error(s)",
        );
        let mapped = result_diagnostic(&imports);
        assert_eq!(mapped.code().as_str(), "BUILD.IMPORTS.FAILED");
        assert_eq!(mapped.stage(), crate::support::result::Stage::Imports);
        assert_eq!(mapped.code().exit().as_i32(), 5);
    }

    #[test]
    fn a_file_level_finding_keeps_its_file() {
        let finding = BuildDiagnostic::new(
            Code::arkts("10905231"),
            Severity::Error,
            Stage::Compile,
            Group::TypeCheck,
            "file-level finding",
        )
        .at("ets/pages/Index.ets", 0, 0);
        let mapped = result_diagnostic(&finding);
        assert_eq!(mapped.file(), Some("ets/pages/Index.ets"));
        assert_eq!((mapped.line(), mapped.column()), (0, 0));
    }

    #[test]
    fn a_positionless_record_stays_positionless() {
        let finding = BuildDiagnostic::new(
            Code::ImportsUnresolved,
            Severity::Error,
            Stage::Imports,
            Group::Import,
            "cannot resolve './side'",
        )
        .cause(Cause::parse("side-effect import without a position"));
        let mapped = result_diagnostic(&finding);
        assert_eq!(mapped.code().as_str(), "BUILD.IMPORTS.UNRESOLVED");
        assert_eq!(mapped.file(), None);
        assert_eq!(mapped.line(), 0);
        assert_eq!(mapped.stage(), crate::support::result::Stage::Imports);
    }

    #[test]
    fn a_resolve_code_keeps_its_family() {
        assert_eq!(Code::ConfigMissing.text(), "BUILD.CONFIG.MISSING");
        assert_eq!(Code::ConfigInvalid.text(), "BUILD.CONFIG.INVALID");
        assert_eq!(Code::ResolveDependency.text(), "BUILD.RESOLVE.DEPENDENCY");
    }

    #[test]
    fn a_toml_type_error_is_positioned_at_its_field() {
        #[derive(Debug, serde::Deserialize)]
        struct Root {
            app: App,
        }
        #[derive(Debug, serde::Deserialize)]
        struct App {
            bundle: String,
        }
        let valid: Root = toml::from_str("[app]\nbundle = \"x\"\n").expect("valid config");
        assert_eq!(valid.app.bundle, "x");
        let content = "[app]\nbundle = 123\n";
        let error = toml::from_str::<Root>(content).expect_err("integer is not a string");
        reset();
        record_toml_invalid(
            Path::new("hvolt.toml"),
            content,
            &error,
            error.message().to_string(),
        );
        let records = snapshot();
        let finding = records.last().expect("one resolve record");
        assert_eq!(finding.code, Code::ConfigInvalid);
        assert_eq!(finding.stage, Stage::Resolve);
        assert_eq!(finding.group, Group::Resolve);
        assert_eq!(finding.file.as_deref(), Some("hvolt.toml"));
        assert_eq!(finding.field.as_deref(), Some("app.bundle"));
        assert_eq!((finding.line, finding.column), (2, 10));
        assert_eq!(
            finding.cause.as_ref().map(|cause| cause.kind),
            Some(CauseKind::Parse)
        );
    }

    #[test]
    fn a_missing_config_is_recorded_as_missing() {
        let missing = std::env::temp_dir().join(format!(
            "hvolt-missing-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let error = std::fs::read_to_string(&missing).expect_err("path does not exist");
        reset();
        record_config_read_error(Path::new("hvolt.toml"), &error);
        let records = snapshot();
        let finding = records.last().expect("one resolve record");
        assert_eq!(finding.code, Code::ConfigMissing);
        assert_eq!(finding.stage, Stage::Resolve);
        assert_eq!(finding.file.as_deref(), Some("hvolt.toml"));
        assert_eq!(
            finding.cause.as_ref().map(|cause| cause.kind),
            Some(CauseKind::Io)
        );
    }

    #[test]
    fn a_dependency_failure_points_at_its_declaration() {
        let dir = std::env::temp_dir().join(format!(
            "hvolt-resolve-decl-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp project");
        std::fs::write(
            dir.join("hvolt.toml"),
            "[app]\nbundle = \"x\"\n\n[dependencies]\nfoo = { path = \"missing\" }\n",
        )
        .expect("config");
        reset();
        dependency_failure(
            &dir,
            "foo",
            Some("path"),
            "dependency 'foo' declared but no hvolt.toml".to_string(),
            Cause::io("no hvolt.toml"),
        );
        let records = snapshot();
        let finding = records.last().expect("one resolve record");
        assert_eq!(finding.code, Code::ResolveDependency);
        assert_eq!(finding.file.as_deref(), Some("hvolt.toml"));
        assert_eq!(finding.field.as_deref(), Some("dependencies.foo.path"));
        assert_eq!((finding.line, finding.column), (5, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_public_message_keeps_the_field_path() {
        let finding = BuildDiagnostic::new(
            Code::ConfigInvalid,
            Severity::Error,
            Stage::Resolve,
            Group::Resolve,
            "invalid type: integer `123`, expected a string",
        )
        .at("hvolt.toml", 11, 10)
        .at_field("app.bundle");
        let mapped = result_diagnostic(&finding);
        assert_eq!(mapped.file(), Some("hvolt.toml"));
        assert_eq!((mapped.line(), mapped.column()), (11, 10));
        assert_eq!(
            mapped.message(),
            "invalid type: integer `123`, expected a string (field: app.bundle)"
        );
    }

    #[test]
    fn resolve_codes_map_into_the_public_registry() {
        let config = BuildDiagnostic::new(
            Code::ConfigInvalid,
            Severity::Error,
            Stage::Resolve,
            Group::Resolve,
            "bad field",
        )
        .at_field("app.bundle");
        let mapped = result_diagnostic(&config);
        assert_eq!(mapped.code().as_str(), "BUILD.CONFIG.INVALID");
        assert_eq!(mapped.stage(), crate::support::result::Stage::Resolve);
        assert_eq!(mapped.code().exit().as_i32(), 4);
        let dependency = BuildDiagnostic::new(
            Code::ResolveDependency,
            Severity::Error,
            Stage::Resolve,
            Group::Resolve,
            "missing dependency",
        );
        assert_eq!(
            result_diagnostic(&dependency).code().as_str(),
            "BUILD.RESOLVE.DEPENDENCY"
        );
        let summary = BuildDiagnostic::new(
            Code::Failed,
            Severity::Error,
            Stage::Resolve,
            Group::Summary,
            "resolve failed",
        );
        assert_eq!(
            result_diagnostic(&summary).code().as_str(),
            "BUILD.RESOLVE.FAILED"
        );
    }

    #[test]
    fn a_summary_counts_only_its_own_errors() {
        reset();
        record(BuildDiagnostic::new(
            Code::arkts("10505001"),
            Severity::Error,
            Stage::Compile,
            Group::TypeCheck,
            "type",
        ));
        record(BuildDiagnostic::new(
            Code::arkts("10605008"),
            Severity::Warning,
            Stage::Compile,
            Group::TypeCheck,
            "warning",
        ));
        record(BuildDiagnostic::new(
            Code::ImportsUnresolved,
            Severity::Error,
            Stage::Imports,
            Group::Import,
            "import",
        ));
        assert_eq!(count(Group::TypeCheck), 1);
        assert_eq!(count(Group::Import), 1);
        assert_eq!(count(Group::Undefined), 0);
    }

    #[test]
    fn the_faq_condition_reads_the_rule_from_the_record() {
        reset();
        record(BuildDiagnostic::new(
            Code::arkts("10605008"),
            Severity::Error,
            Stage::Compile,
            Group::TypeCheck,
            "Use explicit types (arkts-no-any-unknown)",
        ));
        assert!(linter_seen());
        reset();
        record(BuildDiagnostic::new(
            Code::arkts("10605999"),
            Severity::Error,
            Stage::Compile,
            Group::TypeCheck,
            "no initializer",
        ));
        assert!(linter_seen());
    }

    /// The three fixtures this batch was measured against, run through the real product
    /// pipeline (not a mock): config, resources, import check, ArkTS checker and assembly.
    ///
    /// A machine without the SDK cannot run them; the test says so and returns instead of
    /// pretending the paths are covered. The batch report records the run on the build server.
    #[test]
    #[ignore = "runs three real builds; invoke with: cargo test -- --ignored build::diagnostics"]
    fn real_minimal_builds_record_structured_diagnostics() {
        if crate::sdk::manage::detect("").is_err() {
            eprintln!("skipping real-build regression: no SDK detected");
            return;
        }
        check_type_errors();
        check_undefined_name();
        check_unresolved_import();
    }

    /// The three resolve-stage fixtures: missing config, a field type error, and a dependency
    /// whose declared path has no `hvolt.toml`. Each runs the real product pipeline; the missing
    /// config and the type error stop before the SDK is needed, the dependency case needs it.
    #[test]
    #[ignore = "runs real builds; invoke with: cargo test -- --ignored build::diagnostics"]
    fn real_resolve_fixtures_record_structured_diagnostics() {
        if crate::sdk::manage::detect("").is_err() {
            eprintln!("skipping resolve build regression: no SDK detected");
            return;
        }
        check_missing_config();
        check_bad_field();
        check_missing_dependency();
    }

    fn check_missing_config() {
        let dir = std::env::temp_dir().join(format!(
            "hvolt-resolve-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("empty project");
        let records = run_project(&dir);
        let finding = records
            .iter()
            .find(|finding| finding.code == Code::ConfigMissing)
            .unwrap_or_else(|| panic!("no BUILD.CONFIG.MISSING in {records:#?}"));
        assert_eq!(finding.stage, Stage::Resolve);
        assert!(finding
            .file
            .as_deref()
            .is_some_and(|file| file.ends_with("hvolt.toml")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn check_bad_field() {
        let dir = copy_fixture_project("resolve-bad-field", "type-error");
        let path = dir.join("hvolt.toml");
        let text = std::fs::read_to_string(&path).expect("config");
        std::fs::write(
            &path,
            text.replace("bundle = \"com.example.demo\"", "bundle = 123"),
        )
        .expect("write config");
        let records = run_project(&dir);
        let finding = records
            .iter()
            .find(|finding| finding.code == Code::ConfigInvalid)
            .unwrap_or_else(|| panic!("no BUILD.CONFIG.INVALID in {records:#?}"));
        assert_eq!(finding.stage, Stage::Resolve);
        assert_eq!(finding.field.as_deref(), Some("app.bundle"));
        assert_eq!((finding.line, finding.column), (11, 10), "{finding:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn check_missing_dependency() {
        let dir = copy_fixture_project("resolve-missing-dep", "type-error");
        let path = dir.join("hvolt.toml");
        let text = std::fs::read_to_string(&path).expect("config");
        std::fs::write(
            &path,
            text.replace(
                "[dependencies]",
                "[dependencies]\nfoo = { path = \"missing\" }",
            ),
        )
        .expect("write config");
        let records = run_project(&dir);
        let finding = records
            .iter()
            .find(|finding| finding.code == Code::ResolveDependency)
            .unwrap_or_else(|| panic!("no BUILD.RESOLVE.DEPENDENCY in {records:#?}"));
        assert_eq!(finding.stage, Stage::Resolve);
        assert_eq!(finding.field.as_deref(), Some("dependencies.foo.path"));
        assert!(finding.line > 0 && finding.column == 1, "{finding:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn run_project(project: &Path) -> Vec<BuildDiagnostic> {
        reset();
        let outcome = crate::build::deps::pipeline::build_and_sign(project, None);
        assert!(
            outcome.is_err(),
            "{}: the fixture is a build failure, but the build succeeded",
            project.display()
        );
        snapshot()
    }

    fn copy_fixture_project(name: &str, fixture: &str) -> std::path::PathBuf {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(fixture)
            .join("project");
        let target = std::env::temp_dir().join(format!(
            "hvolt-resolve-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&target);
        copy_tree(&source, &target);
        let _ = std::fs::remove_dir_all(target.join("build"));
        target
    }

    fn check_type_errors() {
        let records = run_fixture("type-error");
        let findings: Vec<&BuildDiagnostic> = records
            .iter()
            .filter(|finding| finding.group == Group::TypeCheck)
            .collect();
        assert_eq!(findings.len(), 2, "{records:#?}");
        let assignable = findings[0];
        assert_eq!(assignable.code.text(), "BUILD.ARKTS.10505001");
        assert_eq!(assignable.severity, Severity::Error);
        assert_eq!(assignable.stage, Stage::Compile);
        assert_eq!(assignable.file.as_deref(), Some("ets/pages/Index.ets"));
        assert_eq!((assignable.line, assignable.column), (4, 11));
        assert_eq!(
            assignable.message,
            "Type 'string' is not assignable to type 'number'."
        );
        assert_eq!(assignable.cause, Some(Cause::upstream("10505001")));
        let any_rule = findings[1];
        assert_eq!(any_rule.code.text(), "BUILD.ARKTS.10605008");
        assert_eq!((any_rule.line, any_rule.column), (6, 20));
        assert!(records.iter().any(|finding| {
            finding.code == Code::ArktsFaq && finding.severity == Severity::Warning
        }));
        assert!(records
            .iter()
            .any(|finding| finding.code == Code::Failed && finding.stage == Stage::Compile));
    }

    fn check_undefined_name() {
        let records = run_fixture("undefined-identifier");
        let findings: Vec<&BuildDiagnostic> = records
            .iter()
            .filter(|finding| finding.group == Group::Undefined)
            .collect();
        assert_eq!(findings.len(), 1, "{records:#?}");
        let name = findings[0];
        assert_eq!(name.code.text(), "BUILD.ARKTS.10505001");
        assert_eq!(name.stage, Stage::Compile);
        assert_eq!(name.file.as_deref(), Some("ets/pages/Index.ets"));
        assert_eq!((name.line, name.column), (6, 12));
        assert_eq!(name.message, "Cannot find name 'notDeclaredAnywhere'.");
        assert!(records
            .iter()
            .any(|finding| finding.code == Code::Failed && finding.stage == Stage::Compile));
    }

    fn check_unresolved_import() {
        let records = run_fixture("import-unresolved-rollup");
        let findings: Vec<&BuildDiagnostic> = records
            .iter()
            .filter(|finding| finding.group == Group::Import)
            .collect();
        assert_eq!(findings.len(), 1, "{records:#?}");
        let import = findings[0];
        assert_eq!(import.code, Code::ImportsUnresolved);
        assert_eq!(import.stage, Stage::Imports);
        assert_eq!(import.file.as_deref(), Some("ets/pages/Index.ets"));
        assert!(import.message.contains("cannot resolve './side'"));
        assert!(records
            .iter()
            .any(|finding| finding.code == Code::Failed && finding.stage == Stage::Imports));
    }

    fn run_fixture(name: &str) -> Vec<BuildDiagnostic> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name)
            .join("project");
        assert!(
            source.is_dir(),
            "missing fixture project: {}",
            source.display()
        );
        let target = std::env::temp_dir().join(format!(
            "hvolt-build-diagnostics-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&target);
        copy_tree(&source, &target);
        let _ = std::fs::remove_dir_all(target.join("build"));
        reset();
        let outcome = crate::build::deps::pipeline::build_and_sign(&target, None);
        assert!(
            outcome.is_err(),
            "{name}: the fixture is a build failure, but the build succeeded"
        );
        let records = snapshot();
        let _ = std::fs::remove_dir_all(&target);
        records
    }

    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("create fixture copy");
        for entry in std::fs::read_dir(from).expect("read fixture") {
            let entry = entry.expect("fixture entry");
            let path = entry.path();
            let destination = to.join(entry.file_name());
            if path.is_dir() {
                copy_tree(&path, &destination);
            } else {
                std::fs::copy(&path, &destination).expect("copy fixture file");
            }
        }
    }
}
