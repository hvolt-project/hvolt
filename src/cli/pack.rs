// pack: reassemble the declared packages from the intermediates the last build left in
// build/ — the compiler chain is not touched.
//
// The packing and the signing are the build's own implementations: the same `hap_pack::pack`
// over the same output directories the build planned (`build/hvolt-out` for the first package,
// `build/hvolt-out/<module>` for every later one), and — when `[app.signing]` declares
// materials for the product — the same `sign_app` call with the same fields. A shared module
// (HSP) is a package the build itself produces, so pack replays it through that one packer.
//
// Two containers ride on top of that replay, both following the reference build's own planning:
//   * a project with more than one HAP member is an application: the built packages are
//     assembled into `<name>-<product>-unsigned.app` with the merged app-level pack.info
//     (`app_pack`), then signed with the same materials into `output/<...>-signed.app`;
//   * a project with an `EntryCard/` directory at its root gets the card resource package
//     `build/pack.res` (`res_pack`), which the app carries at its root.
//
// A `[[app.hnp]]` declaration adds a native software package (`hnp_pack`, following `hnpcli
// pack`): the payload is assembled from the declared source tree and the built native libs of
// the named modules, then embedded in its owning HAP the way `app_packing_tool --hnp-path` and
// the reference module schema place it — `hnp/<abi>/<name>.hnp` in the archive, and
// `module.hnpPackages[{package, type}]` in that module's `module.json`. The container is signed
// by the same `sign_app` call as every other package, so the HAP signature covers the HNP; no
// standalone `.hnp` is left in `build/` as an unsigned deliverable.
//
// A `[[app.patch]]` declaration builds a quick-fix payload (`patch_pack`) from the module's
// real build output: an HQF whose root carries `patch.json` plus the full `ets/` tree, the
// built `libs/`, and an optional `resources/` tree, signed with the same HAP materials. A
// `[[app.appqf]]` declaration groups signed HQFs by file name after signing; the container is
// validated against the device rules (same app/version/patch fields, unique module names with
// disjoint device types) and is not signed itself.
//
// What pack does not do: HNP installation/running (device side), independent HNP signing,
// quick-fix deployment (device side), real cold-reload incremental abc generation, content
// encryption, SO deduplication, and the atomic-service size limits. (`pac.json` is a privacy
// profile, not encryption.) Those are named later slices, not silent partial output.
//
// Each per-package container goes through `hap_pack::pack_with`, which takes the same knobs as
// `app_packing_tool` (`--mode hap|hsp`, `--force`, `--compress-level`, and the input path
// fields documented on `PackInputs`). `pack` chooses the mode from the member's own kind and
// always rewrites the output it just planned (`--force true`); the app container above is the
// upstream `--mode app` (`app_pack`, with `--pack-res-path` as its card argument). The CLI
// flag surface that would expose those knobs directly is `support::cli`'s, not this module's.

use std::path::{Path, PathBuf};

use crate::build::artifacts::hap_pack::PackMode;
use crate::build::artifacts::hap_pack::PackOptions;
use crate::build::artifacts::{app_pack, hap_pack, hnp_pack, patch_pack, res_pack};

/// The flags of `hvolt pack` beyond `--product`: the `app_packing_tool` /
/// `app_unpacking_tool` surface.
///
/// Every path the two reference commands take is spelled the same way here, including the
/// value-taking booleans (`--force true`, `--libs true`, `--replace-pack-info false`): the
/// reference tool documents them as `true`/`false` pairs and hvolt answers with the same
/// `1001xxxx` code when the value is neither.
#[derive(clap::Args, Debug, Default)]
pub struct ToolArgs {
    /// Tool mode: hap, hsp, app, multiApp, versionNormalize, packageNormalize, generalNormalize
    #[arg(long, value_name = "MODE")]
    pub mode: Option<String>,
    /// Unpack instead of pack (`app_unpacking_tool --mode hap|har|app|hsp|appqf`)
    #[arg(long)]
    pub unpack: bool,
    /// `--out-path`: the package to write, or the output directory of app/normalize/unpack
    #[arg(long, value_name = "PATH")]
    pub out_path: Option<PathBuf>,
    /// `--json-path`: the processed `module.json` (hap/hsp)
    #[arg(long, value_name = "PATH")]
    pub json_path: Option<PathBuf>,
    /// `--resources-path`: the compiled resource tree (hap/hsp)
    #[arg(long, value_name = "PATH")]
    pub resources_path: Option<PathBuf>,
    /// `--ets-path`: the compiled bytecode directory (hap/hsp)
    #[arg(long, value_name = "PATH")]
    pub ets_path: Option<PathBuf>,
    /// `--index-path`: `resources.index` (hap/hsp)
    #[arg(long, value_name = "PATH")]
    pub index_path: Option<PathBuf>,
    /// `--pack-info-path`: `pack.info` (hap/hsp/app)
    #[arg(long, value_name = "PATH")]
    pub pack_info_path: Option<PathBuf>,
    /// `--lib-path`: the stripped native libraries (hap/hsp)
    #[arg(long, value_name = "PATH")]
    pub lib_path: Option<PathBuf>,
    /// `--pkg-context-path`: `pkgContextInfo.json` (hap/hsp)
    #[arg(long, value_name = "PATH")]
    pub pkg_context_path: Option<PathBuf>,
    /// `--pkg-sdk-info-path`: `pkgSdkInfo.json` (hap/hsp, API 23+)
    #[arg(long, value_name = "PATH")]
    pub pkg_sdk_info_path: Option<PathBuf>,
    /// `--hnp-path`: the native software packages to embed (hap only)
    #[arg(long, value_name = "PATH")]
    pub hnp_path: Option<PathBuf>,
    /// `--rpcid-path`: `rpcid.sc` (hap/hsp, packed when present)
    #[arg(long, value_name = "PATH")]
    pub rpcid_path: Option<PathBuf>,
    /// `--hap-path`: comma-separated HAPs or a directory (app mode); unpack input in hap mode
    #[arg(long, value_name = "PATHS")]
    pub hap_path: Option<String>,
    /// `--hsp-path`: comma-separated HSPs or a directory (app mode); unpack input in hsp mode
    #[arg(long, value_name = "PATHS")]
    pub hsp_path: Option<String>,
    /// `--app-path`: the `.app` to unpack
    #[arg(long, value_name = "PATH")]
    pub app_path: Option<String>,
    /// `--appqf-path`: the `.appqf` to unpack
    #[arg(long, value_name = "PATH")]
    pub appqf_path: Option<String>,
    /// `--har-path`: the `.har` to unpack
    #[arg(long, value_name = "PATH")]
    pub har_path: Option<String>,
    /// `--hap-list`: comma-separated HAPs or a directory (multiApp)
    #[arg(long, value_name = "PATHS")]
    pub hap_list: Option<String>,
    /// `--hsp-list`: comma-separated HSPs or a directory (multiApp, packageNormalize)
    #[arg(long, value_name = "PATHS")]
    pub hsp_list: Option<String>,
    /// `--app-list`: comma-separated `.app` files or a directory (multiApp)
    #[arg(long, value_name = "PATHS")]
    pub app_list: Option<String>,
    /// `--signature-path`: the app-level signature entry (app)
    #[arg(long, value_name = "PATH")]
    pub signature_path: Option<PathBuf>,
    /// `--certificate-path`: the app-level certificate entry (app)
    #[arg(long, value_name = "PATH")]
    pub certificate_path: Option<PathBuf>,
    /// `--pack-res-path`: `pack.res` (app)
    #[arg(long, value_name = "PATH")]
    pub pack_res_path: Option<PathBuf>,
    /// `--encrypt-path`: `encrypt.json` (app/multiApp)
    #[arg(long, value_name = "PATH")]
    pub encrypt_path: Option<PathBuf>,
    /// `--pac-json-path`: `pac.json` (app/multiApp, API 20+)
    #[arg(long, value_name = "PATH")]
    pub pac_json_path: Option<PathBuf>,
    /// `--atomic-service-entry-size-limit`: KB, 0-4194304 (app/multiApp)
    #[arg(long, value_name = "KB")]
    pub atomic_service_entry_size_limit: Option<String>,
    /// `--atomic-service-non-entry-size-limit`: KB, 0-4194304 (app/multiApp)
    #[arg(long, value_name = "KB")]
    pub atomic_service_non_entry_size_limit: Option<String>,
    /// `--atomic-service-total-size-limit`: KB, 0-4194304 (app/multiApp)
    #[arg(long, value_name = "KB")]
    pub atomic_service_total_size_limit: Option<String>,
    /// `--replace-pack-info`: true/false, default true (app, API 22+)
    #[arg(long, value_name = "true|false")]
    pub replace_pack_info: Option<String>,
    /// `--input-list`: comma-separated HAP/HSP packages or a directory (version/generalNormalize)
    #[arg(long, value_name = "PATHS")]
    pub input_list: Option<String>,
    /// `--version-code` (version/package/generalNormalize)
    #[arg(long, value_name = "CODE")]
    pub version_code: Option<String>,
    /// `--version-name` (version/generalNormalize)
    #[arg(long, value_name = "NAME")]
    pub version_name: Option<String>,
    /// `--bundle-name` (package/generalNormalize)
    #[arg(long, value_name = "BUNDLE")]
    pub bundle_name: Option<String>,
    /// `--min-compatible-version-code` (generalNormalize)
    #[arg(long, value_name = "CODE")]
    pub min_compatible_version_code: Option<String>,
    /// `--min-api-version` (generalNormalize)
    #[arg(long, value_name = "N")]
    pub min_api_version: Option<String>,
    /// `--target-api-version` (generalNormalize)
    #[arg(long, value_name = "N")]
    pub target_api_version: Option<String>,
    /// `--api-release-type` (generalNormalize)
    #[arg(long, value_name = "TYPE")]
    pub api_release_type: Option<String>,
    /// `--bundle-type` (generalNormalize)
    #[arg(long, value_name = "TYPE")]
    pub bundle_type: Option<String>,
    /// `--installation-free`: true/false (generalNormalize)
    #[arg(long, value_name = "true|false")]
    pub installation_free: Option<String>,
    /// `--delivery-with-install`: true/false (generalNormalize)
    #[arg(long, value_name = "true|false")]
    pub delivery_with_install: Option<String>,
    /// `--device-types`: comma-separated device types (generalNormalize)
    #[arg(long, value_name = "TYPES")]
    pub device_types: Option<String>,
    /// `--build-version` (generalNormalize)
    #[arg(long, value_name = "VERSION")]
    pub build_version: Option<String>,
    /// `--compress-level`: 1-9, default 1 (hap/hsp/app/multiApp)
    #[arg(long, value_name = "LEVEL")]
    pub compress_level: Option<String>,
    /// `--force`: true/false, default false (every mode)
    #[arg(long, value_name = "true|false")]
    pub force: Option<String>,
    /// `--rpcid`: extract only the root `rpcid.sc` (unpack, hap mode)
    #[arg(long, value_name = "true|false")]
    pub rpcid: Option<String>,
    /// `--libs`: split by ABI (unpack, hap/hsp mode)
    #[arg(long, value_name = "true|false")]
    pub libs: Option<String>,
    /// `--cpu-abis`: comma-separated ABIs for `--libs` (unpack)
    #[arg(long, value_name = "ABIS")]
    pub cpu_abis: Option<String>,
}

