// hap_pack: assemble a HAP or HSP from the build's intermediate outputs.
//
// Replaces `java -jar app_packing_tool.jar --mode hap|hsp`. The upstream source is
// `developtools_packing_tool` (gitee, master a3cffb04): `CompressEntrance.main` →
// `CompressVerify.commandVerify` → `Compressor.compressHap` / `compressHsp` →
// `compressHapModeForModule` / `compressHSPMode` → `compressFile`.
//
// Container semantics taken from that source, not from an unpacked reference package:
//
//   * entry order is the order of the `pathToFile` calls in `compressHapModeForModule`
//     (`module.json`, `resources.index`, `libs/`, `resources/`, `ets/`, `hnp/`, `rpcid.sc`,
//     `pack.info`, `pkgContextInfo.json`), and each directory's files are emitted before its
//     subdirectories are entered;
//   * every entry is STORED. The one exception is `libs/`, which upstream deflates when the
//     manifest's `module.compressNativeLibs` is true (`Utility.isCompressNativeLibs`, fed by
//     `ModuleJsonUtil.stageIsCompressNativeLibs`, default false). Deflate uses
//     `--compress-level` (`Utility.compressLevel`, default 1, accepted range 1-9);
//   * `*.json` outside `resources/rawfile` and `resources/resfile` is re-serialized compact by
//     `jsonSpecialProcess` (whitespace removed, string bytes preserved); a file that fails to
//     parse is stored byte-for-byte, which is upstream's fallback (`jsonSpecialProcess` returns
//     false and `compressFile` stores the raw file);
//   * `--force` decides whether an existing `--out-path` may be overwritten;
//   * invalid input answers with the upstream packing-tool code (`100xxxyyy`), never a silent
//     partial package: the caller sees a code, a description and the cause.
//
// Upstream flag → hvolt field, for the flags that name an input path:
//
//   | app_packing_tool        | here                                              |
//   |-------------------------|---------------------------------------------------|
//   | `--json-path`           | `PackInputs::module_json` (Stage `module.json`)   |
//   | `--resources-path`      | `PackInputs::resources_dir`                       |
//   | `--index-path`          | `PackInputs::resources_index`                     |
//   | `--lib-path`            | `PackInputs::lib_dir` / `lib_files`               |
//   | `--hnp-path`            | `PackInputs::hnp_dir` (hap mode only, as upstream)|
//   | `--rpcid-path`          | `PackInputs::rpcid_sc`                            |
//   | `--pack-info-path`      | `PackInputs::pack_info`                           |
//   | `--pkg-context-path`    | `PackInputs::pkg_context`                         |
//
// Flags this packer does not consume, with the upstream reason:
//
//   * `--pack-res-path` is app-mode only (`isVerifyValidInAppMode`); the app container is
//     `app_pack::pack`, which takes the card package as its `pack_res` argument (PKG-03).
//   * `--certificate-path` / `--signature-path` likewise belong to app mode and are written by
//     the signing pass, not the unsigned packer.
//   * `--entrycard-path` packs an `EntryCard/<module>/base/snapshot` tree; hvolt has no such
//     tree (its card artefact is `res_pack`'s `pack.res`).
//   * `--encrypt-path` / `--pac-json-path` are content-encryption and privacy-profile inputs;
//     neither is produced in this slice (named not-done in the pack command's header).
//   * `--assets-path`, `--js-path`, `--maple-so-path`, `--maple-so-dir`, `--ability-so-path`,
//     `--dex-path`, `--abc-path`, `--shell-apk-path`, `--jar-path`, `--txt-path`, `--file-path`
//     and `--dir-list` describe inputs hvolt's build layout never produces; its compiled
//     bytecode is the upstream `--ets-path` tree (`ets/`).
//   * FA (`config.json`) HAPs are not built by hvolt; a `config.json` `--json-path` is rejected
//     with the hap-mode argument code instead of being mis-packed as a Stage HAP.

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::CompressionMethod;

/// Upstream's default deflate level (`Utility.compressLevel = 1`).
pub const DEFAULT_COMPRESS_LEVEL: u8 = 1;

/// The container to build, mirroring `app_packing_tool --mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackMode {
    /// A Stage HAP (`--mode hap`).
    Hap,
    /// A shared package (`--mode hsp`).
    Hsp,
    /// The application container (`--mode app`); built by `app_pack`, not by this packer.
    App,
}

// The flag-facing entry points (`--mode`, `--force`, `--compress-level`) are consumed by the
// CLI's clap definitions in `support::cli`; that file is a serial resource shared with other
// batches, so the parse helpers below are reachable from tests now and from the flag surface
// when it lands. Keeping them here is what makes the parameter semantics upstream's.
#[allow(dead_code)]
impl PackMode {
    /// The flag value as `app_packing_tool` spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hap => "hap",
            Self::Hsp => "hsp",
            Self::App => "app",
        }
    }

    /// Parse `--mode`, rejecting anything the tool does not accept.
    pub fn parse(value: &str) -> Result<Self, PackError> {
        match value {
            "hap" => Ok(Self::Hap),
            "hsp" => Ok(Self::Hsp),
            "app" => Ok(Self::App),
            other => Err(PackError::new(
                PackErrorKind::CommandModeInvalid,
                format!("--mode {other} is invalid; the tool accepts hap, hsp or app."),
            )),
        }
    }

    /// The argument-invalid code for this mode (`CompressVerify` answers per mode).
    fn args_error(self) -> PackErrorKind {
        match self {
            Self::Hap => PackErrorKind::HapModeArgsInvalid,
            Self::Hsp => PackErrorKind::HspModeArgsInvalid,
            Self::App => PackErrorKind::AppModeArgsInvalid,
        }
    }

    /// The compression-failure code for this mode.
    fn compress_error(self) -> PackErrorKind {
        match self {
            Self::Hap => PackErrorKind::CompressHapFailed,
            Self::Hsp => PackErrorKind::CompressHspFailed,
            Self::App => PackErrorKind::CompressAppFailed,
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Hap => "hap",
            Self::Hsp => "hsp",
            Self::App => "app",
        }
    }
}