impl ToolArgs {
    /// The tool flags the caller actually set, in declaration order.
    fn set_flags(&self) -> Vec<&'static str> {
        let mut flags = Vec::new();
        let mut push = |name: &'static str, present: bool| {
            if present {
                flags.push(name);
            }
        };
        push("--unpack", self.unpack);
        push("--out-path", self.out_path.is_some());
        push("--json-path", self.json_path.is_some());
        push("--resources-path", self.resources_path.is_some());
        push("--ets-path", self.ets_path.is_some());
        push("--index-path", self.index_path.is_some());
        push("--pack-info-path", self.pack_info_path.is_some());
        push("--lib-path", self.lib_path.is_some());
        push("--pkg-context-path", self.pkg_context_path.is_some());
        push("--pkg-sdk-info-path", self.pkg_sdk_info_path.is_some());
        push("--hnp-path", self.hnp_path.is_some());
        push("--rpcid-path", self.rpcid_path.is_some());
        push("--hap-path", self.hap_path.is_some());
        push("--hsp-path", self.hsp_path.is_some());
        push("--app-path", self.app_path.is_some());
        push("--appqf-path", self.appqf_path.is_some());
        push("--har-path", self.har_path.is_some());
        push("--hap-list", self.hap_list.is_some());
        push("--hsp-list", self.hsp_list.is_some());
        push("--app-list", self.app_list.is_some());
        push("--signature-path", self.signature_path.is_some());
        push("--certificate-path", self.certificate_path.is_some());
        push("--pack-res-path", self.pack_res_path.is_some());
        push("--encrypt-path", self.encrypt_path.is_some());
        push("--pac-json-path", self.pac_json_path.is_some());
        push(
            "--atomic-service-entry-size-limit",
            self.atomic_service_entry_size_limit.is_some(),
        );
        push(
            "--atomic-service-non-entry-size-limit",
            self.atomic_service_non_entry_size_limit.is_some(),
        );
        push(
            "--atomic-service-total-size-limit",
            self.atomic_service_total_size_limit.is_some(),
        );
        push("--replace-pack-info", self.replace_pack_info.is_some());
        push("--input-list", self.input_list.is_some());
        push("--version-code", self.version_code.is_some());
        push("--version-name", self.version_name.is_some());
        push("--bundle-name", self.bundle_name.is_some());
        push(
            "--min-compatible-version-code",
            self.min_compatible_version_code.is_some(),
        );
        push("--min-api-version", self.min_api_version.is_some());
        push("--target-api-version", self.target_api_version.is_some());
        push("--api-release-type", self.api_release_type.is_some());
        push("--bundle-type", self.bundle_type.is_some());
        push("--installation-free", self.installation_free.is_some());
        push(
            "--delivery-with-install",
            self.delivery_with_install.is_some(),
        );
        push("--device-types", self.device_types.is_some());
        push("--build-version", self.build_version.is_some());
        push("--compress-level", self.compress_level.is_some());
        push("--force", self.force.is_some());
        push("--rpcid", self.rpcid.is_some());
        push("--libs", self.libs.is_some());
        push("--cpu-abis", self.cpu_abis.is_some());
        flags
    }

    /// No tool flag at all: the command replays the last build, the original `hvolt pack`.
    fn is_replay(&self) -> bool {
        self.mode.is_none() && self.set_flags().is_empty()
    }
}

/// `hvolt pack`: replay the declared packages from build/, or run one packaging/unpacking tool
/// mode over the paths the caller names.
pub(crate) fn pack(product: Option<String>, tool: ToolArgs) {
    // Replaying the declared packages needs a project; say that before the chain reads files,
    // so the status is the missing precondition rather than a packaging failure.
    if tool.is_replay() && !Path::new("hvolt.toml").is_file() {
        crate::support::cli::fail(
            "IO",
            "no hvolt.toml here: `pack` replays a project's declared packages — pass a tool mode \
             or run it inside a project",
        );
    }
    let started = std::time::Instant::now();
    let payload: Result<Option<serde_json::Value>, String> = if tool.is_replay() {
        run_pack(Path::new("."), product.as_deref()).map(|outcome| {
            println!("  sha256 {}", outcome.sha256);
            Some(pack_data(&outcome))
        })
    } else {
        run_tool(&tool).map(|outcome| Some(tool_data(&outcome)))
    };
    // One stage, recorded with the real elapsed time and the real verdict: `stages` is evidence
    // about this run, so it is written from here rather than left empty.
    crate::ffi::report::stage(
        "pack",
        started.elapsed().as_millis() as u64,
        payload.is_ok(),
    );
    match payload {
        Ok(Some(data)) => {
            if crate::support::cli::json_requested() {
                crate::support::cli::emit(
                    &crate::support::result::Envelope::new("pack")
                        .with_duration_ms(started.elapsed().as_millis() as u64)
                        .with_data(data),
                );
            }
        }
        Ok(None) => {}
        Err(error) => crate::support::cli::fail("BUILD.FAILED", error),
    }
}

/// Dispatch one tool mode; every flag not belonging to the chosen mode is refused by name.
fn run_tool(tool: &ToolArgs) -> Result<ToolOutcome, String> {
    let Some(mode) = tool.mode.as_deref() else {
        let flag = tool.set_flags().first().copied().unwrap_or("--mode");
        return Err(format!("{flag}: --mode is required for the tool flags"));
    };
    if tool.unpack {
        return run_unpack(tool, mode);
    }
    match mode {
        "hap" | "hsp" => run_pack_one(tool, mode),
        "app" => run_app(tool),
        "multiApp" => run_multi_app(tool),
        "versionNormalize" | "packageNormalize" | "generalNormalize" => {
            run_normalize(tool, mode)
        }
        other => Err(format!(
            "--mode '{other}' is not one of hap, hsp, app, multiApp, versionNormalize,              packageNormalize, generalNormalize; pass --unpack for hap, har, app, hsp, appqf"
        )),
    }
}

/// The flags each tool mode accepts; anything else is refused the way the reference rejects a
/// parameter it does not know in that mode.
const HAP_FLAGS: &[&str] = &[
    "--out-path",
    "--json-path",
    "--resources-path",
    "--ets-path",
    "--index-path",
    "--pack-info-path",
    "--lib-path",
    "--pkg-context-path",
    "--pkg-sdk-info-path",
    "--hnp-path",
    "--rpcid-path",
    "--force",
    "--compress-level",
];
const APP_FLAGS: &[&str] = &[
    "--out-path",
    "--hap-path",
    "--hsp-path",
    "--pack-info-path",
    "--pack-res-path",
    "--signature-path",
    "--certificate-path",
    "--encrypt-path",
    "--pac-json-path",
    "--atomic-service-entry-size-limit",
    "--atomic-service-non-entry-size-limit",
    "--atomic-service-total-size-limit",
    "--replace-pack-info",
    "--force",
    "--compress-level",
];
const MULTI_APP_FLAGS: &[&str] = &[
    "--out-path",
    "--hap-list",
    "--hsp-list",
    "--app-list",
    "--encrypt-path",
    "--pac-json-path",
    "--atomic-service-entry-size-limit",
    "--atomic-service-non-entry-size-limit",
    "--atomic-service-total-size-limit",
    "--force",
    "--compress-level",
];
const VERSION_NORMALIZE_FLAGS: &[&str] = &[
    "--out-path",
    "--input-list",
    "--version-code",
    "--version-name",
];
const PACKAGE_NORMALIZE_FLAGS: &[&str] = &[
    "--out-path",
    "--hsp-list",
    "--bundle-name",
    "--version-code",
];
const GENERAL_NORMALIZE_FLAGS: &[&str] = &[
    "--out-path",
    "--input-list",
    "--bundle-name",
    "--version-code",
    "--version-name",
    "--min-compatible-version-code",
    "--min-api-version",
    "--target-api-version",
    "--api-release-type",
    "--bundle-type",
    "--installation-free",
    "--delivery-with-install",
    "--device-types",
    "--build-version",
];
const UNPACK_FLAGS: &[&str] = &[
    "--out-path",
    "--hap-path",
    "--hsp-path",
    "--app-path",
    "--appqf-path",
    "--har-path",
    "--force",
    "--rpcid",
    "--libs",
    "--cpu-abis",
];

fn refuse_unknown_flags(tool: &ToolArgs, allowed: &[&str], mode: &str) -> Result<(), String> {
    for flag in tool.set_flags() {
        if flag == "--unpack" || allowed.contains(&flag) {
            continue;
        }
        return Err(format!("{flag} is not a {mode} mode flag"));
    }
    Ok(())
}

fn required_path(value: &Option<PathBuf>, flag: &str, mode: &str) -> Result<PathBuf, String> {
    value
        .clone()
        .ok_or_else(|| format!("{flag} is required in {mode} mode"))
}

/// Record one written artifact, print its entry count, size and digest, and hand the measured
/// facts back for the `pack.data` payload.
fn report_packed(path: &Path, entries: usize) -> Result<(u64, String), String> {
    let (bytes, sha256) = digest(path)?;
    record_artifact(path);
    println!(
        "✓ packed {} ({entries} entries, {bytes} B, sha256 {sha256})",
        path.display()
    );
    Ok((bytes, sha256))
}

fn archive_entries(path: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("{}: not a package archive: {e}", path.display()))?;
    Ok(archive.len())
}

/// `--mode hap|hsp`: one package from its parts.
fn run_pack_one(tool: &ToolArgs, mode: &str) -> Result<ToolOutcome, String> {
    refuse_unknown_flags(tool, HAP_FLAGS, mode)?;
    let mode = PackMode::parse(mode)?;
    let out = required_path(&tool.out_path, "--out-path", mode.as_str())?;
    let force = match tool.force.as_deref() {
        Some(value) => hap_pack::parse_force(value)?,
        None => false,
    };
    let mut options = PackOptions::default().for_mode(mode).with_force(force);
    if let Some(value) = tool.compress_level.as_deref() {
        options = options.with_compress_level(hap_pack::parse_compress_level(value)?)?;
    }
    let inputs = hap_pack::PackInputs {
        module_json: required_path(&tool.json_path, "--json-path", mode.as_str())?,
        resources_index: tool.index_path.clone(),
        resources_dir: tool.resources_path.clone(),
        lib_dir: tool.lib_path.clone(),
        modules_dir: tool.ets_path.clone(),
        pack_info: tool.pack_info_path.clone(),
        pkg_context: tool.pkg_context_path.clone(),
        pkg_sdk_info: tool.pkg_sdk_info_path.clone(),
        hnp_dir: tool.hnp_path.clone(),
        rpcid_sc: tool.rpcid_path.clone(),
        lib_files: None,
    };
    hap_pack::pack_with(&inputs, &out, &options)?;
    let entries = archive_entries(&out)?;
    let (bytes, sha256) = report_packed(&out, entries)?;
    Ok(ToolOutcome {
        mode: mode.as_str().to_string(),
        unpack: false,
        output: out,
        bytes,
        sha256: Some(sha256),
        entries: Some(u64::try_from(entries).unwrap_or(u64::MAX)),
    })
}

fn app_options(tool: &ToolArgs) -> Result<app_pack::AppOptions, String> {
    let force = match tool.force.as_deref() {
        Some(value) => app_pack::parse_force(value)?,
        None => false,
    };
    let compress_level = match tool.compress_level.as_deref() {
        Some(value) => app_pack::parse_compress_level(value)?,
        None => 1,
    };
    let limits = app_pack::AtomicServiceLimits::parse(
        tool.atomic_service_entry_size_limit.as_deref(),
        tool.atomic_service_non_entry_size_limit.as_deref(),
        tool.atomic_service_total_size_limit.as_deref(),
    )?;
    let replace_pack_info = match tool.replace_pack_info.as_deref() {
        None => true,
        Some("true") => true,
        Some("false") => false,
        Some(_) => return Err("--replace-pack-info is invalid.".to_string()),
    };
    Ok(app_pack::AppOptions {
        force,
        compress_level,
        limits,
        replace_pack_info,
    })
}

fn list(spec: &Option<String>, suffix: &str, flag: &str) -> Result<Vec<PathBuf>, String> {
    match spec.as_deref() {
        None => Ok(Vec::new()),
        Some(spec) => {
            app_pack::expand_inputs(spec, suffix).map_err(|error| format!("{flag}: {error}"))
        }
    }
}

/// `--mode app`: the application container from built HAPs/HSPs.
fn run_app(tool: &ToolArgs) -> Result<ToolOutcome, String> {
    refuse_unknown_flags(tool, APP_FLAGS, "app")?;
    let out = required_path(&tool.out_path, "--out-path", "app")?;
    let haps = list(&tool.hap_path, ".hap", "--hap-path")?;
    let hsps = list(&tool.hsp_path, ".hsp", "--hsp-path")?;
    if haps.is_empty() && hsps.is_empty() {
        return Err("--hap-path or --hsp-path is empty: an app needs at least one package".into());
    }
    let options = app_options(tool)?;
    let inputs = app_pack::AppInputs {
        packages: haps
            .iter()
            .chain(hsps.iter())
            .map(|path| app_pack::AppInput::new(path.clone()))
            .collect(),
        pack_info: required_path(&tool.pack_info_path, "--pack-info-path", "app")?,
        pack_res: tool.pack_res_path.clone(),
        pac_json: tool.pac_json_path.clone(),
        encrypt_json: tool.encrypt_path.clone(),
        signature: tool.signature_path.clone(),
        certificate: tool.certificate_path.clone(),
        // The reference names an app entry after its file (`AddFileOrDirectoryToZip`); the
        // build output's `-unsigned` mark is stripped by the build, not by this command.
        naming: app_pack::EntryNaming::FileName,
    };
    let report = app_pack::app_pack(&inputs, &out, &options)?;
    let entries = report.entries.len();
    let (bytes, sha256) = report_packed(&out, entries)?;
    Ok(ToolOutcome {
        mode: "app".to_string(),
        unpack: false,
        output: out,
        bytes,
        sha256: Some(sha256),
        entries: Some(u64::try_from(entries).unwrap_or(u64::MAX)),
    })
}

/// `--mode multiApp`: the nested `.app` assembly.
fn run_multi_app(tool: &ToolArgs) -> Result<ToolOutcome, String> {
    refuse_unknown_flags(tool, MULTI_APP_FLAGS, "multiApp")?;
    let out = required_path(&tool.out_path, "--out-path", "multiApp")?;
    let haps = list(&tool.hap_list, ".hap", "--hap-list")?;
    let hsps = list(&tool.hsp_list, ".hsp", "--hsp-list")?;
    let apps = list(&tool.app_list, ".app", "--app-list")?;
    if haps.is_empty() && hsps.is_empty() && apps.is_empty() {
        return Err(
            "--hap-list, --hsp-list and --app-list are empty: multiApp needs at least one".into(),
        );
    }
    let options = app_options(tool)?;
    let inputs = app_pack::MultiAppInputs {
        haps,
        hsps,
        apps,
        pac_json: tool.pac_json_path.clone(),
        encrypt_json: tool.encrypt_path.clone(),
    };
    let report = app_pack::multi_app_pack(&inputs, &out, &options)?;
    let entries = report.entries.len();
    let (bytes, sha256) = report_packed(&out, entries)?;
    Ok(ToolOutcome {
        mode: "multiApp".to_string(),
        unpack: false,
        output: out,
        bytes,
        sha256: Some(sha256),
        entries: Some(u64::try_from(entries).unwrap_or(u64::MAX)),
    })
}

fn parse_code(raw: &Option<String>, flag: &str, max: u32) -> Result<Option<u32>, String> {
    let Some(value) = raw.as_deref() else {
        return Ok(None);
    };
    let parsed: u32 = value.parse().map_err(|_| {
        format!("input --{flag} value invalid: '{value}' is not a number between 0 and {max}")
    })?;
    if parsed > max {
        return Err(format!(
            "input --{flag} value out of range [0,{max}]: {parsed}."
        ));
    }
    Ok(Some(parsed))
}