/// The structured codes `app_packing_tool` answers with (`PackingToolErrMsg`: `100` + type +
/// error). Keeping the number lets a caller or a report diff hvolt's verdict against the SDK
/// tool's without scraping prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackErrorKind {
    /// `COMMAND_PARSER_FAILED`
    CommandParserFailed,
    /// `COMMAND_VERIFY_FAILED`
    CommandVerifyFailed,
    /// `COMMAND_MODE_INVALID`
    CommandModeInvalid,
    /// `HAP_MODE_ARGS_INVALID`
    HapModeArgsInvalid,
    /// `HSP_MODE_ARGS_INVALID`
    HspModeArgsInvalid,
    /// `APP_MODE_ARGS_INVALID`
    AppModeArgsInvalid,
    /// `OUT_PATH_INVALID`
    OutPathInvalid,
    /// `FILE_NOT_EXIST`
    FileNotExist,
    /// `COMPRESS_HAP_FAILED`
    CompressHapFailed,
    /// `COMPRESS_HSP_FAILED`
    CompressHspFailed,
    /// `COMPRESS_APP_FAILED`
    CompressAppFailed,
    /// `COMPRESS_PROCESS_EXCEPTION`
    CompressProcessException,
    /// `IO_EXCEPTION`
    IoException,
    /// `CHECK_PKG_CONTEXT_FAILED`
    CheckPkgContextFailed,
}

impl PackErrorKind {
    /// The upstream packing-tool code, `100` + type code + error code.
    pub fn code(self) -> &'static str {
        match self {
            Self::CommandParserFailed => "10010002",
            Self::CommandVerifyFailed => "10010003",
            Self::CommandModeInvalid => "10011011",
            Self::HapModeArgsInvalid => "10011001",
            Self::HspModeArgsInvalid => "10011002",
            Self::AppModeArgsInvalid => "10011003",
            Self::OutPathInvalid => "10011018",
            Self::FileNotExist => "10014005",
            Self::CompressHapFailed => "10012002",
            Self::CompressHspFailed => "10012022",
            Self::CompressAppFailed => "10012015",
            Self::CompressProcessException => "10012009",
            Self::IoException => "10015001",
            Self::CheckPkgContextFailed => "10012052",
        }
    }

    /// The upstream description (`ErrorMsg.description`).
    pub fn description(self) -> &'static str {
        match self {
            Self::CommandParserFailed => "Command parser failed.",
            Self::CommandVerifyFailed => "Command verify failed.",
            Self::CommandModeInvalid => "Command verify mode is invalid.",
            Self::HapModeArgsInvalid => "Parse and check args invalid in hap mode.",
            Self::HspModeArgsInvalid => "Parse and check args invalid in hsp mode.",
            Self::AppModeArgsInvalid => "Parse and check args invalid in app mode.",
            Self::OutPathInvalid => "Invalid output path.",
            Self::FileNotExist => "Parse file not exist.",
            Self::CompressHapFailed => "Compress Stage hap failed.",
            Self::CompressHspFailed => "Compress Hsp failed.",
            Self::CompressAppFailed => "Compress app file failed.",
            Self::CompressProcessException => "Process compress exception.",
            Self::IoException => "IO exception.",
            Self::CheckPkgContextFailed => "Check pkg context failed.",
        }
    }
}

/// A packing failure carrying the upstream code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackError {
    kind: PackErrorKind,
    detail: String,
}

impl PackError {
    pub fn new(kind: PackErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// The upstream code, e.g. `10011001`.
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    pub fn kind(&self) -> PackErrorKind {
        self.kind
    }

    /// The cause (`ErrorMsg.cause`).
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for PackError {
    /// The upstream layout: `<code> <description>` then `Error Message: <cause>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}\nError Message: {}",
            self.kind.code(),
            self.kind.description(),
            self.detail
        )
    }
}

impl std::error::Error for PackError {}

/// The build layer and the CLI answer with `String`; the code stays in the text so no caller
/// silently loses it.
impl From<PackError> for String {
    fn from(error: PackError) -> Self {
        error.to_string()
    }
}

/// The packing options that are not paths, mirroring the flags of the same role.
#[derive(Clone, Copy, Debug)]
pub struct PackOptions {
    /// `--mode`
    pub mode: PackMode,
    /// `--force`: overwrite an existing output file.
    pub force: bool,
    /// `--compress-level`: deflate level for the entries that are deflated (1-9).
    pub compress_level: u8,
}

impl Default for PackOptions {
    /// Upstream defaults: hap mode, refuse to overwrite, deflate level 1.
    fn default() -> Self {
        Self {
            mode: PackMode::Hap,
            force: false,
            compress_level: DEFAULT_COMPRESS_LEVEL,
        }
    }
}

impl PackOptions {
    /// The settings the build pipeline uses: it names every output file itself and rewrites it
    /// on every build, which is what `--force true` expresses.
    pub fn build() -> Self {
        Self {
            force: true,
            ..Self::default()
        }
    }

    pub fn for_mode(mut self, mode: PackMode) -> Self {
        self.mode = mode;
        self
    }

    #[allow(dead_code)]
    pub fn with_force(mut self, force: bool) -> Self {
        self.force = force;
        self
    }

    /// Set the deflate level with the upstream range check.
    #[allow(dead_code)]
    pub fn with_compress_level(mut self, level: u8) -> Result<Self, PackError> {
        if !(1..=9).contains(&level) {
            return Err(invalid_compress_level());
        }
        self.compress_level = level;
        Ok(self)
    }
}

#[allow(dead_code)]
fn invalid_compress_level() -> PackError {
    PackError::new(
        PackErrorKind::CommandParserFailed,
        "--compress-level value not number between 1-9.",
    )
}

/// Parse a `--compress-level` value exactly as `CommandParser` does: an integer in 1-9.
#[allow(dead_code)]
pub fn parse_compress_level(value: &str) -> Result<u8, PackError> {
    value
        .parse::<u8>()
        .ok()
        .filter(|level| (1..=9).contains(level))
        .ok_or_else(invalid_compress_level)
}

/// Parse a `--force` value exactly as `CompressVerify.commandVerify` does: `true` or `false`.
///
/// The default when the flag is absent is `false` (`Utility.forceRewrite = "false"`).
#[allow(dead_code)]
pub fn parse_force(value: &str) -> Result<bool, PackError> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(PackError::new(
            PackErrorKind::CommandVerifyFailed,
            "If the --force parameter is configured, the value must be either 'true' or 'false'.",
        )),
    }
}