fn normalize_options(
    tool: &ToolArgs,
    mode: app_pack::NormalizeMode,
) -> Result<app_pack::NormalizeOptions, String> {
    // `Boolean.parseBoolean`: only "true" (any case) is true.
    let java_bool = |raw: &Option<String>| {
        raw.as_deref()
            .map(|value| value.eq_ignore_ascii_case("true"))
    };
    let (code, description) = match mode {
        app_pack::NormalizeMode::Version => (
            "10011009",
            "Parse and check args invalid in versionNormalize mode.",
        ),
        app_pack::NormalizeMode::Package => (
            "10011008",
            "Parse and check args invalid in packageNormalize mode.",
        ),
        app_pack::NormalizeMode::General => (
            "10011021",
            "Parse and check args invalid in generalNormalize mode.",
        ),
    };
    let wrap = |error: String| format!("{code} {description}\nError Message: {error}");
    let max = 2_147_483_647;
    Ok(app_pack::NormalizeOptions {
        version_code: parse_code(&tool.version_code, "version-code", max).map_err(wrap)?,
        version_name: tool.version_name.clone(),
        bundle_name: tool.bundle_name.clone(),
        min_compatible_version_code: parse_code(
            &tool.min_compatible_version_code,
            "min-compatible-version-code",
            max,
        )
        .map_err(wrap)?,
        min_api_version: parse_code(&tool.min_api_version, "min-api-version", max).map_err(wrap)?,
        target_api_version: parse_code(&tool.target_api_version, "target-api-version", max)
            .map_err(wrap)?,
        api_release_type: tool.api_release_type.clone(),
        bundle_type: tool.bundle_type.clone(),
        installation_free: java_bool(&tool.installation_free),
        delivery_with_install: java_bool(&tool.delivery_with_install),
        device_types: tool
            .device_types
            .as_deref()
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        build_version: tool.build_version.clone(),
    })
}

/// `--mode versionNormalize|packageNormalize|generalNormalize`.
fn run_normalize(tool: &ToolArgs, mode: &str) -> Result<ToolOutcome, String> {
    let mode = app_pack::NormalizeMode::parse(mode)?;
    refuse_unknown_flags(
        tool,
        match mode {
            app_pack::NormalizeMode::Version => VERSION_NORMALIZE_FLAGS,
            app_pack::NormalizeMode::Package => PACKAGE_NORMALIZE_FLAGS,
            app_pack::NormalizeMode::General => GENERAL_NORMALIZE_FLAGS,
        },
        mode.as_str(),
    )?;
    let out = required_path(&tool.out_path, "--out-path", mode.as_str())?;
    let (spec, suffixes, flag): (Option<&str>, &[&str], &str) = match mode {
        app_pack::NormalizeMode::Package => (tool.hsp_list.as_deref(), &[".hsp"][..], "--hsp-list"),
        _ => (
            tool.input_list.as_deref(),
            &[".hap", ".hsp"][..],
            "--input-list",
        ),
    };
    let spec = spec.ok_or_else(|| format!("{flag} is required in {} mode", mode.as_str()))?;
    let inputs = app_pack::expand_package_list(spec, suffixes)
        .map_err(|error| format!("{flag}: {error}"))?;
    let options = normalize_options(tool, mode)?;
    let report = app_pack::normalize(mode, &inputs, &out, &options)?;
    let mut entries = 0;
    for package in &report.packages {
        entries += package.entries;
        record_artifact(&package.path);
        println!(
            "✓ normalized {} ({} entries, {} B)",
            package.path.display(),
            package.entries,
            package.bytes
        );
    }
    if let Some(record) = &report.record {
        println!("✓ wrote {}", record.display());
    }
    let (bytes, sha256) = match report.packages.first() {
        Some(first) => digest(&first.path)?,
        None => (0, String::new()),
    };
    println!(
        "  {} package(s), {} entries, first {bytes} B sha256 {sha256}",
        report.packages.len(),
        entries
    );
    // The normalize face writes one package per input into `--out-path`; the payload names the
    // directory and sums what this run wrote, so it never claims a digest a directory lacks.
    Ok(ToolOutcome {
        mode: mode.as_str().to_string(),
        unpack: false,
        output: out,
        bytes: report.packages.iter().map(|package| package.bytes).sum(),
        sha256: None,
        entries: Some(
            report
                .packages
                .iter()
                .map(|package| u64::try_from(package.entries).unwrap_or(u64::MAX))
                .sum(),
        ),
    })
}

/// `--unpack --mode hap|har|app|hsp|appqf`: the unpacking tool.
fn run_unpack(tool: &ToolArgs, mode: &str) -> Result<ToolOutcome, String> {
    let mode = app_pack::UnpackMode::parse(mode)?;
    refuse_unknown_flags(tool, UNPACK_FLAGS, mode.as_str())?;
    let out = required_path(&tool.out_path, "--out-path", mode.as_str())?;
    let (flag, input) = match mode {
        app_pack::UnpackMode::Hap => ("--hap-path", tool.hap_path.as_deref()),
        app_pack::UnpackMode::Har => ("--har-path", tool.har_path.as_deref()),
        app_pack::UnpackMode::App => ("--app-path", tool.app_path.as_deref()),
        app_pack::UnpackMode::Hsp => ("--hsp-path", tool.hsp_path.as_deref()),
        app_pack::UnpackMode::Appqf => ("--appqf-path", tool.appqf_path.as_deref()),
    };
    let input = input.ok_or_else(|| format!("{flag} is required in {} mode", mode.as_str()))?;
    let options = app_pack::UnpackOptions {
        force: match tool.force.as_deref() {
            Some(value) => app_pack::parse_force(value)?,
            None => false,
        },
        rpcid: match tool.rpcid.as_deref() {
            Some(value) => app_pack::parse_rpcid(value)?,
            None => false,
        },
        libs: match tool.libs.as_deref() {
            Some(value) => app_pack::parse_libs(value)?,
            None => false,
        },
        cpu_abis: tool
            .cpu_abis
            .as_deref()
            .map(app_pack::parse_cpu_abis)
            .unwrap_or_default(),
    };
    let report = app_pack::unpack(mode, Path::new(input), &out, &options)?;
    record_artifact(&out);
    println!(
        "✓ unpacked {} ({}, {} entries, {} B)",
        out.display(),
        mode.as_str(),
        report.entries,
        report.bytes
    );
    if !report.abis.is_empty() {
        println!("  abis {}", report.abis.join(","));
    }
    Ok(ToolOutcome {
        mode: mode.as_str().to_string(),
        unpack: true,
        output: out,
        bytes: report.bytes,
        sha256: None,
        entries: Some(u64::try_from(report.entries).unwrap_or(u64::MAX)),
    })
}

/// What one pack answered with; the shape gate validates the producer's output.
///
/// The declared `pack.data` payload is the first package in declaration order — the entry HAP
/// whenever the project has one. The shared packages, the app container and the resource
/// package that ride beside it are reported as artifacts; the payload keeps its
/// single-package shape.
pub struct PackOutcome {
    pub product: String,
    pub package: String,
    pub unsigned: PathBuf,
    pub signed: Option<PathBuf>,
    pub bytes: u64,
    pub sha256: String,
    /// Archive entries of the answered package, when it could be read back.
    pub entries: Option<u64>,
}

/// The registry's `pack.data` payload — the same producer the command face reads.
pub fn pack_data(outcome: &PackOutcome) -> serde_json::Value {
    let mut data = serde_json::json!({
        "mode": "replay",
        "unpack": false,
        "product": outcome.product,
        "package": outcome.package,
        "unsigned": outcome.unsigned.display().to_string(),
        "output": outcome
            .signed
            .as_deref()
            .unwrap_or(&outcome.unsigned)
            .display()
            .to_string(),
        "bytes": outcome.bytes,
        "sha256": outcome.sha256,
    });
    if let Some(entries) = outcome.entries {
        data["entries"] = serde_json::json!(entries);
    }
    if let Some(signed) = &outcome.signed {
        data["signed"] = serde_json::json!(signed.display().to_string());
    }
    data
}

/// What one `pack --mode …` tool run wrote: the facts `pack.data` declares for a single
/// invocation. A directory outcome (normalize/unpack) carries no digest, and the payload omits
/// that key instead of inventing one.
#[derive(Debug)]
struct ToolOutcome {
    mode: String,
    unpack: bool,
    output: PathBuf,
    bytes: u64,
    sha256: Option<String>,
    entries: Option<u64>,
}

/// The `pack.data` payload for one tool-mode run.
fn tool_data(outcome: &ToolOutcome) -> serde_json::Value {
    let mut data = serde_json::json!({
        "mode": outcome.mode,
        "unpack": outcome.unpack,
        "output": outcome.output.display().to_string(),
        "bytes": outcome.bytes,
    });
    if let Some(sha256) = &outcome.sha256 {
        data["sha256"] = serde_json::json!(sha256);
    }
    if let Some(entries) = outcome.entries {
        data["entries"] = serde_json::json!(entries);
    }
    data
}

/// One package the build planned, replayed from its own intermediate directory.
#[derive(Clone)]
struct PlannedPack {
    name: String,
    is_hsp: bool,
    out_dir: PathBuf,
}

impl PlannedPack {
    /// The artifact's extension: a shared package is a `.hsp`, everything else a `.hap`.
    fn extension(&self) -> &'static str {
        if self.is_hsp {
            "hsp"
        } else {
            "hap"
        }
    }
}

/// The intermediate parts every package needs before it can be packed.
const INTERMEDIATE_PARTS: [&str; 6] = [
    "module.json",
    "resources.index",
    "resources",
    "pack.info",
    "pkgContextInfo.json",
    "ets/modules.abc",
];

/// Plan one artifact per non-HAR member, in declaration order.
///
/// The first package keeps `build/hvolt-out` itself and every later one gets
/// `build/hvolt-out/<name>` — the exact layout `native_build` plans, so a project the build
/// already produced is found where the build left it. HAR members produce no package and are
/// filtered out by the caller.
fn plan_packages(packages: &[(String, bool)], out_root: &Path) -> Vec<PlannedPack> {
    packages
        .iter()
        .enumerate()
        .map(|(index, (name, is_hsp))| PlannedPack {
            name: name.clone(),
            is_hsp: *is_hsp,
            out_dir: if index == 0 {
                out_root.to_path_buf()
            } else {
                out_root.join(name)
            },
        })
        .collect()
}

/// The members that produce a package, in declaration order: every non-HAR module, with
/// whether it is a shared package.
fn declared_packages(
    modules: &[(String, crate::support::config::ModuleConfig)],
) -> Vec<(String, bool)> {
    modules
        .iter()
        .filter(|(_, cfg)| !cfg.module.is_har())
        .map(|(_, cfg)| (cfg.module.name.clone(), cfg.module.is_hsp()))
        .collect()
}

/// A project is an application when it declares more than one HAP member: the reference
/// packages that set into `.app`, while one HAP keeps the per-package output unchanged.
fn assembles_app(packages: &[(String, bool)]) -> bool {
    packages.iter().filter(|(_, is_hsp)| !*is_hsp).count() > 1
}

/// The `app_packing_tool --mode` one planned package is packed with.
///
/// A shared module is an HSP (`--mode hsp`, `CompressVerify.isVerifyValidInHspMode`); every
/// other member is a Stage HAP (`--mode hap`). The application container (`--mode app`) is
/// `assemble_app`'s job and is chosen by the package set, not by a single member.
fn pack_mode(plan: &PlannedPack) -> PackMode {
    if plan.is_hsp {
        PackMode::Hsp
    } else {
        PackMode::Hap
    }
}

/// The name the app artifact carries: the project's declared name, or the bundle when the
/// project leaves the name empty.
fn app_name(app: &crate::support::config::AppFields) -> String {
    let name = app.name.trim();
    if name.is_empty() {
        app.bundle.trim().to_string()
    } else {
        name.to_string()
    }
}