/// Where each part of the package comes from, mirroring `app_packing_tool.jar`'s flags.
pub struct PackInputs {
    /// `--json-path`: the processed `module.json`.
    pub module_json: PathBuf,
    /// `--index-path`: compiled resource index. Optional, like every part but `--json-path`
    /// and `--out-path`: a package without resources simply carries no `resources.index`.
    pub resources_index: Option<PathBuf>,
    /// `--resources-path`: compiled resource tree.
    pub resources_dir: Option<PathBuf>,
    /// `--lib-path`: stripped native libraries (`<abi>/*.so`, no `libs/` level).
    pub lib_dir: Option<PathBuf>,
    /// `--ets-path`: compiled bytecode directory; its files land under `ets/` in the archive.
    pub modules_dir: Option<PathBuf>,
    /// `--pack-info-path`.
    pub pack_info: Option<PathBuf>,
    /// `--pkg-context-path`.
    pub pkg_context: Option<PathBuf>,
    /// `--pkg-sdk-info-path`: `pkgSdkInfo.json`, the HAR dependency summary of the build
    /// product (module names and versions).
    ///
    /// Upstream packs it at the archive root, in hap and hsp mode alike: `Compressor` adds it
    /// right after `--pkg-context-path`, and `compressFile` keeps `pkgSdkInfo.json` out of the
    /// JSON-stored rule while passing `isCompression=false`, so the file is stored, not
    /// deflated. The validators (`HapValidator`/`HspValidator.isValidPkgSdkInfoFile`) require a
    /// file whose name is exactly `pkgSdkInfo.json`.
    pub pkg_sdk_info: Option<PathBuf>,
    /// `--hnp-path`: the directory whose contents land under `hnp/` in the archive. The
    /// reference build's layout is `hnp/<abi>/<package>.hnp`, and `module.json`'s
    /// `hnpPackages` names each package relative to the ABI. Upstream packs it in hap mode
    /// only; `PackMode::Hsp` ignores it (`compressHSPMode` has no hnp step).
    pub hnp_dir: Option<PathBuf>,
    /// `--rpcid-path`: rpcid.sc, packed only when the file exists.
    pub rpcid_sc: Option<PathBuf>,
    /// The native libraries *this* build produced, when the caller knows them.
    ///
    /// `None` walks `lib_dir` (the CLI path, and every build that has no per-package native
    /// step). A multi-package build sets the list: the output directory is reused between
    /// builds, so a `.so` left by an earlier build must not be packed into a package that no
    /// longer produces it (`.scratch/multi-module/truth/entry/contents.txt` has no `libs/`).
    pub lib_files: Option<Vec<PathBuf>>,
}

/// Derive the part locations from an `hvolt assemble-hap` output directory.
///
/// Layout: `module.json`, `resources.index`, `resources/`, `pack.info`,
/// `pkgContextInfo.json` at the root; abilities' bytecode and native libs are
/// filled by the compile and native tasks when they land.
pub fn inputs_from_hvolt_out(hvolt_out: &Path) -> PackInputs {
    PackInputs {
        module_json: hvolt_out.join("module.json"),
        resources_index: Some(hvolt_out.join("resources.index")),
        resources_dir: Some(hvolt_out.join("resources")),
        lib_dir: Some(hvolt_out.join("libs")),
        modules_dir: Some(hvolt_out.join("ets")),
        pack_info: Some(hvolt_out.join("pack.info")),
        pkg_context: Some(hvolt_out.join("pkgContextInfo.json")),
        pkg_sdk_info: {
            let p = hvolt_out.join("pkgSdkInfo.json");
            if p.exists() {
                Some(p)
            } else {
                None
            }
        },
        lib_files: None,
        hnp_dir: None,
        rpcid_sc: {
            let p = hvolt_out.join("rpcid.sc");
            if p.exists() {
                Some(p)
            } else {
                None
            }
        },
    }
}

/// Build one package with the build pipeline's settings.
///
/// This keeps the previous `pack` contract for the callers outside the `pack` command (the
/// `pack-hap` stage and the build pipeline): they always rewrite their own output, so the
/// compatibility default is `--force true`, hap mode and deflate level 1.
pub fn pack(inputs: &PackInputs, out: &Path) -> Result<(), String> {
    pack_with(
        inputs,
        out,
        &PackOptions::build().for_mode(mode_for_out(out)),
    )
    .map_err(String::from)
}

/// The mode the compatibility wrapper infers from the output name, so the build pipeline's
/// `pack(&inputs, "build/<module>-unsigned.hsp")` is validated as an hsp and its
/// `...-unsigned.hap` as a hap without the pipeline having to name a mode.
fn mode_for_out(out: &Path) -> PackMode {
    let name = out
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.ends_with(".hsp") {
        PackMode::Hsp
    } else {
        PackMode::Hap
    }
}

/// Build one HAP/HSP at `out` with explicit `--mode` / `--force` / `--compress-level`.
///
/// The structured `PackError` carries the upstream `100xxxxx` code; the compatibility `pack`
/// above converts it to `String` through `Display`, so the code stays in the text a caller
/// prints (`"10011001 Parse and check args invalid in hap mode.\nError Message: ..."`).
pub fn pack_with(inputs: &PackInputs, out: &Path, options: &PackOptions) -> Result<(), PackError> {
    let mode = options.mode;
    if mode == PackMode::App {
        // The app container consumes built packages, not build intermediates; its packer is
        // `app_pack::pack` (the same upstream `--mode app`). Refuse instead of writing a
        // half-app that looks like one package.
        return Err(PackError::new(
            PackErrorKind::CommandModeInvalid,
            "--mode app assembles built hap/hsp files into the application container \
             (`app_pack::pack`); this packer builds one hap or hsp.",
        ));
    }

    // `isValidPkgSdkInfoFile`: the file must exist and be named exactly `pkgSdkInfo.json`;
    // upstream answers the mode's argument code, not a generic I/O error.
    if let Some(sdk_info) = &inputs.pkg_sdk_info {
        // `Constants.FILE_PKG_SDK_INFO_JSON.equals(fileName)` is case sensitive.
        let name = sdk_info
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if !sdk_info.is_file() || name != "pkgSdkInfo.json" {
            return Err(PackError::new(
                mode.args_error(),
                "--pkg-sdk-info-path must be the pkgSdkInfo.json file.",
            ));
        }
    }

    verify_out_path(out, mode, options.force)?;

    let manifest = read_manifest(&inputs.module_json, mode)?;
    let manifest_module = manifest
        .get("module")
        .and_then(serde_json::Value::as_object);
    if mode == PackMode::Hsp {
        // `compressHsp`: a shared package's manifest must declare it shared.
        let module_type = manifest_module
            .and_then(|module| module.get("type"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if module_type != "shared" {
            return Err(PackError::new(
                PackErrorKind::CompressHspFailed,
                "Module type must be shared.",
            ));
        }
    }
    let compress_native_libs = manifest_module
        .and_then(|module| module.get("compressNativeLibs"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let entries = collect_entries(inputs, mode)?;
    check_entries(&entries)?;

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            PackError::new(
                PackErrorKind::IoException,
                format!("create {}: {e}", parent.display()),
            )
        })?;
    }
    let result = write_archive(&entries, out, options.compress_level, compress_native_libs);
    if result.is_err() {
        // Upstream deletes the output file when compression fails (`defaultProcess`); a
        // caller must never find a truncated package where a build failed.
        let _ = std::fs::remove_file(out);
    }
    result
}

fn verify_out_path(out: &Path, mode: PackMode, force: bool) -> Result<(), PackError> {
    if out.exists() && !force {
        return Err(PackError::new(
            PackErrorKind::OutPathInvalid,
            "--out-path file already existed.",
        ));
    }
    let name = out
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let suffix = format!(".{}", mode.suffix());
    if !name.ends_with(&suffix) {
        return Err(PackError::new(
            PackErrorKind::OutPathInvalid,
            format!("--out-path must end with {suffix}."),
        ));
    }
    Ok(())
}

/// Read and parse `--json-path`.
///
/// Upstream requires the Stage `module.json` (or the FA `config.json`, which hvolt does not
/// build); a wrong or missing file is the mode's argument code, a parse failure is the mode's
/// compression code.
fn read_manifest(path: &Path, mode: PackMode) -> Result<serde_json::Value, PackError> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !path.is_file() || name != "module.json" {
        return Err(PackError::new(
            mode.args_error(),
            "--json-path must be the module.json file.",
        ));
    }
    let body = std::fs::read(path).map_err(|e| {
        PackError::new(
            PackErrorKind::IoException,
            format!("read {}: {e}", path.display()),
        )
    })?;
    serde_json::from_slice(&body).map_err(|e| {
        PackError::new(
            mode.compress_error(),
            format!("{} is not valid JSON: {e}", path.display()),
        )
    })
}

/// The entries in upstream's `pathToFile` order, with the archive name each one takes.
fn collect_entries(
    inputs: &PackInputs,
    mode: PackMode,
) -> Result<Vec<(String, PathBuf)>, PackError> {
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    entries.push(("module.json".into(), inputs.module_json.clone()));
    if let Some(index) = &inputs.resources_index {
        if !index.is_file() {
            return Err(PackError::new(
                mode.args_error(),
                "--index-path must be the resources.index file.",
            ));
        }
        entries.push(("resources.index".into(), index.clone()));
    }

    if let Some(files) = &inputs.lib_files {
        let root = inputs.lib_dir.as_deref();
        for path in files {
            let rel = root
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            entries.push((format!("libs/{rel}"), path.clone()));
        }
    } else if let Some(lib_dir) = &inputs.lib_dir {
        collect_files(lib_dir, "libs/", &mut entries)?;
    }

    if let Some(resources_dir) = &inputs.resources_dir {
        if !resources_dir.is_dir() {
            return Err(PackError::new(
                mode.args_error(),
                "--resources-path is invalid.",
            ));
        }
        collect_files(resources_dir, "resources/", &mut entries)?;
    }
    if let Some(modules_dir) = &inputs.modules_dir {
        collect_files(modules_dir, "ets/", &mut entries)?;
    }

    // Upstream's `compressHSPMode` has no `--hnp-path` step: an hsp never carries one.
    if mode == PackMode::Hap {
        if let Some(hnp_dir) = &inputs.hnp_dir {
            if !hnp_dir.is_dir() {
                return Err(PackError::new(mode.args_error(), "--hnp-path is invalid."));
            }
            collect_files(hnp_dir, "hnp/", &mut entries)?;
        }
    }

    if let Some(rpcid) = &inputs.rpcid_sc {
        entries.push(("rpcid.sc".into(), rpcid.clone()));
    }
    if let Some(pack_info) = &inputs.pack_info {
        entries.push(("pack.info".into(), pack_info.clone()));
    }
    if let Some(pkg_context) = &inputs.pkg_context {
        entries.push(("pkgContextInfo.json".into(), pkg_context.clone()));
    }
    if let Some(sdk_info) = &inputs.pkg_sdk_info {
        entries.push(("pkgSdkInfo.json".into(), sdk_info.clone()));
    }
    Ok(entries)
}

/// Name every missing part with its upstream flag before a single byte is written.
fn check_entries(entries: &[(String, PathBuf)]) -> Result<(), PackError> {
    for (name, path) in entries {
        if path.is_file() {
            continue;
        }
        let error = match name.as_str() {
            "pack.info" => PackError::new(
                PackErrorKind::FileNotExist,
                format!(
                    "The --pack-info-path file does not exist: {}",
                    path.display()
                ),
            ),
            "pkgContextInfo.json" => PackError::new(
                PackErrorKind::CheckPkgContextFailed,
                "no have pkgContextInfo.json file.".to_string(),
            ),
            _ => PackError::new(
                PackErrorKind::FileNotExist,
                format!("required package part missing: {name} ({})", path.display()),
            ),
        };
        return Err(error);
    }
    Ok(())
}

/// Collect `dir`'s files under `prefix`, depth first, in name order.
///
/// Upstream walks `File.listFiles()`, whose order the JVM does not specify; sorting here keeps
/// hvolt's archive stable across machines and runs while the (name-sorted) entry set is the
/// same one the tool produces.
fn collect_files(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), PackError> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    let read = std::fs::read_dir(dir).map_err(|e| {
        PackError::new(
            PackErrorKind::IoException,
            format!("read {}: {e}", dir.display()),
        )
    })?;
    for entry in read {
        entries.push(
            entry
                .map_err(|e| {
                    PackError::new(
                        PackErrorKind::IoException,
                        format!("read {}: {e}", dir.display()),
                    )
                })?
                .path(),
        );
    }
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let entry = format!("{prefix}{name}");
        if path.is_dir() {
            collect_files(&path, &format!("{entry}/"), out)?;
        } else {
            out.push((entry, path));
        }
    }
    Ok(())
}

/// Strip whitespace from JSON text, leaving string contents untouched.
///
/// `jsonSpecialProcess` re-serializes each JSON file through fastjson, which removes the same
/// insignificant whitespace; the bytes inside strings are preserved. hvolt keeps the original
/// escape spelling and number text instead of fastjson's normalization, which is a byte-level
/// difference only (the parsed value is identical), and a file that fails to parse is stored
/// raw exactly as upstream's fallback does.
fn minify_json(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    let mut in_string = false;
    let mut escaped = false;
    for &byte in body {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                out.push(byte);
            }
            b' ' | b'\t' | b'\r' | b'\n' => {}
            _ => out.push(byte),
        }
    }
    out
}

/// The compact bytes for a JSON entry, or `None` when upstream's fallback applies (the file
/// does not parse, so it is stored byte for byte).
fn compact_json(body: &[u8]) -> Option<Vec<u8>> {
    serde_json::from_slice::<serde_json::Value>(body).ok()?;
    Some(minify_json(body))
}