fn run_pack(project: &Path, product: Option<&str>) -> Result<PackOutcome, String> {
    let root_toml = project.join("hvolt.toml");
    // `from_file` already spells the path in its message; adding it again printed it twice.
    let declared = crate::support::config::AppConfig::from_file(&root_toml)?;
    let product_name = product
        .map(str::to_string)
        .unwrap_or_else(|| declared.default_product_name().to_string());
    let app_config = declared.with_product(&product_name)?;
    let app = &app_config.app;
    let hnp = hnp_pack::declarations(&root_toml)?;
    let (patches, appqfs) = patch_pack::declarations(&root_toml)?;
    let (modules, _) = crate::translator::discover_modules(project, &app_config)?;

    // Name what is missing instead of guessing around it.
    let mut missing: Vec<String> = Vec::new();
    if app.bundle.is_empty() {
        missing.push("[app] bundle".to_string());
    }
    if modules.is_empty() {
        missing.push("a module member ([app] members)".to_string());
    }
    let packages = declared_packages(&modules);
    if packages.is_empty() {
        missing.push(
            "a HAP or HSP member (a [module] of type \"har\" produces no package)".to_string(),
        );
    }
    if !missing.is_empty() {
        return Err(format!("hvolt.toml is missing: {}", missing.join("; ")));
    }

    let out_root = project.join("build/hvolt-out");
    let plans = plan_packages(&packages, &out_root);

    // Patches are signed on the HAP chain, so their declarations can be rejected before any
    // package is written; an APPQF that names an undeclared patch fails here too.
    let signing = app.signing_for(&product_name);
    let signing_ready = signing
        .map(|signing| !signing.passwords_look_encoded())
        .unwrap_or(false);
    patch_pack::check(&patches, &appqfs, &packages, signing_ready)?;

    // Check every package before writing any, so a missing intermediate names every part and
    // leaves no half-rewritten build directory behind.
    for plan in &plans {
        let missing_parts: Vec<&str> = INTERMEDIATE_PARTS
            .iter()
            .filter(|part| !plan.out_dir.join(part).exists())
            .copied()
            .collect();
        if !missing_parts.is_empty() {
            return Err(format!(
                "{}: intermediates missing ({}) — run `hvolt build` first",
                plan.out_dir.display(),
                missing_parts.join(", ")
            ));
        }
    }

    // Validate every HNP declaration before writing any package: a bad source or a module
    // without native output must not leave half a build directory behind.
    if !hnp.is_empty() {
        let roots: Vec<(String, PathBuf)> = plans
            .iter()
            .map(|plan| (plan.name.clone(), plan.out_dir.join("libs")))
            .collect();
        hnp_pack::check(&hnp, project, &roots)?;
    }

    // Resolve every package's owning HAP and embed ABI before any package is written: a
    // declaration pointing at an HSP (or an unknown module) must fail here, not after the HAP
    // that was supposed to carry it has already been assembled.
    let hap_plans: Vec<&PlannedPack> = plans
        .iter()
        .filter(|plan| plan.extension() == "hap")
        .collect();
    let mut hnp_by_module: std::collections::BTreeMap<String, Vec<&hnp_pack::HnpDeclaration>> =
        std::collections::BTreeMap::new();
    for declaration in &hnp {
        let target = match &declaration.hap {
            Some(hap) => hap.clone(),
            None => hap_plans
                .first()
                .map(|plan| plan.name.clone())
                .ok_or_else(|| {
                    format!(
                        "[app.hnp] '{}': the project has no HAP package to carry it",
                        declaration.name
                    )
                })?,
        };
        let Some(plan) = hap_plans.iter().find(|plan| plan.name == target) else {
            return Err(format!(
                "[app.hnp] '{}': hap '{target}' is not a HAP package (declared: {})",
                declaration.name,
                hap_plans
                    .iter()
                    .map(|plan| plan.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        let roots: Vec<PathBuf> = declaration
            .modules
            .iter()
            .map(|module| plan_lib_root(module, &plans))
            .collect::<Result<_, String>>()?;
        if declaration.abi.is_none() {
            hnp_pack::package_abi(&roots)?;
        }
        let _ = plan;
        hnp_by_module.entry(target).or_default().push(declaration);
    }

    let build_dir = project.join("build");
    let hnp_staging = build_dir.join(format!(".hnp-embed-{}", std::process::id()));
    if !hnp.is_empty() {
        std::fs::create_dir_all(&hnp_staging)
            .map_err(|e| format!("create HNP staging {}: {e}", hnp_staging.display()))?;
    }
    // Removes the staging tree on every exit path, including an early `?`.
    struct HnpStaging(PathBuf);
    impl Drop for HnpStaging {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _hnp_staging_guard = (!hnp.is_empty()).then(|| HnpStaging(hnp_staging.clone()));

    let mut packed: Vec<(PlannedPack, PathBuf)> = Vec::with_capacity(plans.len());
    for plan in &plans {
        let mut inputs = hap_pack::inputs_from_hvolt_out(&plan.out_dir);
        let mut embedded: Vec<String> = Vec::new();
        if let Some(declarations) = hnp_by_module.get(&plan.name) {
            for declaration in declarations {
                let roots: Vec<PathBuf> = declaration
                    .modules
                    .iter()
                    .map(|module| plan_lib_root(module, &plans))
                    .collect::<Result<_, String>>()?;
                let abi = match &declaration.abi {
                    Some(abi) => abi.clone(),
                    None => hnp_pack::package_abi(&roots)?,
                };
                let out = hnp_staging
                    .join("hnp")
                    .join(&abi)
                    .join(format!("{}.hnp", declaration.name));
                hnp_pack::pack(declaration, project, &roots, &out)?;
                embedded.push(format!("hnp/{abi}/{}.hnp", declaration.name));
                println!(
                    "✓ packed native package {}.hnp ({}, {} B)",
                    declaration.name,
                    declaration.package_type,
                    std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0)
                );
            }
            let staged_json = hnp_staging.join(format!("{}.module.json", plan.name));
            declare_hnp_packages(
                &plan.out_dir.join("module.json"),
                &staged_json,
                declarations,
            )?;
            inputs.module_json = staged_json;
            inputs.hnp_dir = Some(hnp_staging.join("hnp"));
        }
        let unsigned = build_dir.join(format!("{}-unsigned.{}", plan.name, plan.extension()));
        // Each container is packed with the settings `app_packing_tool --mode hap|hsp` takes:
        // the mode is the member's own kind (a shared module is an hsp), and the build names
        // every output file itself, so it rewrites them (`--force true`). The app container is
        // `assemble_app` below — the same upstream `--mode app`, packed from the built files.
        let options = PackOptions::build().for_mode(pack_mode(plan));
        hap_pack::pack_with(&inputs, &unsigned, &options)?;
        record_artifact(&unsigned);
        println!("✓ packed {}", unsigned.display());
        for entry in &embedded {
            println!("  embedded {entry}");
        }
        packed.push((plan.clone(), unsigned));
    }

    // Quick-fix payloads: an HQF per declaration, built from the module's real build output
    // (full `ets/` tree in this slice, plus built libs and an optional resources directory).
    // The HAP signing pass below does not pick `.hqf` files up, so they are signed separately
    // on the same materials after that pass.
    let mut unsigned_hqfs: Vec<(PathBuf, &patch_pack::PatchDeclaration)> = Vec::new();
    for declaration in &patches {
        let plan = plans
            .iter()
            .find(|plan| plan.name == declaration.module)
            .ok_or_else(|| {
                format!(
                    "[app.patch] '{}': module '{}' produces no package",
                    declaration.name, declaration.module
                )
            })?;
        let out = build_dir.join(format!("{}-unsigned.hqf", declaration.name));
        patch_pack::build_hqf(declaration, project, &plan.out_dir, &out)?;
        record_artifact(&out);
        println!("✓ packed {}", out.display());
        unsigned_hqfs.push((out, declaration));
    }

    // The card resource package is the reference build's `EntryCard/` trigger: the directory
    // exists at the project root, so it is packed and the app carries it.
    let entry_card = project.join(res_pack::ENTRY_CARD_DIR);
    let pack_res = if entry_card.is_dir() {
        let out = build_dir.join(res_pack::PACK_RES);
        res_pack::pack(&entry_card, &out)?;
        record_artifact(&out);
        println!("✓ packed {}", out.display());
        Some(out)
    } else {
        None
    };

    // Signing rides the build's own implementation: the declared materials through `sign_app`,
    // exactly the call `hvolt build` makes. `sign_app` signs every unsigned package in build/,
    // so the declared shared packages are signed by that same call into the product's output
    // directory.
    let mut signed_hqfs: Vec<(String, PathBuf)> = Vec::new();
    let signed: Vec<PathBuf> = match signing {
        None => {
            println!("  (no signing config, unsigned package left in build/)");
            Vec::new()
        }
        Some(signing) if signing.passwords_look_encoded() => {
            println!(
                "  (signing skipped: store_password/key_password in hvolt.toml look \
                 DevEco-encoded, not plaintext — replace them with the real keystore passwords)"
            );
            println!("  unsigned package left in build/");
            Vec::new()
        }
        Some(signing) => {
            let sdk_env = crate::sdk::manage::detect(app.sdk_path.as_deref().unwrap_or(""))
                .map_err(|e| format!("SDK not available: {e}"))?;
            crate::sign::package::sign_app(
                &sdk_env,
                project,
                &product_name,
                &signing.store_file,
                &signing.store_password,
                &signing.key_alias,
                &signing.key_password,
                &signing.certpath,
                &signing.profile,
                &signing.sign_alg,
            )
            .map_err(|e| format!("Sign failed: {e}"))?;
            let output = crate::sign::package::output_dir(project, &product_name);
            packed
                .iter()
                .map(|(_, unsigned)| {
                    let path = output.join(
                        crate::sign::package::signed_sibling(unsigned)
                            .file_name()
                            .map(|name| name.to_owned())
                            .unwrap_or_default(),
                    );
                    if !path.is_file() {
                        return Err(format!(
                            "signing reported success but {} is missing",
                            path.display()
                        ));
                    }
                    record_artifact(&path);
                    Ok(path)
                })
                .collect::<Result<Vec<_>, String>>()?
        }
    };

    // Sign the HQFs with the same materials and the same in-process signer as HAPs. The signed
    // files land in the product output directory as `<name>-signed.hqf`; an APPQF is only
    // assembled from these, never from the unsigned build intermediates.
    if let Some(signing) = signing {
        if !signing.passwords_look_encoded() && !unsigned_hqfs.is_empty() {
            let sdk_env = crate::sdk::manage::detect(app.sdk_path.as_deref().unwrap_or(""))
                .map_err(|e| format!("SDK not available: {e}"))?;
            let output = crate::sign::package::output_dir(project, &product_name);
            std::fs::create_dir_all(&output)
                .map_err(|e| format!("create {}: {e}", output.display()))?;
            for (unsigned, declaration) in &unsigned_hqfs {
                let name = crate::sign::package::signed_sibling(unsigned)
                    .file_name()
                    .map(|name| name.to_owned())
                    .unwrap_or_default();
                let signed = output.join(name);
                crate::sign::package::sign_package(
                    &sdk_env,
                    unsigned,
                    &signed,
                    &signing.store_file,
                    &signing.store_password,
                    &signing.key_alias,
                    &signing.key_password,
                    &signing.certpath,
                    &signing.profile,
                    &signing.sign_alg,
                )
                .map_err(|e| format!("Sign failed ({}): {e}", declaration.name))?;
                record_artifact(&signed);
                println!("✓ signed {}", signed.display());
                signed_hqfs.push((declaration.name.clone(), signed));
            }
        }
    }

    // APPQF containers: only signed HQFs, and every input must agree on bundle/version/patch
    // fields; `patch_pack::pack_appqf` validates before it writes a single entry.
    for appqf in &appqfs {
        let paths: Vec<PathBuf> = appqf
            .patches
            .iter()
            .map(|name| {
                signed_hqfs
                    .iter()
                    .find(|(patch, _)| patch == name)
                    .map(|(_, path)| path.clone())
                    .ok_or_else(|| {
                        format!(
                            "[app.appqf] '{}': patch '{}' has no signed HQF (missing signing?)",
                            appqf.name, name
                        )
                    })
            })
            .collect::<Result<_, String>>()?;
        let out = build_dir.join(format!("{}.appqf", appqf.name));
        patch_pack::pack_appqf(&paths, &out)?;
        record_artifact(&out);
        println!("✓ packed {}", out.display());
    }

    // More than one HAP: assemble the application container from the built packages, then sign
    // the container with the same materials (`sign-app` in the reference). The per-package
    // signatures above are independent of it.
    let app_unsigned = if assembles_app(&packages) {
        Some(assemble_app(
            project,
            &product_name,
            app,
            &packed,
            pack_res.as_deref(),
        )?)
    } else {
        None
    };
    if let (Some(unsigned), Some(signing)) = (&app_unsigned, signing) {
        if !signing.passwords_look_encoded() {
            let signed_app = sign_artifact(project, &product_name, signing, unsigned)?;
            record_artifact(&signed_app);
            println!("✓ signed {}", signed_app.display());
        }
    }

    let (first_plan, first_unsigned) = &packed[0];
    let first_signed = signed.first().cloned();
    let answered = first_signed.as_deref().unwrap_or(first_unsigned);
    let (bytes, sha256) = digest(answered)?;
    let entries = archive_entries(answered)
        .ok()
        .map(|entries| u64::try_from(entries).unwrap_or(u64::MAX));
    Ok(PackOutcome {
        product: product_name,
        package: first_plan.name.clone(),
        unsigned: first_unsigned.clone(),
        signed: first_signed,
        bytes,
        sha256,
        entries,
    })
}

/// The `libs/` directory of one declared module's build output.
///
/// The HNP payload copies `<out_dir>/libs/<abi>/*.so`; a module that produces no package or has
/// no native libs is named in the error instead of yielding an empty `libs/` tree.
fn plan_lib_root(module: &str, plans: &[PlannedPack]) -> Result<PathBuf, String> {
    let Some(plan) = plans.iter().find(|plan| plan.name == module) else {
        return Err(format!(
            "[app.hnp]: module '{module}' produces no package (declared: {})",
            plans
                .iter()
                .map(|plan| plan.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    Ok(plan.out_dir.join("libs"))
}

/// Add this module's packages to `module.hnpPackages` and stage the rewritten manifest for
/// `hap_pack`. The reference schema requires `{package, type}`; `package` is relative to the
/// ABI directory (`hnp/<abi>/<package>`), `type` selects the public/private install root.
fn declare_hnp_packages(
    source: &Path,
    staged: &Path,
    declarations: &[&hnp_pack::HnpDeclaration],
) -> Result<(), String> {
    let text =
        std::fs::read_to_string(source).map_err(|e| format!("read {}: {e}", source.display()))?;
    let mut manifest: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: module.json is not JSON: {e}", source.display()))?;
    let module = manifest
        .get_mut("module")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| format!("{}: no `module` object", source.display()))?;
    let packages = module
        .entry("hnpPackages")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    let packages = packages
        .as_array_mut()
        .ok_or_else(|| format!("{}: module.hnpPackages is not an array", source.display()))?;
    for declaration in declarations {
        let package = format!("{}.hnp", declaration.name);
        let entry = serde_json::json!({
            "package": package,
            "type": declaration.package_type,
        });
        match packages
            .iter_mut()
            .find(|existing| existing.get("package").and_then(|v| v.as_str()) == Some(&package))
        {
            Some(existing) => *existing = entry,
            None => packages.push(entry),
        }
    }
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(
        staged,
        serde_json::to_vec(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("write {}: {e}", staged.display()))
}

/// Assemble `<name>-<product>-unsigned.app` from the built packages and the app-level
/// pack.info merged from their own.
fn assemble_app(
    project: &Path,
    product: &str,
    app: &crate::support::config::AppFields,
    packed: &[(PlannedPack, PathBuf)],
    pack_res: Option<&Path>,
) -> Result<PathBuf, String> {
    let build_dir = project.join("build");
    let infos: Vec<PathBuf> = packed
        .iter()
        .map(|(plan, _)| plan.out_dir.join("pack.info"))
        .collect();
    let merged = app_pack::merge_pack_info(&infos)?;
    let app_pack_info = build_dir.join("pack.info");
    app_pack::write_pack_info(&merged, &app_pack_info)?;
    record_artifact(&app_pack_info);
    println!("✓ merged {}", app_pack_info.display());

    let packages: Vec<app_pack::AppPackage> = packed
        .iter()
        .map(|(_, unsigned)| {
            let facts = app_pack::package_facts(unsigned)?;
            Ok(app_pack::AppPackage {
                path: unsigned.clone(),
                entry: app_pack::entry_name(unsigned),
                debug: facts.debug,
            })
        })
        .collect::<Result<_, String>>()?;

    let unsigned = build_dir.join(format!("{}-{}-unsigned.app", app_name(app), product));
    app_pack::pack(&packages, &app_pack_info, pack_res, &unsigned)?;
    record_artifact(&unsigned);
    println!("✓ packed {}", unsigned.display());
    Ok(unsigned)
}

/// Sign the app container with the declared materials — the same `native_sign` implementation
/// `sign_app` uses for packages, so the app carries the same identity.
fn sign_artifact(
    project: &Path,
    product: &str,
    signing: &crate::support::config::SigningConfig,
    unsigned: &Path,
) -> Result<PathBuf, String> {
    let materials = crate::sign::native_sign::LocalSign {
        store_file: Path::new(&signing.store_file),
        store_password: &signing.store_password,
        key_alias: &signing.key_alias,
        key_password: &signing.key_password,
        cert_chain: Path::new(&signing.certpath),
        profile: Path::new(&signing.profile),
        sign_alg: &signing.sign_alg,
    };
    let output = crate::sign::package::output_dir(project, product);
    let signed = output.join(
        crate::sign::package::signed_sibling(unsigned)
            .file_name()
            .map(|name| name.to_owned())
            .unwrap_or_default(),
    );
    crate::sign::native_sign::sign_package(&materials, unsigned, &signed)
        .map_err(|e| format!("Sign app failed: {e}"))?;
    if !signed.is_file() {
        return Err(format!(
            "signing reported success but {} is missing",
            signed.display()
        ));
    }
    Ok(signed)
}

/// Record one package this command wrote on the FFI report, in the units the contract's
/// `artifacts` list carries. The FFI batch owns the outlet; pack only fills it.
fn record_artifact(path: &Path) {
    let bytes = path.metadata().map(|meta| meta.len()).unwrap_or(0);
    crate::ffi::report::artifact(&reported_path(path), bytes);
}

/// The path an envelope shows: project-relative without a leading `./`.
fn reported_path(path: &Path) -> String {
    let shown = path.display().to_string();
    shown.strip_prefix("./").unwrap_or(&shown).to_string()
}

/// Size and SHA-256 of one artifact, the two facts a later report can verify.
fn digest(path: &Path) -> Result<(u64, String), String> {
    use sha2::{Digest, Sha256};
    let body = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&body);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((body.len() as u64, hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, is_hsp: bool) -> (String, bool) {
        (name.to_string(), is_hsp)
    }

    fn module_config(text: &str) -> crate::support::config::ModuleConfig {
        toml::from_str(text).expect("module config")
    }

    #[test]
    fn a_shared_module_is_planned_from_its_own_output_directory() {
        let packages = [package("entry", false), package("shared", true)];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].name, "entry");
        assert_eq!(plans[0].out_dir, Path::new("build/hvolt-out"));
        assert_eq!(plans[0].extension(), "hap");
        assert_eq!(plans[1].name, "shared");
        assert_eq!(plans[1].out_dir, Path::new("build/hvolt-out/shared"));
        assert_eq!(plans[1].extension(), "hsp");
    }

    #[test]
    fn a_shared_member_is_packed_in_hsp_mode_and_a_hap_in_hap_mode() {
        let packages = [package("entry", false), package("shared", true)];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        assert_eq!(pack_mode(&plans[0]), PackMode::Hap);
        assert_eq!(pack_mode(&plans[1]), PackMode::Hsp);
    }

    #[test]
    fn every_shared_module_is_planned_not_only_the_first() {
        let packages = [
            package("entry", false),
            package("shared", true),
            package("shared2", true),
        ];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        let face: Vec<(&str, &str)> = plans
            .iter()
            .map(|plan| (plan.name.as_str(), plan.extension()))
            .collect();
        assert_eq!(
            face,
            vec![("entry", "hap"), ("shared", "hsp"), ("shared2", "hsp")]
        );
    }

    #[test]
    fn a_leading_shared_module_keeps_the_root_output_directory_like_the_build() {
        let packages = [package("shared", true), package("entry", false)];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        assert_eq!(plans[0].out_dir, Path::new("build/hvolt-out"));
        assert_eq!(plans[0].extension(), "hsp");
        assert_eq!(plans[1].out_dir, Path::new("build/hvolt-out/entry"));
    }

    #[test]
    fn a_har_member_is_not_a_package() {
        let modules = vec![
            (
                "src".to_string(),
                module_config(
                    "[module]\nname = \"entry\"\ndevice_types = [\"phone\"]\n\
                     entry = \"EntryAbility.ets\"\n",
                ),
            ),
            (
                "mylib".to_string(),
                module_config(
                    "[module]\nname = \"mylib\"\ntype = \"har\"\ndevice_types = [\"phone\"]\n",
                ),
            ),
            (
                "shared".to_string(),
                module_config(
                    "[module]\nname = \"shared\"\ntype = \"shared\"\ndevice_types = [\"phone\"]\n",
                ),
            ),
        ];
        assert_eq!(
            declared_packages(&modules),
            vec![package("entry", false), package("shared", true)]
        );
    }

    #[test]
    fn an_app_is_assembled_only_when_more_than_one_hap_is_declared() {
        assert!(!assembles_app(&[
            package("entry", false),
            package("shared", true)
        ]));
        assert!(!assembles_app(&[package("shared", true)]));
        assert!(assembles_app(&[
            package("entry", false),
            package("entry2", false)
        ]));
        assert!(assembles_app(&[
            package("entry", false),
            package("entry2", false),
            package("shared", true)
        ]));
    }

    #[test]
    fn the_app_artifact_is_named_after_the_declared_project_name() {
        let mut app = crate::support::config::AppConfig::default_for("demo").app;
        app.name = "demo".to_string();
        assert_eq!(app_name(&app), "demo");
        app.name.clear();
        assert_eq!(app_name(&app), "com.example.demo");
    }

    #[test]
    fn an_hnp_module_resolves_to_its_built_lib_directory() {
        let plans = vec![
            PlannedPack {
                name: "entry".to_string(),
                is_hsp: false,
                out_dir: PathBuf::from("build/hvolt-out"),
            },
            PlannedPack {
                name: "shared".to_string(),
                is_hsp: true,
                out_dir: PathBuf::from("build/hvolt-out/shared"),
            },
        ];
        assert_eq!(
            plan_lib_root("entry", &plans).unwrap(),
            Path::new("build/hvolt-out/libs")
        );
        assert_eq!(
            plan_lib_root("shared", &plans).unwrap(),
            Path::new("build/hvolt-out/shared/libs")
        );
        let error = plan_lib_root("missing", &plans).unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert!(error.contains("entry, shared"), "{error}");
    }

    #[test]
    fn reported_paths_drop_the_projects_leading_dot() {
        assert_eq!(
            reported_path(Path::new("./build/entry-unsigned.hap")),
            "build/entry-unsigned.hap"
        );
        assert_eq!(
            reported_path(Path::new("output/shared-signed.hsp")),
            "output/shared-signed.hsp"
        );
    }
    // --- the tool mode face (`app_packing_tool` / `app_unpacking_tool`) --------------------

    fn scratch(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-cli-pack-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    fn write(path: &Path, body: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, body).expect("write");
    }

    /// One package's parts, laid out the way `hvolt build` leaves them.
    struct Parts {
        module_json: PathBuf,
        index: PathBuf,
        resources: PathBuf,
        libs: PathBuf,
        ets: PathBuf,
        pack_info: PathBuf,
        pkg_context: PathBuf,
        rpcid: Option<PathBuf>,
    }

    fn parts(root: &Path, module: &str, shared: bool, abis: &[&str], rpcid: bool) -> Parts {
        let dir = root.join("src");
        let module_type = if shared { "shared" } else { "entry" };
        let manifest = serde_json::json!({
            "app": {
                "bundleName": "com.example.demo",
                "bundleType": "app",
                "versionCode": 1000000,
                "versionName": "1.0.0",
            },
            "module": {"name": module, "type": module_type, "deviceTypes": ["default"]},
        });
        let module_json = dir.join("module.json");
        write(&module_json, manifest.to_string().as_bytes());
        let index = dir.join("resources.index");
        write(&index, b"index");
        let resources = dir.join("resources");
        write(
            &resources.join("base/element/string.json"),
            br#"{ "string": [ { "name": "app_name", "value": "demo" } ] }"#,
        );
        let libs = dir.join("libs");
        for abi in abis {
            write(&libs.join(abi).join("libentry.so"), b"\x7fELF");
        }
        let ets = dir.join("ets");
        write(&ets.join("modules.abc"), b"abc");
        let pack_info = dir.join("pack.info");
        write(
            &pack_info,
            serde_json::json!({
                "summary": {
                    "app": {"bundleName": "com.example.demo", "bundleType": "app",
                            "version": {"code": 1000000, "name": "1.0.0"}},
                    "modules": [{
                        "deviceType": ["default"],
                        "distro": {"moduleType": module_type, "installationFree": false,
                                    "deliveryWithInstall": true, "moduleName": module},
                        "apiVersion": {"compatible": 12, "target": 12, "releaseType": "Release1"},
                    }],
                },
                "packages": [{"deviceType": ["default"], "moduleType": module_type,
                              "name": format!("{module}-default")}],
            })
            .to_string()
            .as_bytes(),
        );
        let pkg_context = dir.join("pkgContextInfo.json");
        write(&pkg_context, br#"{"entry":"entry"}"#);
        let rpcid = rpcid.then(|| {
            let path = dir.join("rpcid.sc");
            write(&path, b"rpcid");
            path
        });
        Parts {
            module_json,
            index,
            resources,
            libs,
            ets,
            pack_info,
            pkg_context,
            rpcid,
        }
    }

    fn hap_args(parts: &Parts, mode: &str, out: &Path) -> ToolArgs {
        ToolArgs {
            mode: Some(mode.to_string()),
            out_path: Some(out.to_path_buf()),
            json_path: Some(parts.module_json.clone()),
            index_path: Some(parts.index.clone()),
            resources_path: Some(parts.resources.clone()),
            lib_path: Some(parts.libs.clone()),
            ets_path: Some(parts.ets.clone()),
            pack_info_path: Some(parts.pack_info.clone()),
            pkg_context_path: Some(parts.pkg_context.clone()),
            rpcid_path: parts.rpcid.clone(),
            force: Some("true".to_string()),
            ..ToolArgs::default()
        }
    }

    #[test]
    fn replay_is_the_flagless_default_and_a_mode_is_required_with_flags() {
        assert!(ToolArgs::default().is_replay());
        let mut with_mode = ToolArgs {
            mode: Some("hap".to_string()),
            ..ToolArgs::default()
        };
        assert!(!with_mode.is_replay());
        assert!(!ToolArgs {
            unpack: true,
            ..ToolArgs::default()
        }
        .is_replay());
        with_mode.mode = None;
        with_mode.out_path = Some(PathBuf::from("out.hap"));
        assert!(!with_mode.is_replay());
        let error = run_tool(&with_mode).unwrap_err();
        assert!(error.contains("--out-path: --mode is required"), "{error}");
    }

    #[test]
    fn an_unknown_mode_names_the_known_ones() {
        let tool = ToolArgs {
            mode: Some("hsp2".to_string()),
            ..ToolArgs::default()
        };
        let error = run_tool(&tool).unwrap_err();
        assert!(error.contains("versionNormalize"), "{error}");
        assert!(error.contains("--unpack"), "{error}");
    }

    #[test]
    fn a_packing_mode_refuses_an_unpacking_flag() {
        let root = scratch("refuse-flag");
        let parts = parts(&root, "entry", false, &[], false);
        let mut args = hap_args(&parts, "hap", &root.join("entry.hap"));
        args.rpcid = Some("true".to_string());
        let error = run_tool(&args).unwrap_err();
        assert_eq!(error, "--rpcid is not a hap mode flag");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn hap_mode_packs_from_parts_and_unpack_splits_by_abi() {
        let root = scratch("hap-roundtrip");
        let parts = parts(&root, "entry", false, &["arm64-v8a", "x86_64"], true);
        let hap = root.join("entry.hap");
        run_tool(&hap_args(&parts, "hap", &hap)).expect("pack hap");
        assert!(hap.is_file());
        let packed_entries = archive_entries(&hap).expect("entries");
        assert!(packed_entries >= 6, "{packed_entries}");

        // `--force` defaults to false: an existing output is refused with the upstream code.
        let mut again = hap_args(&parts, "hap", &hap);
        again.force = None;
        let error = run_tool(&again).unwrap_err();
        assert!(error.contains("10011018"), "{error}");
        run_tool(&hap_args(&parts, "hap", &hap)).expect("force pack");

        // plain unpack: every entry lands under --out-path.
        let out = root.join("unpacked");
        let unpack = ToolArgs {
            mode: Some("hap".to_string()),
            unpack: true,
            out_path: Some(out.clone()),
            hap_path: Some(hap.display().to_string()),
            force: Some("true".to_string()),
            ..ToolArgs::default()
        };
        run_tool(&unpack).expect("unpack");
        assert!(out.join("module.json").is_file());
        assert!(out.join("ets/modules.abc").is_file());

        // `--libs true --cpu-abis`: one small package per named ABI.
        let split = root.join("split");
        let split_args = ToolArgs {
            mode: Some("hap".to_string()),
            unpack: true,
            out_path: Some(split.clone()),
            hap_path: Some(hap.display().to_string()),
            libs: Some("true".to_string()),
            cpu_abis: Some("arm64-v8a".to_string()),
            force: Some("true".to_string()),
            ..ToolArgs::default()
        };
        run_tool(&split_args).expect("unpack by abi");
        assert!(split.join("arm64-v8a").join("entry.hap").is_file());
        assert!(
            !split.join("x86_64").exists(),
            "--cpu-abis narrowed the split"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unpack_rpcid_extracts_only_the_root_file() {
        let root = scratch("unpack-rpcid");
        let parts = parts(&root, "entry", false, &[], true);
        let hap = root.join("entry.hap");
        run_tool(&hap_args(&parts, "hap", &hap)).expect("pack hap");
        let out = root.join("rpcid-out");
        run_tool(&ToolArgs {
            mode: Some("hap".to_string()),
            unpack: true,
            out_path: Some(out.clone()),
            hap_path: Some(hap.display().to_string()),
            rpcid: Some("true".to_string()),
            force: Some("true".to_string()),
            ..ToolArgs::default()
        })
        .expect("unpack rpcid");
        assert!(out.join("rpcid.sc").is_file());
        assert!(!out.join("module.json").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn app_mode_assembles_the_built_packages() {
        let root = scratch("app-mode");
        let first = parts(&root.join("a"), "entry", false, &[], false);
        let second = parts(&root.join("b"), "entry2", false, &[], false);
        let hap_one = root.join("entry.hap");
        let hap_two = root.join("entry2.hap");
        run_tool(&hap_args(&first, "hap", &hap_one)).expect("entry hap");
        run_tool(&hap_args(&second, "hap", &hap_two)).expect("entry2 hap");

        let app_info = root.join("app/info/pack.info");
        write(
            &app_info,
            serde_json::json!({
                "summary": {"app": {"bundleName": "com.example.demo", "bundleType": "app",
                                    "version": {"code": 1000000, "name": "1.0.0"}},
                            "modules": []},
                "packages": [],
            })
            .to_string()
            .as_bytes(),
        );
        let app = root.join("demo-default-unsigned.app");
        let args = ToolArgs {
            mode: Some("app".to_string()),
            out_path: Some(app.clone()),
            hap_path: Some(format!("{},{}", hap_one.display(), hap_two.display())),
            pack_info_path: Some(app_info),
            force: Some("true".to_string()),
            ..ToolArgs::default()
        };
        run_tool(&args).expect("app");

        let file = std::fs::File::open(&app).expect("app file");
        let mut archive = zip::ZipArchive::new(file).expect("app zip");
        let mut names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["entry.hap", "entry2.hap", "pack.info"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn multi_app_mode_collects_the_two_lists() {
        let root = scratch("multiapp");
        let hap_parts = parts(&root.join("a"), "entry", false, &[], false);
        let hsp_parts = parts(&root.join("b"), "shared", true, &[], false);
        let hap = root.join("entry.hap");
        let hsp = root.join("shared.hsp");
        run_tool(&hap_args(&hap_parts, "hap", &hap)).expect("entry hap");
        run_tool(&hap_args(&hsp_parts, "hsp", &hsp)).expect("shared hsp");
        let out = root.join("multi.app");
        run_tool(&ToolArgs {
            mode: Some("multiApp".to_string()),
            out_path: Some(out.clone()),
            hap_list: Some(hap.display().to_string()),
            hsp_list: Some(hsp.display().to_string()),
            force: Some("true".to_string()),
            ..ToolArgs::default()
        })
        .expect("multiApp");
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn normalize_modes_run_through_the_cli_face() {
        let root = scratch("normalize");
        let parts = parts(&root, "entry", false, &[], false);
        let hap = root.join("entry.hap");
        run_tool(&hap_args(&parts, "hap", &hap)).expect("pack hap");
        let out = root.join("normalized");
        run_tool(&ToolArgs {
            mode: Some("versionNormalize".to_string()),
            out_path: Some(out.clone()),
            input_list: Some(hap.display().to_string()),
            version_code: Some("1000005".to_string()),
            version_name: Some("2.0.0".to_string()),
            ..ToolArgs::default()
        })
        .expect("versionNormalize");
        assert!(out.join("entry.hap").is_file());
        assert!(out.join("version_record.json").is_file());
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(out.join("version_record.json")).expect("record"),
        )
        .expect("record json");
        assert_eq!(manifest[0]["originVersionCode"].as_u64(), Some(1000000));

        // a lower version code names the module and fails with the upstream code
        let error = run_tool(&ToolArgs {
            mode: Some("versionNormalize".to_string()),
            out_path: Some(root.join("lower")),
            input_list: Some(hap.display().to_string()),
            version_code: Some("1".to_string()),
            version_name: Some("0.0.1".to_string()),
            ..ToolArgs::default()
        })
        .unwrap_err();
        assert!(error.contains("10012040"), "{error}");

        // an unknown flag for the mode is refused by name
        let error = run_tool(&ToolArgs {
            mode: Some("versionNormalize".to_string()),
            out_path: Some(root.join("flags")),
            input_list: Some(hap.display().to_string()),
            version_code: Some("1000005".to_string()),
            version_name: Some("2.0.0".to_string()),
            libs: Some("true".to_string()),
            ..ToolArgs::default()
        })
        .unwrap_err();
        assert_eq!(error, "--libs is not a versionNormalize mode flag");
        let _ = std::fs::remove_dir_all(root);
    }
}