/// Whether an entry goes through `jsonSpecialProcess`.
///
/// Upstream skips `resources/rawfile` and `resources/resfile` whole trees (their JSON is data,
/// not configuration) and the app-level `encrypt.json`/`pac.json`; everything else ending in
/// `.json` is compacted.
fn minifies_json(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".json")
        && !lower.contains("resources/rawfile")
        && !lower.contains("resources/resfile")
        && lower != "encrypt.json"
        && lower != "pac.json"
}

/// What `compressFile` does with one entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompressionPlan {
    Stored,
    Deflated(u8),
}

fn compression_plan(name: &str, compress_native_libs: bool, level: u8) -> CompressionPlan {
    if compress_native_libs && name.starts_with("libs/") {
        CompressionPlan::Deflated(level)
    } else {
        CompressionPlan::Stored
    }
}

fn entry_options(name: &str, plan: CompressionPlan) -> SimpleFileOptions {
    // `ets/modules.abc` and the native libraries are memory-mapped by the runtime, which needs
    // their data to start on a page boundary — reference packages pad the local header for
    // exactly that. Upstream has no alignment step; everything else only needs 4-byte
    // alignment.
    let aligned = if name.starts_with("ets/")
        || name.starts_with("libs/")
        || name == "module.json"
        || name == "resources.index"
    {
        4096
    } else {
        4
    };
    let options = SimpleFileOptions::default()
        .unix_permissions(0o644)
        .with_alignment(aligned);
    match plan {
        CompressionPlan::Stored => options.compression_method(CompressionMethod::Stored),
        CompressionPlan::Deflated(level) => options
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(i64::from(level))),
    }
}

fn write_archive(
    entries: &[(String, PathBuf)],
    out: &Path,
    compress_level: u8,
    compress_native_libs: bool,
) -> Result<(), PackError> {
    let file = std::fs::File::create(out).map_err(|e| {
        PackError::new(
            PackErrorKind::IoException,
            format!("create {}: {e}", out.display()),
        )
    })?;
    let mut writer = zip::ZipWriter::new(file);
    for (name, path) in entries {
        let mut body = std::fs::read(path).map_err(|e| {
            PackError::new(
                PackErrorKind::IoException,
                format!("read {}: {e}", path.display()),
            )
        })?;
        if minifies_json(name) {
            if let Some(compact) = compact_json(&body) {
                body = compact;
            }
        }
        let plan = compression_plan(name, compress_native_libs, compress_level);
        writer
            .start_file(name.as_str(), entry_options(name, plan))
            .map_err(|e| {
                PackError::new(
                    PackErrorKind::CompressProcessException,
                    format!("zip entry {name}: {e}"),
                )
            })?;
        writer.write_all(&body).map_err(|e| {
            PackError::new(
                PackErrorKind::CompressProcessException,
                format!("write {name}: {e}"),
            )
        })?;
    }
    writer.finish().map_err(|e| {
        PackError::new(
            PackErrorKind::CompressProcessException,
            format!("finish {}: {e}", out.display()),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A self-deleting directory under `TMPDIR` for one test's fixture tree.
    struct TempTree {
        root: PathBuf,
    }

    impl TempTree {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("hvolt-hap-pack-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("create test tree");
            Self { root }
        }

        fn file(&self, rel: &str, body: &[u8]) -> PathBuf {
            let path = self.root.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent");
            }
            std::fs::write(&path, body).expect("write fixture");
            path
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.root.join(rel);
            std::fs::create_dir_all(&path).expect("create dir");
            path
        }

        fn out(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const MODULE_JSON: &[u8] = br#"{"app":{"bundleName":"com.example.native_demo"},"module":{"name":"entry","type":"entry"}}"#;
    const SHARED_JSON: &[u8] = br#"{"app":{"bundleName":"com.example.native_demo"},"module":{"name":"shared","type":"shared"}}"#;
    const COMPRESSED_JSON: &[u8] = br#"{"app":{"bundleName":"com.example.native_demo"},"module":{"name":"entry","type":"entry","compressNativeLibs":true}}"#;

    /// One complete HAP fixture tree; `manifest` picks the module.json body.
    fn inputs(tree: &TempTree, manifest: &[u8]) -> PackInputs {
        let module_json = tree.file("module.json", manifest);
        let resources_index = tree.file("resources.index", b"index");
        let resources = tree.dir("resources");
        tree.file(
            "resources/base/element/string.json",
            br#"{ "string": [ { "name": "app_name", "value": "demo" } ] }"#,
        );
        tree.file("resources/base/media/icon.png", &[0x89, b'P', b'N', b'G']);
        tree.file("resources/rawfile/data.json", br#"{ "answer": 42 }"#);
        let libs = tree.dir("libs").join("arm64-v8a");
        std::fs::create_dir_all(&libs).expect("libs");
        std::fs::write(libs.join("libentry.so"), b"\x7fELF").expect("so");
        let ets = tree.dir("ets");
        std::fs::write(ets.join("modules.abc"), b"abc").expect("abc");
        let hnp = tree.dir("hnp").join("arm64-v8a");
        std::fs::create_dir_all(&hnp).expect("hnp");
        std::fs::write(hnp.join("demo.hnp"), b"hnp").expect("hnp file");
        let pack_info = tree.file("pack.info", b"{}");
        let pkg_context = tree.file("pkgContextInfo.json", b"{}");
        let rpcid = tree.file("rpcid.sc", b"rpcid");
        PackInputs {
            module_json,
            resources_index: Some(resources_index),
            resources_dir: Some(resources),
            lib_dir: Some(tree.root.join("libs")),
            modules_dir: Some(tree.root.join("ets")),
            pack_info: Some(pack_info),
            pkg_context: Some(pkg_context),
            hnp_dir: Some(tree.root.join("hnp")),
            rpcid_sc: Some(rpcid),
            pkg_sdk_info: None,
            lib_files: None,
        }
    }

    fn read_entries(path: &Path) -> Vec<(String, CompressionMethod, Vec<u8>)> {
        let mut archive =
            zip::ZipArchive::new(std::fs::File::open(path).expect("open hap")).expect("read hap");
        let mut out = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("entry");
            let name = entry.name().to_string();
            let method = entry.compression();
            let mut body = Vec::new();
            entry.read_to_end(&mut body).expect("read entry");
            out.push((name, method, body));
        }
        out
    }

    fn entry<'a>(
        entries: &'a [(String, CompressionMethod, Vec<u8>)],
        name: &str,
    ) -> &'a (String, CompressionMethod, Vec<u8>) {
        entries
            .iter()
            .find(|entry| entry.0 == name)
            .unwrap_or_else(|| {
                panic!(
                    "entry {name} missing: {:?}",
                    entries.iter().map(|e| &e.0).collect::<Vec<_>>()
                )
            })
    }

    /// Whitespace is dropped outside strings and preserved inside them.
    #[test]
    fn minify_json_keeps_string_contents() {
        let body = br#"{
  "a": "x y",
  "b": [ 1, 2 ]
}"#;
        let out = String::from_utf8(minify_json(body)).unwrap();
        assert_eq!(out, r#"{"a":"x y","b":[1,2]}"#);
    }

    /// Escaped quotes must not end the string early.
    #[test]
    fn minify_json_handles_escaped_quotes() {
        let body = br#"{ "a": "he said \"hi\"", "b": 1 }"#;
        let out = String::from_utf8(minify_json(body)).unwrap();
        assert_eq!(out, r#"{"a":"he said \"hi\"","b":1}"#);
    }

    #[test]
    fn mode_parses_the_upstream_values_and_rejects_others() {
        assert_eq!(PackMode::parse("hap"), Ok(PackMode::Hap));
        assert_eq!(PackMode::parse("hsp"), Ok(PackMode::Hsp));
        assert_eq!(PackMode::parse("app"), Ok(PackMode::App));
        let error = PackMode::parse("har").unwrap_err();
        assert_eq!(error.code(), "10011011");
        assert_eq!(error.kind(), PackErrorKind::CommandModeInvalid);
    }

    #[test]
    fn compress_level_accepts_one_to_nine_and_rejects_the_rest() {
        assert_eq!(parse_compress_level("1"), Ok(1));
        assert_eq!(parse_compress_level("9"), Ok(9));
        for bad in ["0", "10", "-1", "fast", ""] {
            let error = parse_compress_level(bad).unwrap_err();
            assert_eq!(error.code(), "10010002", "{bad}");
            assert!(error.detail().contains("between 1-9"), "{bad}");
        }
        assert!(PackOptions::default().with_compress_level(0).is_err());
        assert_eq!(
            PackOptions::default()
                .with_compress_level(9)
                .unwrap()
                .compress_level,
            9
        );
    }

    #[test]
    fn force_parses_like_the_upstream_command_verify() {
        assert_eq!(parse_force("true"), Ok(true));
        assert_eq!(parse_force("false"), Ok(false));
        for bad in ["True", "1", "yes", ""] {
            let error = parse_force(bad).unwrap_err();
            assert_eq!(error.code(), "10010003", "{bad}");
            assert!(error.detail().contains("either 'true' or 'false'"), "{bad}");
        }
    }

    #[test]
    fn the_default_level_is_upstreams_one() {
        assert_eq!(DEFAULT_COMPRESS_LEVEL, 1);
        assert_eq!(PackOptions::default().compress_level, 1);
        assert!(
            !PackOptions::default().force,
            "upstream refuses to overwrite by default"
        );
        assert!(
            PackOptions::build().force,
            "the build names its own output and rewrites it"
        );
    }

    #[test]
    fn force_decides_whether_an_existing_out_path_is_overwritten() {
        let tree = TempTree::new("force");
        let inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.hap");
        std::fs::write(&out, b"old").unwrap();

        let error = pack_with(&inputs, &out, &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10011018");
        assert!(error.detail().contains("already existed"), "{error}");

        pack_with(&inputs, &out, &PackOptions::default().with_force(true))
            .expect("force overwrite");
        assert_ne!(std::fs::read(&out).unwrap(), b"old");
    }

    #[test]
    fn the_out_suffix_must_match_the_mode() {
        let tree = TempTree::new("suffix");
        let hap_inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.zip");
        let error = pack_with(&hap_inputs, &out, &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10011018");
        assert!(error.detail().contains(".hap"), "{error}");

        let mut shared_inputs = inputs(&tree, SHARED_JSON);
        shared_inputs.module_json = tree.file("shared/module.json", SHARED_JSON);
        let out = tree.out("shared.zip");
        let error = pack_with(
            &shared_inputs,
            &out,
            &PackOptions::default().for_mode(PackMode::Hsp),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10011018");
        assert!(error.detail().contains(".hsp"), "{error}");
    }

    #[test]
    fn a_hap_lists_the_upstream_entry_order() {
        let tree = TempTree::new("order");
        let inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.hap");
        pack_with(&inputs, &out, &PackOptions::default()).expect("pack");
        let names: Vec<String> = read_entries(&out).into_iter().map(|e| e.0).collect();
        assert_eq!(
            names,
            vec![
                "module.json".to_string(),
                "resources.index".to_string(),
                "libs/arm64-v8a/libentry.so".to_string(),
                "resources/base/element/string.json".to_string(),
                "resources/base/media/icon.png".to_string(),
                "resources/rawfile/data.json".to_string(),
                "ets/modules.abc".to_string(),
                "hnp/arm64-v8a/demo.hnp".to_string(),
                "rpcid.sc".to_string(),
                "pack.info".to_string(),
                "pkgContextInfo.json".to_string(),
            ]
        );
    }

    #[test]
    fn every_hap_entry_is_stored() {
        let tree = TempTree::new("stored");
        let inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.hap");
        pack_with(&inputs, &out, &PackOptions::default()).expect("pack");
        for (name, method, _) in read_entries(&out) {
            assert_eq!(method, CompressionMethod::Stored, "{name} should be stored");
        }
    }

    #[test]
    fn resources_and_abc_stay_stored_when_native_libs_are_deflated() {
        let tree = TempTree::new("native-compression");
        let inputs = inputs(&tree, COMPRESSED_JSON);
        let out = tree.out("entry.hap");
        pack_with(&inputs, &out, &PackOptions::default()).expect("pack");
        let entries = read_entries(&out);
        assert_eq!(
            entry(&entries, "libs/arm64-v8a/libentry.so").1,
            CompressionMethod::Deflated
        );
        assert_eq!(
            entry(&entries, "resources/base/media/icon.png").1,
            CompressionMethod::Stored
        );
        assert_eq!(
            entry(&entries, "ets/modules.abc").1,
            CompressionMethod::Stored
        );
        assert_eq!(
            entry(&entries, "resources/base/element/string.json").1,
            CompressionMethod::Stored
        );
    }

    #[test]
    fn compression_plan_matches_upstreams_compress_file() {
        assert_eq!(
            compression_plan("ets/modules.abc", false, 1),
            CompressionPlan::Stored
        );
        assert_eq!(
            compression_plan("resources/base/media/icon.png", true, 1),
            CompressionPlan::Stored
        );
        assert_eq!(
            compression_plan("module.json", true, 1),
            CompressionPlan::Stored
        );
        assert_eq!(
            compression_plan("libs/arm64-v8a/libentry.so", false, 1),
            CompressionPlan::Stored
        );
        assert_eq!(
            compression_plan("libs/arm64-v8a/libentry.so", true, 7),
            CompressionPlan::Deflated(7)
        );
    }

    #[test]
    fn resource_json_is_compacted_but_rawfile_json_is_not() {
        let tree = TempTree::new("json");
        let inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.hap");
        pack_with(&inputs, &out, &PackOptions::default()).expect("pack");
        let entries = read_entries(&out);
        assert_eq!(
            entry(&entries, "resources/base/element/string.json").2,
            br#"{"string":[{"name":"app_name","value":"demo"}]}"#.to_vec()
        );
        assert_eq!(
            entry(&entries, "resources/rawfile/data.json").2,
            br#"{ "answer": 42 }"#.to_vec(),
            "rawfile is runtime data; upstream skips it"
        );
        assert_eq!(entry(&entries, "module.json").2, MODULE_JSON.to_vec());
    }

    #[test]
    fn invalid_json_is_stored_byte_for_byte_like_upstreams_fallback() {
        let tree = TempTree::new("bad-json");
        let inputs = inputs(&tree, MODULE_JSON);
        tree.file("resources/base/element/bad.json", br#"{ "a": }"#);
        let out = tree.out("entry.hap");
        pack_with(&inputs, &out, &PackOptions::default()).expect("pack");
        let entries = read_entries(&out);
        assert_eq!(
            entry(&entries, "resources/base/element/bad.json").2,
            br#"{ "a": }"#.to_vec()
        );
    }

    #[test]
    fn hsp_mode_requires_a_shared_manifest_and_ignores_hnp() {
        let tree = TempTree::new("hsp");
        let mut shared_inputs = inputs(&tree, SHARED_JSON);
        shared_inputs.module_json = tree.file("shared/module.json", SHARED_JSON);
        let out = tree.out("shared.hsp");
        pack_with(
            &shared_inputs,
            &out,
            &PackOptions::default().for_mode(PackMode::Hsp),
        )
        .expect("pack hsp");
        let names: Vec<String> = read_entries(&out).into_iter().map(|e| e.0).collect();
        assert!(names.contains(&"module.json".to_string()));
        assert!(
            !names.iter().any(|name| name.starts_with("hnp/")),
            "{names:?}"
        );

        let mut entry_inputs = inputs(&tree, MODULE_JSON);
        entry_inputs.module_json = tree.file("not-shared/module.json", MODULE_JSON);
        let error = pack_with(
            &entry_inputs,
            &tree.out("bad.hsp"),
            &PackOptions::default().for_mode(PackMode::Hsp),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10012022");
        assert!(error.detail().contains("shared"), "{error}");
    }

    #[test]
    fn missing_parts_answer_with_their_upstream_codes() {
        let tree = TempTree::new("missing");
        let base = inputs(&tree, MODULE_JSON);

        let mut without_json = PackInputs {
            module_json: tree.root.join("absent/module.json"),
            resources_index: base.resources_index.clone(),
            resources_dir: base.resources_dir.clone(),
            lib_dir: base.lib_dir.clone(),
            modules_dir: base.modules_dir.clone(),
            pack_info: base.pack_info.clone(),
            pkg_context: base.pkg_context.clone(),
            pkg_sdk_info: None,
            hnp_dir: None,
            rpcid_sc: None,
            lib_files: None,
        };
        let error =
            pack_with(&without_json, &tree.out("a.hap"), &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10011001");
        assert!(error.detail().contains("--json-path"), "{error}");

        without_json.module_json = base.module_json.clone();
        without_json.pkg_context = Some(tree.root.join("absent/pkgContextInfo.json"));
        let error =
            pack_with(&without_json, &tree.out("b.hap"), &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10012052");
        assert!(error.detail().contains("pkgContextInfo.json"), "{error}");

        without_json.pkg_context = base.pkg_context.clone();
        without_json.pack_info = Some(tree.root.join("absent/pack.info"));
        let error =
            pack_with(&without_json, &tree.out("c.hap"), &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10014005");

        without_json.pack_info = base.pack_info.clone();
        without_json.lib_files = Some(vec![tree.root.join("absent/libentry.so")]);
        let error =
            pack_with(&without_json, &tree.out("d.hap"), &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10014005");
    }

    #[test]
    fn the_hsp_mode_uses_its_own_argument_code() {
        let tree = TempTree::new("hsp-args");
        let mut inputs = inputs(&tree, SHARED_JSON);
        inputs.module_json = inputs.module_json.with_file_name("shared.json");
        let error = pack_with(
            &inputs,
            &tree.out("shared.hsp"),
            &PackOptions::default().for_mode(PackMode::Hsp),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10011002");
    }

    #[test]
    fn the_app_mode_is_refused_with_the_mode_code() {
        let tree = TempTree::new("app-mode");
        let inputs = inputs(&tree, MODULE_JSON);
        let error = pack_with(
            &inputs,
            &tree.out("demo.app"),
            &PackOptions::default().for_mode(PackMode::App),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10011011");
        assert!(error.detail().contains("app_pack"), "{error}");
    }

    #[test]
    fn a_failed_pack_leaves_no_partial_output() {
        let tree = TempTree::new("cleanup");
        let mut inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.hap");
        inputs.lib_files = Some(vec![tree.root.join("absent.so")]);
        let error = pack_with(&inputs, &out, &PackOptions::default()).unwrap_err();
        assert_eq!(error.code(), "10014005");
        assert!(
            !out.exists(),
            "a failed pack must not leave a partial package"
        );
    }

    #[test]
    fn packing_is_deterministic() {
        let tree = TempTree::new("deterministic");
        let inputs = inputs(&tree, MODULE_JSON);
        let first = tree.out("first.hap");
        let second = tree.out("second.hap");
        pack_with(&inputs, &first, &PackOptions::default()).expect("first");
        pack_with(&inputs, &second, &PackOptions::default()).expect("second");
        assert_eq!(
            std::fs::read(&first).unwrap(),
            std::fs::read(&second).unwrap()
        );
    }

    #[test]
    fn errors_show_the_upstream_code_in_their_text() {
        let error = PackError::new(PackErrorKind::HapModeArgsInvalid, "--json-path is empty.");
        assert_eq!(error.code(), "10011001");
        assert!(error.to_string().starts_with("10011001 "), "{error}");
        let as_string: String = error.into();
        assert!(
            as_string.contains("Error Message: --json-path is empty."),
            "{as_string}"
        );
    }

    /// The compatibility wrapper the build pipeline and `pack-hap` call keeps both old
    /// behaviours: hap mode and an overwrite of its own output.
    #[test]
    fn the_compatibility_wrapper_overwrites_its_own_output() {
        let tree = TempTree::new("wrapper");
        let inputs = inputs(&tree, MODULE_JSON);
        let out = tree.out("entry.hap");
        std::fs::write(&out, b"stale").unwrap();
        pack(&inputs, &out).expect("the wrapper rewrites its own output");
        assert_ne!(std::fs::read(&out).unwrap(), b"stale");
    }

    #[test]
    fn the_compatibility_wrapper_infers_the_mode_from_the_out_name() {
        assert_eq!(
            mode_for_out(Path::new("build/shared-unsigned.hsp")),
            PackMode::Hsp
        );
        assert_eq!(
            mode_for_out(Path::new("build/entry-unsigned.hap")),
            PackMode::Hap
        );
        assert_eq!(mode_for_out(Path::new("out.HSP")), PackMode::Hsp);
    }

    #[test]
    fn the_compatibility_wrapper_packs_a_shared_package_as_hsp() {
        let tree = TempTree::new("wrapper-hsp");
        let mut shared_inputs = inputs(&tree, SHARED_JSON);
        shared_inputs.module_json = tree.file("shared/module.json", SHARED_JSON);
        let out = tree.out("shared-unsigned.hsp");
        pack(&shared_inputs, &out).expect("wrapper packs the hsp");
        let names: Vec<String> = read_entries(&out).into_iter().map(|e| e.0).collect();
        assert!(names.contains(&"module.json".to_string()));
        assert!(
            !names.iter().any(|name| name.starts_with("hnp/")),
            "{names:?}"
        );
    }

    #[test]
    fn inputs_from_hvolt_out_names_the_upstream_paths() {
        let tree = TempTree::new("inputs");
        tree.file("rpcid.sc", b"rpcid");
        let inputs = inputs_from_hvolt_out(&tree.root);
        assert_eq!(inputs.module_json, tree.root.join("module.json"));
        assert_eq!(
            inputs.resources_index,
            Some(tree.root.join("resources.index"))
        );
        assert_eq!(inputs.resources_dir, Some(tree.root.join("resources")));
        assert_eq!(inputs.lib_dir, Some(tree.root.join("libs")));
        assert_eq!(inputs.modules_dir, Some(tree.root.join("ets")));
        assert_eq!(inputs.pack_info, Some(tree.root.join("pack.info")));
        assert_eq!(
            inputs.pkg_context,
            Some(tree.root.join("pkgContextInfo.json"))
        );
        assert_eq!(inputs.rpcid_sc, Some(tree.root.join("rpcid.sc")));
        assert!(inputs.pkg_sdk_info.is_none());
        assert!(inputs.hnp_dir.is_none());

        let empty = TempTree::new("inputs-empty");
        assert!(inputs_from_hvolt_out(&empty.root).rpcid_sc.is_none());
    }
    /// `--pkg-sdk-info-path` lands at the archive root, stored, in hap and hsp mode alike.
    #[test]
    fn pkg_sdk_info_is_packed_at_the_root_stored() {
        let tree = TempTree::new("pkg-sdk-info");
        let mut input = inputs(&tree, MODULE_JSON);
        let sdk_info = tree.file(
            "pkgSdkInfo.json",
            br#"{"hars":[{"name":"@ohos/hypium","version":"1.0.30"}]}"#,
        );
        input.pkg_sdk_info = Some(sdk_info);
        let out = tree.out("pkg-sdk-info.hap");
        pack_with(&input, &out, &PackOptions::default().with_force(true))
            .expect("pack with pkgSdkInfo");
        let entries = read_entries(&out);
        let packed = entry(&entries, "pkgSdkInfo.json");
        assert_eq!(packed.1, CompressionMethod::Stored);
        assert_eq!(
            packed.2,
            br#"{"hars":[{"name":"@ohos/hypium","version":"1.0.30"}]}"#
        );
    }

    /// Every part but `--json-path` and `--out-path` is optional upstream: a package that only
    /// carries the manifest and its bytecode packs, and the archive holds just those entries.
    #[test]
    fn only_the_manifest_and_out_path_are_required() {
        let tree = TempTree::new("minimal");
        let module_json = tree.file("module.json", MODULE_JSON);
        let ets = tree.dir("ets");
        std::fs::write(ets.join("modules.abc"), b"abc").expect("abc");
        let inputs = PackInputs {
            module_json,
            resources_index: None,
            resources_dir: None,
            lib_dir: None,
            modules_dir: Some(ets),
            pack_info: None,
            pkg_context: None,
            pkg_sdk_info: None,
            hnp_dir: None,
            rpcid_sc: None,
            lib_files: None,
        };
        let out = tree.out("minimal.hap");
        pack_with(&inputs, &out, &PackOptions::default().with_force(true)).expect("minimal pack");
        let names: Vec<String> = read_entries(&out).into_iter().map(|e| e.0).collect();
        assert_eq!(
            names,
            vec!["module.json".to_string(), "ets/modules.abc".to_string()]
        );
    }

    /// The validators answer the mode's argument code for a wrong name or a missing file.
    #[test]
    fn pkg_sdk_info_must_be_the_named_file() {
        let tree = TempTree::new("pkg-sdk-info-bad");
        let mut input = inputs(&tree, MODULE_JSON);
        let wrong = tree.file("sdk.json", b"{}");
        input.pkg_sdk_info = Some(wrong);
        let error = pack_with(
            &input,
            &tree.out("bad.hap"),
            &PackOptions::default().with_force(true),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10011001");
        assert!(
            error.detail().contains("pkgSdkInfo.json"),
            "{}",
            error.detail()
        );

        let mut missing = inputs(&tree, MODULE_JSON);
        missing.pkg_sdk_info = Some(tree.root.join("absent/pkgSdkInfo.json"));
        let error = pack_with(
            &missing,
            &tree.out("missing.hap"),
            &PackOptions::default().with_force(true),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10011001");

        // hsp mode answers its own argument code.
        let mut shared = inputs(&tree, SHARED_JSON);
        shared.pkg_sdk_info = Some(tree.root.join("absent/pkgSdkInfo.json"));
        let error = pack_with(
            &shared,
            &tree.out("missing.hsp"),
            &PackOptions::default()
                .for_mode(PackMode::Hsp)
                .with_force(true),
        )
        .unwrap_err();
        assert_eq!(error.code(), "10011002");
    }
}
