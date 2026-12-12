// SDK detection and management. hvolt compiles with its own chain.

use std::fs;
use std::path::{Path, PathBuf};

/// supportVersion for HarmonyOS SDK API (from DevEco Studio oh-config.json)
const SDK_SUPPORT_VERSION: &str = "26.0-ohos-single-1";

pub struct SdkEnv {
    /// Root of the resolved HarmonyOS SDK. Everything hvolt compiles with
    /// (es2abc, restool, the ArkTS declaration files) lives under it.
    pub ohos_sdk: PathBuf,
}

// ─── Global config ────────────────────────────────────────────────

use serde::{Deserialize, Serialize};

/// User's runtime config stored in ~/.hvolt/config.json
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct GlobalConfig {
    #[serde(default)]
    sdk_path: String,
    /// Persistent install target (device serial or ip:port), recorded by
    /// `hvolt device connect`. Used by push/run when no explicit device given.
    #[serde(default)]
    pub(crate) device_target: String,
    /// getSdkList supportVersion override (e.g. "27.0-ohos-single-1" once the
    /// API adds a newer SDK generation). Empty = hvolt's built-in default.
    #[serde(default)]
    pub(crate) sdk_support_version: String,
    /// Device host for cross-machine install ("user@ip[:port]").
    /// When set, push/run ship the signed HAP via scp and drive the
    /// device with that host's hdc (build host has no USB device).
    #[serde(default)]
    pub(crate) device_host: String,
    /// Absolute path of hdc ON THE DEVICE HOST (paired with device_host).
    #[serde(default)]
    pub(crate) device_hdc: String,
}

pub(crate) fn home_dir() -> PathBuf {
    crate::support::platform::home_dir()
}

fn global_config_path() -> PathBuf {
    home_dir().join(".hvolt").join("config.json")
}

/// Read config from an explicit path.
///
/// Missing file (or empty file) = defaults. Unreadable / unparsable = Err.
/// The distinction is the whole point: the old lenient loader made "corrupt"
/// indistinguishable from "unset", so any write path (config set/unset)
/// saved a default-filled struct and WIPED every field the user had set
/// (measured: sdk_path=/real/sdk vanished after `config set java_home`).
pub(crate) fn load_global_config_from(path: &std::path::Path) -> Result<GlobalConfig, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(GlobalConfig::default()),
        Err(e) => return Err(format!("cannot read {}: {}", path.display(), e)),
    };
    if text.trim().is_empty() {
        return Ok(GlobalConfig::default());
    }
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "{} is not valid config JSON: {} — fix or delete that file; \
             refusing to treat it as empty because saving would erase the other keys",
            path.display(),
            e
        )
    })
}

/// Strict loader used by WRITE paths: an existing-but-corrupt config aborts
/// the command instead of being silently replaced by defaults.
pub(crate) fn load_global_config_checked() -> Result<GlobalConfig, String> {
    load_global_config_from(&global_config_path())
}

/// Lenient loader used by READ paths: corrupt config still yields defaults,
/// but never silently — the problem is printed.
pub(crate) fn load_global_config() -> GlobalConfig {
    match load_global_config_checked() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("⚠ {}", e);
            GlobalConfig::default()
        }
    }
}

/// Default SDK store location: ~/.hvolt/sdk.
pub(crate) fn sdk_store_home() -> PathBuf {
    home_dir().join(".hvolt").join("sdk")
}

pub(crate) fn save_global_config(cfg: &GlobalConfig) -> Result<(), String> {
    let path = global_config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir: {}", e))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| format!("write: {}", e))?;
    Ok(())
}

// ─── CLI entry points ─────────────────────────────────────────────

pub fn config_get() {
    let cfg = load_global_config();
    println!("hvolt configuration ({})", global_config_path().display());
    println!(
        "  sdk_path  = {}",
        if cfg.sdk_path.is_empty() {
            "(not set)"
        } else {
            &cfg.sdk_path
        }
    );
    println!(
        "  device_target = {}",
        if cfg.device_target.is_empty() {
            "(not set)"
        } else {
            &cfg.device_target
        }
    );
    println!(
        "  sdk_support_version = {}",
        if cfg.sdk_support_version.is_empty() {
            "(default)"
        } else {
            &cfg.sdk_support_version
        }
    );
    println!(
        "  device_host = {}",
        if cfg.device_host.is_empty() {
            "(not set — devices are local)"
        } else {
            &cfg.device_host
        }
    );
    println!(
        "  device_hdc  = {}",
        if cfg.device_hdc.is_empty() {
            "(not set)"
        } else {
            &cfg.device_hdc
        }
    );
}

/// The single key list (set/unset branches must cover it:
/// the error text and the match arms had drifted into two different sets)
pub const CONFIG_KEYS: &[&str] = &[
    "sdk_path",
    "sdk_support_version",
    "device_target",
    "device_host",
    "device_hdc",
];

fn unknown_key(key: &str) -> String {
    format!(
        "Unknown config key '{}'. Valid: {}{}",
        key,
        CONFIG_KEYS.join(", "),
        if key == "node_home" {
            " — 'node_home' was removed: hvolt no longer depends on Node.js"
        } else {
            ""
        }
    )
}

/// Set a configuration key
pub fn config_set(key: &str, value: &str) -> Result<(), String> {
    let mut cfg = load_global_config_checked()?;
    match key {
        "sdk_path" => cfg.sdk_path = value.to_string(),
        "sdk_support_version" => cfg.sdk_support_version = value.to_string(),
        "device_host" => cfg.device_host = value.to_string(),
        "device_hdc" => cfg.device_hdc = value.to_string(),
        "device_target" => cfg.device_target = value.to_string(),
        _ => return Err(unknown_key(key)),
    }
    save_global_config(&cfg)?;
    println!("✓ {} set to {}", key, value);
    Ok(())
}
/// Unset a configuration key
pub fn config_unset(key: &str) -> Result<(), String> {
    let mut cfg = load_global_config_checked()?;
    match key {
        "sdk_path" => cfg.sdk_path = String::new(),
        "sdk_support_version" => cfg.sdk_support_version = String::new(),
        "device_host" => cfg.device_host = String::new(),
        "device_hdc" => cfg.device_hdc = String::new(),
        "device_target" => cfg.device_target = String::new(),
        _ => return Err(unknown_key(key)),
    }
    save_global_config(&cfg)?;
    println!("✓ {} unset", key);
    Ok(())
}

pub fn show_info() {
    let global = load_global_config();
    println!("Global config: {}", global_config_path().display());
    println!(
        "  sdk_path: {}",
        if global.sdk_path.is_empty() {
            "(not set)"
        } else {
            &global.sdk_path
        }
    );

    match detect("") {
        Ok(env) => {
            println!();
            println!("Resolved SDK: {}", env.ohos_sdk.display());
        }
        Err(e) => {
            // "no build chain" must not read as "no SDK": show
            // what IS present, then the single missing link
            println!("Build chain: incomplete — {}", e);
            let store = sdk_store_home();
            if store.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&store) {
                    let vers: Vec<String> = rd
                        .filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|n| n.starts_with('v') && store.join(n).is_dir())
                        .collect();
                    if !vers.is_empty() {
                        println!("SDKs present in store: {}", vers.join(", "));
                    }
                }
            }
            let deveco = Path::new("/Applications/DevEco-Studio.app/Contents/sdk");
            if deveco.is_dir() {
                println!("DevEco SDK found: {} (hvolt can use it — missing pieces above are what to install)", deveco.display());
            }
            println!("Next: `hvolt doctor` for the full picture");
        }
    }
}

pub fn set_sdk(path: &str, global: bool) {
    let p = Path::new(path);
    if !p.exists() {
        crate::support::cli::fail("IO.NOT_FOUND", format!("SDK path does not exist: {path}"));
    }
    if global {
        let mut cfg =
            load_global_config_checked().unwrap_or_else(|e| crate::support::cli::fail("IO", e));
        cfg.sdk_path = path.to_string();
        save_global_config(&cfg).unwrap_or_else(|e| crate::support::cli::fail("IO", e));
        println!("✓ Global SDK set to: {}", path);
    } else {
        let toml_path = Path::new(".").join("hvolt.toml");
        if !toml_path.exists() {
            crate::support::cli::fail(
                "BUILD.CONFIG",
                "no hvolt.toml here — use --global, or run this from a project",
            );
        }
        let content = fs::read_to_string(&toml_path).unwrap_or_default();
        let new_content = if content.contains("sdk_path") {
            let re = regex_lite::Regex::new(r#"sdk_path\s*=\s*"[^"]*""#).unwrap();
            re.replace(&content, format!("sdk_path = \"{}\"", path))
                .to_string()
        } else {
            content.replace("[app]", &format!("[app]\nsdk_path = \"{}\"", path))
        };
        fs::write(&toml_path, new_content)
            .unwrap_or_else(|e| crate::support::cli::fail("IO", format!("write hvolt.toml: {e}")));
        println!("✓ Project SDK set to: {}", path);
    }
}

// ─── SDK detection ────────────────────────────────────────────────

pub fn detect(sdk_path_override: &str) -> Result<SdkEnv, String> {
    let ohos_sdk = find_ohos_sdk(sdk_path_override)?;
    Ok(SdkEnv { ohos_sdk })
}

/// Root of the hvolt-managed SDK store (`~/.hvolt/sdk`), returned only when it
/// actually carries components: `default/openharmony/ets` or any `v*/openharmony/ets`.
/// The store root is the shape downstream expects — its parent holds `sdk-ohos/`.
pub(crate) fn managed_sdk_root() -> Option<PathBuf> {
    let store = home_dir().join(".hvolt").join("sdk");
    if !store.is_dir() {
        return None;
    }
    if store.join("default/openharmony/ets").is_dir() {
        return Some(store);
    }
    for entry in fs::read_dir(&store).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('v') && entry.path().join("openharmony/ets").is_dir() {
            return Some(store);
        }
    }
    None
}

/// DevEco SDK root, but only when the installation carries components. An
/// uninstalled IDE leaves `<install>/sdk` behind with no components, and that
/// skeleton must not shadow the managed store.
fn deveco_sdk_path(deveco: &Path) -> Option<PathBuf> {
    // Prefer the SDK root that also carries `hms`: pointing DEVECO_SDK_HOME at
    // `<sdk>/default/openharmony` makes an SDK consumer report "SDK component missing" for every
    // runtimeOS=HarmonyOS project, because the HMS components are not under openharmony/.
    let root = deveco.join("sdk");
    let candidates = [
        root.clone(),
        root.join("default"),
        root.join("default/openharmony"),
    ];
    candidates.into_iter().find(|cand| {
        cand.join("ets").is_dir()
            || cand.join("openharmony/ets").is_dir()
            || cand.join("default/openharmony/ets").is_dir()
    })
}

/// SDK component directory only — no tool checks. Used by consumers that need the
/// SDK and nothing else (the language server), where requiring the full toolchain would
/// report an unrelated failure.
pub(crate) fn sdk_dir(toml_override: &str) -> Result<PathBuf, String> {
    find_ohos_sdk(toml_override)
}

/// SDK root resolved through the same order `hvolt build` uses, but without demanding
/// build tools. `doctor` reports this so "DevEco is installed" and "the SDK is missing"
/// stop being told at the same time.
pub(crate) fn discovered_sdk_root(toml_override: &str) -> Option<PathBuf> {
    find_ohos_sdk(toml_override).ok()
}

fn find_ohos_sdk(toml_override: &str) -> Result<PathBuf, String> {
    // 1. hvolt.toml sdk_path
    if !toml_override.is_empty() {
        let p = Path::new(toml_override);
        return if p.exists() {
            Ok(p.to_path_buf())
        } else {
            Err(format!("sdk_path not found: {}", toml_override))
        };
    }
    // 2. Global config
    let global = load_global_config();
    if !global.sdk_path.is_empty() {
        let p = Path::new(&global.sdk_path);
        if p.exists() {
            return Ok(p.to_path_buf());
        }
    }
    // 3. hvolt-managed store (~/.hvolt/sdk): the default version, else the newest
    if let Some(root) = managed_sdk_root() {
        return Ok(root);
    }
    // 4. Env vars
    for var in &["DEVECO_SDK_HOME", "HOS_SDK_HOME", "OHOS_SDK_HOME"] {
        if let Ok(val) = std::env::var(var) {
            let p = Path::new(&val);
            if !val.is_empty() && p.exists() {
                return Ok(p.to_path_buf());
            }
        }
    }
    // 5. DevEco Studio, only when it actually carries components: an uninstalled
    //    IDE leaves an empty skeleton behind, and that skeleton used to win over
    //    the managed store (measured on Windows, 2026-10-18).
    let deveco = Path::new(if crate::support::platform::is_windows() {
        "C:/Program Files/Huawei/DevEco Studio"
    } else {
        "/Applications/DevEco-Studio.app/Contents"
    });
    if let Some(sdk) = deveco_sdk_path(deveco) {
        return Ok(sdk);
    }
    Err(
        "HarmonyOS SDK not found. Run `hvolt sdk download <version>` or `hvolt sdk set <path>`"
            .into(),
    )
}

/// The platform version the installed SDK declares, e.g. `"26.0.0"`.
///
/// The installed SDK is the only source. `ets/oh-uni-package.json` carries `platformVersion`
/// beside the component the build needs, and the version directory's `sdk-pkg.json` carries the
/// same value; both are read here so `compileSdkVersion` follows whichever SDK
/// `hvolt sdk use` made the default instead of naming a platform the machine may not have.
/// `None` means no SDK is installed (the commands that need one report it).
pub fn installed_platform_version() -> Option<String> {
    let root = find_ohos_sdk("").ok()?;
    let platform = crate::build::deps::sdk_facts::platform_root(&root);
    for component in ["ets", "toolchains"] {
        if let Some(version) =
            read_platform_version(&platform.join(component).join("oh-uni-package.json"))
        {
            return Some(version);
        }
    }
    for package in [
        root.join("sdk-pkg.json"),
        root.join("default").join("sdk-pkg.json"),
    ] {
        if let Some(version) = read_platform_version(&package) {
            return Some(version);
        }
    }
    None
}

/// `platformVersion` from an `oh-uni-package.json`, `data.platformVersion` from an
/// `sdk-pkg.json`. A missing, unreadable or empty field answers `None`.
fn read_platform_version(package: &Path) -> Option<String> {
    let text = fs::read_to_string(package).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    ["platformVersion", "data.platformVersion"]
        .iter()
        .find_map(|key| {
            let mut node = &value;
            for part in key.split('.') {
                node = node.get(part)?;
            }
            node.as_str().map(str::trim).filter(|v| !v.is_empty())
        })
        .map(str::to_string)
}

/// The bytecode version the installed SDK's compiler selects for `api` at `sub_api`.
///
/// No SDK metadata file carries the four-part version: `oh-uni-package.json` names
/// `platformVersion` and `sdk-pkg.json` the artifact version, but the bytecode generation is
/// the compiler's own (`GetVersionByApi`). The SDK ships that compiler, so its answer is the
/// SDK's: `es2abc --target-bc-version --target-api-version <api>
/// [--target-api-sub-version <sub>]` prints the exact version the SDK's build writes. Asking
/// the installed SDK is what makes a different SDK follow automatically — hvolt keeps no table
/// that an SDK it was not measured against would invalidate. One process, measured at ~2 ms.
pub fn bytecode_version(api: u32, sub_api: &str) -> Result<[u8; 4], String> {
    let root = find_ohos_sdk("").map_err(|error| {
        format!("{error} (the bytecode version is read from the installed SDK's compiler)")
    })?;
    bytecode_version_in(&root, api, sub_api)
}

/// [`bytecode_version`] for an SDK root the caller already resolved.
///
/// `SdkFacts::detect` is handed the root a build detected, which need not be the one the global
/// chain resolves; asking that root's compiler keeps the package's `virtualMachine` from naming
/// one SDK while its other facts come from another.
pub fn bytecode_version_in(sdk_root: &Path, api: u32, sub_api: &str) -> Result<[u8; 4], String> {
    let es2abc = es2abc_path(sdk_root).ok_or_else(|| {
        format!(
            "installed SDK {} carries no es2abc under openharmony/ets/build-tools/ets-loader/\
             bin/ark — the bytecode version for API {api} cannot be read",
            sdk_root.display()
        )
    })?;
    let mut command = std::process::Command::new(&es2abc);
    command
        .arg("--target-bc-version")
        .arg("--target-api-version")
        .arg(api.to_string());
    if !sub_api.trim().is_empty() {
        command.arg("--target-api-sub-version").arg(sub_api);
    }
    let output = command
        .output()
        .map_err(|error| format!("run {}: {error}", es2abc.display()))?;
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() {
        return Err(format!(
            "{} --target-bc-version --target-api-version {api} failed ({}): {}",
            es2abc.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_bytecode_version(&printed).ok_or_else(|| {
        format!(
            "{} answered {:?} for API {api} — not a four-part bytecode version",
            es2abc.display(),
            printed
        )
    })
}

/// `"24.0.0.0"` → `[24, 0, 0, 0]`; anything that is not exactly four dot-separated bytes
/// (es2abc prints the version alone) answers `None`.
fn parse_bytecode_version(printed: &str) -> Option<[u8; 4]> {
    let mut parts = printed.trim().split('.');
    let mut version = [0u8; 4];
    for slot in version.iter_mut() {
        *slot = parts.next()?.trim().parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(version)
}

/// The `es2abc` the SDK ships, in the layout `sdk/check.rs` requires of a build-ready SDK.
fn es2abc_path(sdk_root: &Path) -> Option<PathBuf> {
    let ark = crate::build::deps::sdk_facts::platform_root(sdk_root)
        .join("ets/build-tools/ets-loader/bin/ark");
    [
        ark.join("build-win").join("bin").join("es2abc.exe"),
        ark.join("build-mac").join("bin").join("es2abc"),
        ark.join("build").join("bin").join("es2abc"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

// ─── SDK version management ────────────────────────────────────────

/// An installed SDK version discovered on disk
#[derive(Debug, Clone)]
pub struct InstalledSdk {
    pub api_version: String,
    pub platform_version: String,
    pub display_name: String,
    pub release_type: String,
    pub version: String,
    pub dir_name: String,
    pub path: PathBuf,
    pub components: Vec<String>,
}

/// Ensure the SDK root has a `default` symlink pointing to the given version directory.
/// `DEVECO_SDK_HOME` must point to the SDK root (parent of `default/`), or consumers
/// fails with "SDK component missing".
fn ensure_default_symlink(sdk_root: &Path, version_dir: &Path) -> Result<(), String> {
    let default_link = sdk_root.join("default");
    // replace only the link hvolt created; a REAL dir at default/ is user data
    match default_link.symlink_metadata() {
        Ok(md) if md.file_type().is_symlink() => {
            #[cfg(unix)]
            {
                let _ = fs::remove_file(&default_link);
            }
            #[cfg(windows)]
            {
                let _ = fs::remove_dir(&default_link);
            }
        }
        Ok(md) if md.is_dir() => {
            // empty real dir from old broken runs is safe to drop; non-empty refuse
            let empty = fs::read_dir(&default_link)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false);
            if empty {
                let _ = fs::remove_dir(&default_link);
            } else {
                return Err(format!(
                    "{} is a real non-empty dir — not overwriting",
                    default_link.display()
                ));
            }
        }
        Ok(_) => {
            let _ = fs::remove_file(&default_link);
        }
        Err(_) => {}
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(version_dir, &default_link)
        .map_err(|e| format!("create default symlink: {}", e))?;
    #[cfg(windows)]
    crate::support::platform::junction(&default_link, version_dir)
        .map_err(|e| format!("create default link: {}", e))?;
    Ok(())
}
/// A remote SDK version available for download
#[derive(Debug, Clone)]
pub struct RemoteSdkVersion {
    pub version: String,
    pub display_name: String,
    pub api_version: String,
    pub release_type: String,
    pub components: Vec<RemoteComponent>,
}

/// A downloadable SDK component within a version
#[derive(Debug, Clone)]
pub struct RemoteComponent {
    pub path: String,
    pub display_name: String,
    pub archive_url: String,
    pub size: u64,
    pub checksum: String,
}

/// Parse sdk-pkg.json from a version directory
fn parse_sdk_pkg(dir: &Path) -> Option<InstalledSdk> {
    let pkg_path = dir.join("sdk-pkg.json");
    if !pkg_path.exists() {
        return None;
    }
    let text = fs::read_to_string(&pkg_path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let data = v.get("data")?;
    let api_version = data.get("apiVersion")?.as_str()?.to_string();
    let platform_version = data.get("platformVersion")?.as_str()?.to_string();
    let display_name = data.get("displayName")?.as_str()?.to_string();
    let version = data.get("version")?.as_str()?.to_string();
    let release_type = data
        .get("releaseType")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Scan openharmony/ subdirectory for components
    let oh = dir.join("openharmony");
    let mut components = Vec::new();
    if oh.exists() && oh.is_dir() {
        if let Ok(entries) = fs::read_dir(&oh) {
            for entry in entries.flatten() {
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !name.starts_with('.') {
                        components.push(name);
                    }
                }
            }
        }
    }
    components.sort();

    let dir_name = dir.file_name()?.to_string_lossy().to_string();
    Some(InstalledSdk {
        api_version,
        platform_version,
        display_name,
        release_type,
        version,
        dir_name,
        path: dir.to_path_buf(),
        components,
    })
}

/// Build the `sdk-ohos/<api>/` view from a version directory's own components.
///
/// `create_ohos_view` takes the remote component list, which an imported SDK does not
/// carry; this walks what the version directory actually holds instead.
fn create_view_from_dir(
    view_dir: &Path,
    version_dir: &Path,
    pkg: &InstalledSdk,
) -> Result<(), String> {
    fs::create_dir_all(view_dir).map_err(|e| format!("mkdir {}: {}", view_dir.display(), e))?;
    for name in &pkg.components {
        let src = version_dir.join("openharmony").join(name);
        if !src.is_dir() {
            continue;
        }
        let dst = view_dir.join(name);
        match dst.symlink_metadata() {
            Ok(md) if md.file_type().is_symlink() => {
                let _ = fs::remove_file(&dst);
            }
            Ok(_) => continue, // a real dir the user put there stays
            Err(_) => {}
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&src, &dst)
            .map_err(|e| format!("link {}: {}", dst.display(), e))?;
    }
    let doc = serde_json::json!({
        "meta": { "version": "1.0.0" },
        "data": {
            "apiVersion": pkg.api_version,
            "displayName": pkg.display_name,
            "path": pkg.api_version,
            "platformVersion": pkg.platform_version,
            "releaseType": pkg.release_type,
            "stage": pkg.release_type,
            "version": pkg.platform_version
        }
    });
    fs::write(
        view_dir.join("sdk-pkg.json"),
        serde_json::to_string_pretty(&doc).map_err(|e| format!("serialize view: {}", e))?,
    )
    .map_err(|e| format!("write view sdk-pkg.json: {}", e))?;
    Ok(())
}

/// Find the DevEco Studio SDK root directory (parent of version dirs).
pub(crate) fn sdk_root() -> Option<PathBuf> {
    // 1. Global config sdk_path
    let global = load_global_config();
    if !global.sdk_path.is_empty() {
        let p = Path::new(&global.sdk_path);
        if p.exists() && (p.join("sdk-pkg.json").exists() || p.join("openharmony").exists()) {
            return p.parent().map(|pp| pp.to_path_buf());
        }
    }
    // 2. User-managed SDK store ~/.hvolt/sdk/
    let user_sdk = home_dir().join(".hvolt").join("sdk");
    if user_sdk.exists() {
        return Some(user_sdk);
    }
    // 3. Auto-detect from DevEco Studio (mac bundle or windows install)
    let mut deveco_roots: Vec<std::path::PathBuf> =
        vec![PathBuf::from("/Applications/DevEco-Studio.app/Contents")];
    if crate::support::platform::is_windows() {
        deveco_roots.push(PathBuf::from("C:/Program Files/Huawei/DevEco Studio"));
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            deveco_roots.push(std::path::Path::new(&l).join("Huawei/DevEcoStudio"));
        }
    }
    for root in deveco_roots {
        let sdk = root.join("sdk");
        if sdk.exists() {
            return Some(sdk);
        }
    }
    // 4. Env vars
    for var in &["DEVECO_SDK_HOME", "HOS_SDK_HOME", "OHOS_SDK_HOME"] {
        if let Ok(val) = std::env::var(var) {
            let p = Path::new(&val);
            if p.exists() {
                return Some(p.to_path_buf());
            }
        }
    }
    None
}

/// List all installed SDK versions
pub fn list_installed() {
    let root = match sdk_root() {
        Some(r) => r,
        None => {
            println!("No SDK installation found. Install DevEco Studio or set SDK path.");
            return;
        }
    };

    let mut versions: Vec<InstalledSdk> = Vec::new();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(sdk) = parse_sdk_pkg(&path) {
                    versions.push(sdk);
                }
            }
        }
    }

    if versions.is_empty() {
        println!("No SDK versions found in {}", root.display());
        return;
    }

    versions.sort_by(|a, b| b.version.cmp(&a.version));
    // One line per version: `v26.0.0.23` and `default` are the same installation seen through
    // a second directory and a symlink. Listing them separately reads as "three installed".
    let mut seen: Vec<(String, String)> = Vec::new();
    versions.retain(|sdk| {
        let key = (sdk.version.clone(), sdk.platform_version.clone());
        if seen.contains(&key) {
            return false;
        }
        seen.push(key);
        true
    });
    println!("Installed SDK versions (in {}):", root.display());
    for (i, sdk) in versions.iter().enumerate() {
        let active_mark = if sdk.dir_name == "default" {
            " *"
        } else {
            "  "
        };
        println!(
            "{}{}. {} ({})",
            active_mark,
            i + 1,
            sdk.display_name,
            sdk.version
        );
        println!(
            "     platform: {}, api: {}, type: {}",
            sdk.platform_version, sdk.api_version, sdk.release_type
        );
        println!("     path: {}", sdk.path.display());
        if !sdk.components.is_empty() {
            println!("     components: {}", sdk.components.join(", "));
        }
    }
    if versions.iter().any(|v| v.dir_name == "default") {
        println!("\n  * default = currently active version (via DevEco Studio)");
    }
}

/// Switch to a specific SDK version by storing its path in global config.
pub fn use_version(version_id: &str) -> Result<(), String> {
    let root = sdk_root().ok_or_else(|| "SDK not found".to_string())?;

    let mut found: Option<InstalledSdk> = None;
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(sdk) = parse_sdk_pkg(&path) {
                    if sdk.version == version_id
                        || sdk.dir_name == version_id
                        || sdk.api_version == version_id
                    {
                        found = Some(sdk);
                        break;
                    }
                }
            }
        }
    }

    let sdk = found.ok_or_else(|| {
        format!(
            "SDK version '{}' not found. Use `hvolt sdk list` to see installed versions.",
            version_id
        )
    })?;

    let version_path = &sdk.path;
    let sdk_root = version_path
        .parent()
        .ok_or_else(|| format!("cannot determine SDK root from {}", version_path.display()))?;

    ensure_default_symlink(sdk_root, version_path)?;

    let mut cfg = load_global_config_checked()?;
    cfg.sdk_path = sdk_root.to_string_lossy().to_string();
    save_global_config(&cfg)?;

    println!(
        "✓ Switched to SDK version {} ({})",
        sdk.version, sdk.display_name
    );
    println!("  Path: {}", version_path.display());
    Ok(())
}
/// Fetch the SDK component list from the remote API.
fn get_sdk_list() -> Result<Vec<serde_json::Value>, String> {
    let url = "https://repo.harmonyos.com/sdkmanager/v5/ohos/getSdkList";

    // API 实测支持的 osType/osArch 组合（2026-10-09 服务器实测）：
    //   darwin:arm64 ✅   linux:x64 ✅   linux:x86_64 ✗(134012 osArch参数异常)
    //   osType=centos/ubuntu/ohos/openharmony ✗(134004 osType参数异常)
    // 此前 linux 借用 darwin 参数是因 osArch 传错值（x86_64）导致的误判——
    // API 实际返回按 osType/osArch 区分平台的构建（linux/x64 的 toolchains 是 ELF 构建）。
    let (os_type, os_arch) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("darwin", "arm64"),
        ("linux", "x86_64") => ("linux", "x64"),
        ("linux", "aarch64") => ("linux", "arm64"),
        ("windows", "x86_64") => ("windows", "x64"),
        _ => {
            return Err(format!(
                "unsupported platform: {} {}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
        }
    };

    let cfg = load_global_config();
    let support_version = if cfg.sdk_support_version.is_empty() {
        SDK_SUPPORT_VERSION.to_string()
    } else {
        cfg.sdk_support_version.clone()
    };
    let body = serde_json::json!({
        "osType": os_type,
        "osArch": os_arch,
        "supportVersion": support_version,
    });

    // The body goes out as a JSON string directly: the earlier @file dance existed
    // only to dodge curl.exe's Windows argv quoting, which no longer applies.
    let response = crate::support::http::agent()
        .post(url)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|e| format!("API request failed: {e}"))?;

    let stdout = response
        .into_string()
        .map_err(|e| format!("read response: {e}"))?;
    let stdout: &str = &stdout;
    let data: Vec<serde_json::Value> = serde_json::from_str(stdout).map_err(|e| {
        format!(
            "parse API response: {} ({})",
            e,
            stdout.chars().take(200).collect::<String>()
        )
    })?;

    Ok(data)
}

/// List available SDK versions from remote.
pub fn list_remote() -> Result<Vec<RemoteSdkVersion>, String> {
    let data = get_sdk_list()?;

    // Group components by version key (apiVersion + version)
    let mut groups: std::collections::BTreeMap<String, Vec<&serde_json::Value>> =
        std::collections::BTreeMap::new();
    for item in &data {
        let api_ver = item["apiVersion"].as_str().unwrap_or("");
        let version = item["version"].as_str().unwrap_or("");
        let _display_name = item["displayName"].as_str().unwrap_or("");
        let key = format!("{}-{}", api_ver, version);
        groups.entry(key).or_default().push(item);
    }

    let mut versions = Vec::new();
    // Reverse order: latest first
    for (_key, items) in groups.iter().rev() {
        let first = items[0];
        let ver = first["version"].as_str().unwrap_or("?").to_string();
        let display = first["displayName"].as_str().unwrap_or("?").to_string();
        let api_ver = first["apiVersion"].as_str().unwrap_or("?").to_string();
        let release_type = first["releaseType"].as_str().unwrap_or("?").to_string();

        let mut seen_paths = std::collections::HashSet::new();
        let mut components = Vec::new();
        for item in items {
            let path = item["path"].as_str().unwrap_or("");
            if !seen_paths.insert(path.to_string()) {
                continue; // deduplicate by path
            }
            let archive = &item["archive"];
            components.push(RemoteComponent {
                path: path.to_string(),
                display_name: item["displayName"].as_str().unwrap_or("").to_string(),
                archive_url: archive["url"].as_str().unwrap_or("").to_string(),
                size: archive["size"].as_str().unwrap_or("0").parse().unwrap_or(0),
                checksum: archive["checksum"].as_str().unwrap_or("").to_string(),
            });
        }
        versions.push(RemoteSdkVersion {
            version: ver,
            display_name: display,
            api_version: api_ver,
            release_type,
            components,
        });
    }

    Ok(versions)
}

/// Download and install a specific SDK version.
/// dry_run: only report components + sizes, touch nothing.
pub fn download_sdk(
    version: &str,
    components_filter: &[String],
    dry_run: bool,
) -> Result<(), String> {
    let versions = list_remote()?;

    // Find matching version (by version string or apiVersion prefix)
    let target = versions
        .iter()
        .find(|v| v.version == version || v.api_version == version)
        .ok_or_else(|| {
            let available: Vec<&str> = versions.iter().map(|v| v.version.as_str()).collect();
            format!(
                "SDK version '{}' not found. Available: {}",
                version,
                available.join(", ")
            )
        })?;

    let to_download = select_components(&target.components, components_filter);
    if to_download.is_empty() {
        let known: Vec<&str> = target.components.iter().map(|c| c.path.as_str()).collect();
        return Err(format!(
            "No matching components to download. Known: {}",
            known.join(", ")
        ));
    }
    let total: u64 = to_download.iter().map(|c| c.size).sum();

    if dry_run {
        println!(
            "SDK {} ({}, {} components, {} total):",
            target.version,
            target.release_type,
            to_download.len(),
            fmt_size(total)
        );
        for c in &to_download {
            println!(
                "  {:<12} {:>10}  {}",
                c.path,
                fmt_size(c.size),
                c.display_name
            );
        }
        let user_sdk = home_dir()
            .join(".hvolt")
            .join("sdk")
            .join(format!("v{}", target.version));
        println!("Would install to: {}", user_sdk.display());
        return Ok(());
    }

    let user_sdk = home_dir().join(".hvolt").join("sdk");
    let version_dir_name = format!("v{}", target.version);
    let target_dir = user_sdk.join(&version_dir_name);

    let present = |c: &RemoteComponent| component_dir(&target_dir, &c.path).is_some();
    if target_dir.join("sdk-pkg.json").exists() {
        if target.components.iter().all(&present) {
            // idempotent convergence: finish whatever an interrupted earlier
            // run left undone (default link / view) instead of refusing
            if let Some(parent) = user_sdk.parent() {
                ensure_default_symlink(&user_sdk, &target_dir)?;
                let ohos_view = parent.join("sdk-ohos").join(&target.api_version);
                let all_refs: Vec<&RemoteComponent> = target.components.iter().collect();
                if let Err(e) = create_ohos_view(&ohos_view, &target_dir, &all_refs) {
                    eprintln!("  ⚠ OpenHarmony runtime view not created: {}", e);
                }
            }
            println!(
                "✓ SDK {} already installed; default/view links converged",
                version
            );
            return Ok(());
        }
        return Err(format!(
            "SDK version {} already installed at {}. Use `hvolt sdk use {}`.",
            version,
            target_dir.display(),
            target.version
        ));
    }

    // A pre-existing dir without sdk-pkg.json = interrupted run: resume into it
    // (partial .tmp files resume per component, extracted ones are skipped).
    fs::create_dir_all(&target_dir).map_err(|e| format!("mkdir: {}", e))?;

    println!(
        "Downloading SDK {} ({}, {} components, {} total)...",
        target.version,
        target.release_type,
        to_download.len(),
        fmt_size(total)
    );

    let mut downloaded: Vec<&RemoteComponent> = Vec::new();
    for component in &to_download {
        if component_dir(&target_dir, &component.path).is_some() {
            println!("  ✓ {} — already extracted, skipping", component.path);
            downloaded.push(component);
            continue;
        }
        download_component(component, &target_dir)?;
        downloaded.push(component);
    }
    let to_download = downloaded;

    // Create openharmony/ directory structure
    // Each component ZIP is already structured: when extracted, toolchains -> toolchains/
    // We need to rename to match the SDK layout convention
    let oh_dir = target_dir.join("openharmony");
    fs::create_dir_all(&oh_dir).map_err(|e| format!("mkdir openharmony: {}", e))?;

    // Move each component dir into openharmony/
    for component in &to_download {
        let src = target_dir.join(&component.path);
        let dst = oh_dir.join(&component.path);
        if src.exists() && !dst.exists() {
            fs::rename(&src, &dst)
                .map_err(|e| format!("move {} to openharmony/: {}", component.path, e))?;
        }
    }

    // Set as default only when THIS becomes a complete package.
    let all_present = target.components.iter().all(&present);
    if all_present {
        // Set as default
        ensure_default_symlink(&user_sdk, &target_dir)?;
    } else {
        let have: Vec<&str> = target
            .components
            .iter()
            .filter(|c| {
                component_dir(&target_dir, &c.path)
                    .map(|p| p.join("oh-uni-package.json").exists() || p.exists())
                    .unwrap_or(false)
            })
            .map(|c| c.path.as_str())
            .collect();
        println!(
            "  ⚠ partial install ({} of {} components: {}) — default NOT switched;",
            have.len(),
            target.components.len(),
            have.join(",")
        );
        println!("    complete it later with the same `hvolt sdk download {}` (remaining resume automatically)", version);
    }

    // Build the OpenHarmony runtime view alongside the store. Gate: either
    // the full manifest is present, or THIS run's selection is complete
    // (demo-class installs pick 3 of 5 deliberately — refusing to build the
    // view would strand them; links are re-pointed by later downloads and
    // self-healed on remove, so a selected-partial view is safe).
    let selection_present = !to_download.is_empty() && to_download.iter().all(|c| present(c));
    if all_present || selection_present {
        if let Some(parent) = user_sdk.parent() {
            let ohos_view = parent.join("sdk-ohos").join(&target.api_version);
            // ALL components, not just this run's — re-running download with
            // nothing new must still (re)build the view (self-heal path)
            let all_refs: Vec<&RemoteComponent> = target.components.iter().collect();
            if let Err(e) = create_ohos_view(&ohos_view, &target_dir, &all_refs) {
                eprintln!("  ⚠ OpenHarmony runtime view not created: {}", e);
            } else {
                println!(
                    "  ✓ OpenHarmony view: {}",
                    parent.join("sdk-ohos").display()
                );
            }
        }
    }

    // Completeness marker LAST: default+view above succeeded, so re-runs can
    // converge via the already-installed path; a failure before this point
    // leaves the resume entry (no sdk-pkg.json) intact.
    if all_present && !target_dir.join("sdk-pkg.json").exists() {
        let pkg = sdk_pkg_json(&target.api_version, &target.version, &target.release_type);
        fs::write(
            target_dir.join("sdk-pkg.json"),
            serde_json::to_string_pretty(&pkg).map_err(|e| format!("write sdk-pkg.json: {}", e))?,
        )
        .map_err(|e| format!("write sdk-pkg.json: {}", e))?;
    }

    // Update global config
    let mut cfg = load_global_config_checked()?;
    cfg.sdk_path = user_sdk.to_string_lossy().to_string();
    save_global_config(&cfg)?;

    println!(
        "✓ SDK {} downloaded to {}",
        target.version,
        target_dir.display()
    );
    println!(
        "  Components: {}",
        to_download
            .iter()
            .map(|c| c.path.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

/// <root>/{api_version}/{component} -> {sdk version dir}/openharmony/{component}
/// Platform-aware directory link: symlink (unix) or junction (windows).
/// View maintenance uses this rather than a unix-only symlink.
fn link_component(link: PathBuf, target: &Path) -> Result<(), String> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, &link)
        .map_err(|e| format!("link {}: {}", link.display(), e));
    #[cfg(windows)]
    return crate::support::platform::junction(&link, target);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link, target);
        Err("linking unsupported on this platform".into())
    }
}

/// A component tree as the build sees it: `sdk_root/default/openharmony/<comp>`.
///
/// `sdk_root` points at the directory holding version directories and `default` is the
/// symlink to the active one (`ensure_default_symlink`). This is the layout the build path
/// assumes, so a caller names a component and nothing else.
pub(crate) fn component_root(sdk_root: &Path, comp: &str) -> PathBuf {
    sdk_root.join("default/openharmony").join(comp)
}

/// Where a component actually landed for this platform's package shape:
/// `openharmony/<comp>` (linux/darwin zips) or `<comp>` at the version root
/// (some windows zips — measured: native).
pub(crate) fn component_dir(version_dir: &Path, comp: &str) -> Option<PathBuf> {
    let a = version_dir.join("openharmony").join(comp);
    if a.exists() {
        return Some(a);
    }
    let b = version_dir.join(comp);
    if b.exists() {
        return Some(b);
    }
    None
}

fn create_ohos_view(
    view_dir: &Path,
    sdk_version_dir: &Path,
    components: &[&RemoteComponent],
) -> Result<(), String> {
    fs::create_dir_all(view_dir).map_err(|e| format!("mkdir {}: {}", view_dir.display(), e))?;
    for c in components {
        let src = match component_dir(sdk_version_dir, &c.path) {
            Some(p) => p,
            None => continue,
        };
        let dst = view_dir.join(&c.path);
        // Replace only links hvolt created; never touch real dirs or files
        // the user may have placed at the view path.
        match dst.symlink_metadata() {
            Ok(md) if md.file_type().is_symlink() => {
                // directory links (unix symlink-to-dir / Windows junction)
                // must be removed via remove_dir: remove_file fails against
                // a Windows reparse point and left the view stuck (measured)
                #[cfg(unix)]
                {
                    let _ = fs::remove_file(&dst);
                }
                #[cfg(windows)]
                {
                    let _ = fs::remove_dir(&dst);
                }
            }
            Ok(_) => {
                return Err(format!(
                    "{} exists as a real file/dir — not overwriting",
                    dst.display()
                ))
            }
            Err(_) => {} // absent: proceed
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&src, &dst).map_err(|e| format!("link {}: {}", c.path, e))?;
        #[cfg(windows)]
        crate::support::platform::junction(&dst, &src)
            .map_err(|e| format!("link {}: {}", c.path, e))?;
    }
    Ok(())
}

/// Download a single component ZIP, verify checksum, and extract.
/// Resume is attempted first (`-C -`); if the server rejects ranged requests
/// curl fails, the next attempt starts fresh, so a partial download cannot wedge the flow.
fn download_component(component: &RemoteComponent, target_dir: &Path) -> Result<(), String> {
    let label = &component.path;
    println!(
        "  {} ({}) — {}",
        component.display_name,
        component.path,
        fmt_size(component.size)
    );
    println!("    URL: {}", component.archive_url);

    let dest = target_dir.join(format!("_{}.tmp", label));
    let has_partial = dest.exists();

    // attempt 1: resume if a partial file is on disk, else fresh
    let mut outcome =
        crate::support::http::download_to_file(&component.archive_url, &dest, has_partial);

    // resume attempt failed with a partial on disk → server may not accept
    // ranges or the partial is stale: wipe and retry from zero, once.
    if outcome.is_err() && has_partial {
        eprintln!("    resume failed, retrying from scratch...");
        let _ = fs::remove_file(&dest);
        outcome = crate::support::http::download_to_file(&component.archive_url, &dest, false);
    }

    if outcome.is_err() {
        // keep whatever bytes arrived — the next run resumes from them.
        // (checksum gate below still protects integrity)
        return Err(format!(
            "download {} failed (partial kept at {} — rerun to resume)",
            label,
            dest.display()
        ));
    }

    // Verify checksum — pure Rust, always on (partial resume also passes
    // through this gate before extraction)
    if !component.checksum.is_empty() {
        match sha256_file(&dest) {
            Ok(actual) if actual == component.checksum => {}
            Ok(actual) => {
                let _ = fs::remove_file(&dest);
                return Err(format!(
                    "checksum mismatch for {}: expected {}, got {}",
                    label, component.checksum, actual
                ));
            }
            Err(e) => {
                let _ = fs::remove_file(&dest);
                return Err(format!("checksum for {}: {}", label, e));
            }
        }
    }

    // Extract ZIP with the embedded pure-Rust engine (no unzip dependency —
    // Windows hosts don't ship one)
    if let Err(e) = crate::support::platform::extract_zip(&dest, target_dir) {
        let _ = fs::remove_file(&dest);
        return Err(format!("extract {} failed: {}", label, e));
    }

    let _ = fs::remove_file(&dest);
    println!("    ✓ {} ({})", component.display_name, component.path);
    Ok(())
}

/// Filter components by path OR display name; empty filter = all (pure, tested).
pub(crate) fn select_components<'a>(
    all: &'a [RemoteComponent],
    filter: &[String],
) -> Vec<&'a RemoteComponent> {
    if filter.is_empty() {
        return all.iter().collect();
    }
    all.iter()
        .filter(|c| filter.iter().any(|f| f == &c.path || f == &c.display_name))
        .collect()
}

/// Byte count to human string (pure, tested).
pub(crate) fn fmt_size(bytes: u64) -> String {
    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;
    const KB: u64 = 1_000;
    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}
/// Import an existing SDK installation into ~/.hvolt/sdk/.
///
/// Copies an SDK version directory (containing sdk-pkg.json and openharmony/)
/// into the user-managed SDK store, then activates it.
pub fn import_sdk(from_path: &str) -> Result<(), String> {
    let src = std::path::Path::new(from_path);
    if !src.exists() {
        return Err(format!("Path not found: {}", from_path));
    }
    if !src.join("sdk-pkg.json").exists() && !src.join("openharmony").exists() {
        return Err(format!(
            "{} does not look like an SDK version directory\n\
             Expected: sdk-pkg.json and/or openharmony/ subdirectory.\n\
             An SDK version directory looks like:\n  \
               /path/to/sdk/v26.0.0.23/\n  \
               ├── sdk-pkg.json\n  \
               └── openharmony/",
            from_path
        ));
    }

    let user_sdk = home_dir().join(".hvolt").join("sdk");
    fs::create_dir_all(&user_sdk).map_err(|e| format!("mkdir ~/.hvolt/sdk: {}", e))?;

    // Determine version from sdk-pkg.json or directory name
    let version_dir_name = if let Ok(meta_file) = fs::read_to_string(src.join("sdk-pkg.json")) {
        if let Ok(meta) = serde_json::from_str::<serde_json::Value>(&meta_file) {
            if let Some(ver) = meta.pointer("/data/version").and_then(|v| v.as_str()) {
                format!("v{}", ver)
            } else if let Some(path) = meta.pointer("/data/path").and_then(|v| v.as_str()) {
                path.to_string()
            } else {
                let dir = src
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown");
                format!("v{}", dir)
            }
        } else {
            format!(
                "v{}",
                src.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown")
            )
        }
    } else {
        format!(
            "v{}",
            src.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
        )
    };

    let target_dir = user_sdk.join(&version_dir_name);

    if target_dir.exists() {
        return Err(format!(
            "SDK version {} already exists at {}. Remove it first with `hvolt sdk remove`.",
            version_dir_name,
            target_dir.display()
        ));
    }

    // Copy entire SDK version directory
    fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
        fs::create_dir_all(dst).map_err(|e| format!("mkdir: {}", e))?;
        if let Ok(entries) = fs::read_dir(src) {
            for entry in entries.flatten() {
                let entry_path = entry.path();
                let name = entry.file_name();
                let dest_path = dst.join(&name);
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    copy_dir(&entry_path, &dest_path)?;
                } else {
                    fs::copy(&entry_path, &dest_path)
                        .map_err(|e| format!("copy {}: {}", name.to_string_lossy(), e))?;
                }
            }
        }
        Ok(())
    }

    copy_dir(src, &target_dir)?;

    // SDK root = ~/.hvolt/sdk/ (not version dir) — DEVECO_SDK_HOME points at the root
    // to point to a directory containing a `default/` subdirectory.
    let sdk_root = user_sdk;
    ensure_default_symlink(&sdk_root, &target_dir)?;

    // OpenHarmony runtime builds read the store's sibling `sdk-ohos/<api>/` view, which
    // `sdk download` creates. An imported SDK has to get the same view, or those builds
    // fail with `sdk-ohos` missing.
    if let (Some(parent), Some(pkg)) = (sdk_root.parent(), parse_sdk_pkg(&target_dir)) {
        let view = parent.join("sdk-ohos").join(&pkg.api_version);
        if let Err(e) = create_view_from_dir(&view, &target_dir, &pkg) {
            eprintln!("  \u{26a0} OpenHarmony runtime view not created: {}", e);
        }
    }

    let mut cfg = load_global_config_checked()?;
    cfg.sdk_path = sdk_root.to_string_lossy().to_string();
    save_global_config(&cfg)?;

    println!(
        "✓ Imported SDK {} to {}",
        version_dir_name,
        target_dir.display()
    );
    println!("  Use `hvolt sdk use <version>` to switch versions.");
    Ok(())
}

/// Remove an installed SDK version from ~/.hvolt/sdk/.
pub fn remove_version(version: &str) -> Result<(), String> {
    let user_sdk = home_dir().join(".hvolt").join("sdk");
    let version_dir = format!("v{}", version);
    let target_dir = user_sdk.join(&version_dir);

    if !target_dir.exists() {
        return Err(format!(
            "SDK version {} not found at {}",
            version,
            target_dir.display()
        ));
    }

    // Check if this version is currently the active one in global config
    let cfg = load_global_config();
    if !cfg.sdk_path.is_empty() {
        let active = Path::new(&cfg.sdk_path);
        if active.exists() && active == target_dir {
            eprintln!(
                "  (SDK version {} is currently active — clearing from global config)",
                version
            );
            let mut new_cfg = cfg;
            new_cfg.sdk_path = String::new();
            save_global_config(&new_cfg)?;
        }
    }

    // Read the API version BEFORE deleting (the view cleanup needs it)
    let pkg_api = fs::read_to_string(target_dir.join("sdk-pkg.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["data"]["platformVersion"].as_str().map(|s| s.to_string()));

    fs::remove_dir_all(&target_dir)
        .map_err(|e| format!("remove {}: {}", target_dir.display(), e))?;

    // Drop the OpenHarmony runtime view entries that pointed into this version
    // (created by download_sdk; their symlinks would otherwise linger dead).
    // The view dir is SHARED per API level (26.0.0.25 and 26.0.0.38 both live
    // under sdk-ohos/26.0.0) — so prune link-by-link, only removing links
    // whose target died with this version, and never another version's links.
    if let (Some(parent), Some(api)) = (user_sdk.parent(), pkg_api) {
        let view_api = parent.join("sdk-ohos").join(&api);
        if view_api.is_dir() {
            let mut pruned: Vec<String> = Vec::new();
            if let Ok(entries) = fs::read_dir(&view_api) {
                for e in entries.flatten() {
                    let dead = std::fs::canonicalize(e.path()).is_err();
                    if dead {
                        if let Some(n) = e.file_name().to_str() {
                            pruned.push(n.to_string());
                        }
                        // junctions (Windows) are DIRECTORIES to remove_dir;
                        // symlinks (unix) are remove_file. The old unconditional
                        // remove_file left dead junctions behind
                        #[cfg(windows)]
                        {
                            let _ = fs::remove_dir(e.path());
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = fs::remove_file(e.path());
                        }
                    }
                }
            }
            // Re-point pruned components at the newest OTHER installed build of
            // the same API — removing one version must not leave the view of a
            // still-installed version incomplete.
            for comp in &pruned {
                if let Some(src) = newest_component_link(&user_sdk, &api, comp, &[&target_dir]) {
                    link_component(view_api.join(comp), &src)?;
                }
            }
            // backfill components missing from the view entirely (e.g. one
            // pointing at a since-removed build left no entry to prune).
            // NOTE: check link PRESENCE via symlink_metadata — exists() follows
            // links and would treat a dead backfill as absent, deleting the dir.
            for comp in &["ets", "js", "native", "previewer", "toolchains"] {
                if view_api.join(comp).symlink_metadata().is_ok() {
                    continue;
                }
                if let Some(src) = newest_component_link(&user_sdk, &api, comp, &[&target_dir]) {
                    link_component(view_api.join(comp), &src)?;
                }
            }
            if !pruned.is_empty() {
                println!(
                    "  (pruned dead view links {:?}, re-pointed to newest installed build)",
                    pruned
                );
            }
            // nothing left and nothing to backfill → drop the empty view dir
            if fs::read_dir(&view_api)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir_all(&view_api);
            }
        }
    }

    println!(
        "✓ Removed SDK version {} from {}",
        version,
        target_dir.display()
    );
    Ok(())
}

/// Newest installed build (by data.version) whose platformVersion matches
/// `api` and that contains openharmony/{comp}, excluding `skip` dirs.
fn newest_component_link(
    user_sdk: &Path,
    api: &str,
    comp: &str,
    skip: &[&Path],
) -> Option<PathBuf> {
    let mut best: Option<(String, PathBuf)> = None;
    let entries = fs::read_dir(user_sdk).ok()?;
    for e in entries.flatten() {
        let dir = e.path();
        if skip.contains(&dir.as_path()) {
            continue;
        }
        if !dir.is_dir() || dir.file_name().map(|n| n == "default").unwrap_or(false) {
            continue;
        }
        let text = fs::read_to_string(dir.join("sdk-pkg.json")).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        if v["data"]["platformVersion"].as_str() != Some(api) {
            continue;
        }
        if !dir.join("openharmony").join(comp).exists() {
            continue;
        }
        let ver = v["data"]["version"].as_str().unwrap_or("").to_string();
        if best
            .as_ref()
            .map(|(b, _)| ver.as_str() > b.as_str())
            .unwrap_or(true)
        {
            best = Some((ver, dir.join("openharmony").join(comp)));
        }
    }
    best.map(|(_, p)| p)
}

/// Build the sdk-pkg.json content for a downloaded version dir.
/// Format contract (verified against DevEco's bundled SDK and its
/// hos-sdkmanager-common scanner):
///   - meta.version "1.0.0" — in the supported meta-version list; without
///     meta the component dto fails validation.
///   - data.apiVersion is the bare API major ("26"); the getSdkList API
///     returns "26.0.0" for it — split on '.' and take the first component.
///   - data.platformVersion is the dotted platform version ("26.0.0"); for
///     legacy "23"-style api entries (no dot) fall back to the build version.
///   - data.path "HarmonyOS-{platform}" — the scanner's location check passes
///     via the `basename == "default"` rule (SDK root carries a default symlink).
pub(crate) fn sdk_pkg_json(
    api_version: &str,
    version: &str,
    release_type: &str,
) -> serde_json::Value {
    let api_parts: Vec<&str> = api_version.split('.').collect();
    let api_major = api_parts[0];
    let platform_version = if api_parts.len() > 1 {
        api_version.to_string()
    } else {
        version.to_string()
    };
    serde_json::json!({
        "meta": {
            "version": "1.0.0"
        },
        "data": {
            "apiVersion": api_major,
            "version": version,
            "displayName": format!("HarmonyOS {}", platform_version),
            "path": format!("HarmonyOS-{}", platform_version),
            "platformVersion": platform_version,
            "releaseType": release_type,
            "stage": release_type,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bytecode_version_reads_exactly_four_parts() {
        assert_eq!(parse_bytecode_version("24.0.0.0"), Some([24, 0, 0, 0]));
        assert_eq!(parse_bytecode_version(" 12.0.6.0\n"), Some([12, 0, 6, 0]));
        assert_eq!(parse_bytecode_version("12.0.6"), None);
        assert_eq!(parse_bytecode_version("12.0.6.0.1"), None);
        assert_eq!(parse_bytecode_version("ark24.0.0.0"), None);
        assert_eq!(parse_bytecode_version(""), None);
    }

    /// The platform version the helper reports is the one the SDK's own component metadata
    /// declares: the fallback chain (component metadata, then `sdk-pkg.json`) must not drift
    /// from the file the build reads.
    #[test]
    fn the_installed_sdk_reports_its_platform_version() {
        let Ok(root) = find_ohos_sdk("") else {
            println!("skip: no installed SDK");
            return;
        };
        let package =
            crate::build::deps::sdk_facts::platform_root(&root).join("ets/oh-uni-package.json");
        let text = fs::read_to_string(&package).expect("read ets/oh-uni-package.json");
        let value: serde_json::Value = serde_json::from_str(&text).expect("parse metadata");
        let declared = value["platformVersion"]
            .as_str()
            .expect("platformVersion")
            .to_string();
        assert_eq!(installed_platform_version(), Some(declared));
    }

    /// The compiled answer and the SDK's own compiler answer agree, per level: this is the
    /// reading the config supply (`bc_version_for_api`) and the package's `virtualMachine`
    /// both consume. Values printed by SDK 26.0.0.38 on 2026-12-12; an SDK that changes a
    /// level's bytecode version changes these, which is the point of reading them.
    #[test]
    fn the_installed_sdk_answers_the_bytecode_version() {
        let Ok(root) = find_ohos_sdk("") else {
            println!("skip: no installed SDK");
            return;
        };
        let es2abc = es2abc_path(&root).expect("the installed SDK ships es2abc");
        for (api, expected) in [(17u32, [12, 0, 6, 0]), (26, [24, 0, 0, 0])] {
            let output = std::process::Command::new(&es2abc)
                .args([
                    "--target-bc-version",
                    "--target-api-version",
                    &api.to_string(),
                ])
                .output()
                .expect("run es2abc");
            assert!(output.status.success(), "es2abc failed for API {api}");
            let printed = String::from_utf8_lossy(&output.stdout).trim().to_string();
            assert_eq!(parse_bytecode_version(&printed), Some(expected));
            assert_eq!(bytecode_version(api, "beta1"), Ok(expected));
        }
    }

    /// The bytecode version is a function of the SDK tree, not a constant: an SDK whose compiler
    /// answers differently answers differently here. This is the mechanism `hvolt sdk use` relies
    /// on — it repoints `default`, so the tree the reader resolves changes and the value follows.
    #[cfg(unix)]
    #[test]
    fn the_bytecode_version_follows_the_sdk_tree() {
        let root = std::env::temp_dir().join(format!("hvolt-sdk-follow-{}", std::process::id()));
        let platform = root.join("openharmony");
        let ark = platform.join("ets/build-tools/ets-loader/bin/ark/build/bin");
        std::fs::create_dir_all(&ark).expect("create fake SDK tree");
        std::fs::write(
            platform.join("ets/oh-uni-package.json"),
            r#"{"apiVersion":"27","platformVersion":"27.5.0","releaseType":"Release","version":"27.5.0.1"}"#,
        )
        .expect("write fake component metadata");
        let es2abc = ark.join("es2abc");
        std::fs::write(&es2abc, "#!/bin/sh\necho 99.1.2.3\n").expect("write fake es2abc");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&es2abc, std::fs::Permissions::from_mode(0o755))
            .expect("make fake es2abc executable");

        assert_eq!(
            read_platform_version(&platform.join("ets/oh-uni-package.json")),
            Some("27.5.0".to_string())
        );
        assert_eq!(bytecode_version_in(&root, 26, "beta1"), Ok([99, 1, 2, 3]));
        if let Ok(installed) = find_ohos_sdk("") {
            assert_ne!(
                bytecode_version_in(&installed, 26, "beta1"),
                Ok([99, 1, 2, 3])
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sdk_pkg_json_modern_api_entry() {
        // getSdkList 26.0.0.38 returns apiVersion "26.0.0"
        let v = sdk_pkg_json("26.0.0", "26.0.0.38", "Release");
        assert_eq!(v["meta"]["version"], "1.0.0");
        assert_eq!(v["data"]["apiVersion"], "26"); // bare major, NOT "26.0.0"
        assert_eq!(v["data"]["platformVersion"], "26.0.0");
        assert_eq!(v["data"]["path"], "HarmonyOS-26.0.0");
        assert_eq!(v["data"]["version"], "26.0.0.38");
        assert_eq!(v["data"]["stage"], "Release");
    }

    #[test]
    fn sdk_pkg_json_legacy_bare_api() {
        // older entries report apiVersion "23" — platformVersion mirrors build version
        let v = sdk_pkg_json("23", "6.1.0.32", "Release");
        assert_eq!(v["data"]["apiVersion"], "23");
        assert_eq!(v["data"]["platformVersion"], "6.1.0.32");
        assert_eq!(v["data"]["path"], "HarmonyOS-6.1.0.32");
    }

    #[test]
    fn sdk_pkg_json_beta_release_type() {
        let v = sdk_pkg_json("26.0.0", "26.0.0.25", "Beta");
        assert_eq!(v["data"]["releaseType"], "Beta");
        assert_eq!(v["data"]["stage"], "Beta");
    }

    // ─── download UX ───

    #[test]
    fn select_components_by_path_or_display_name() {
        let all: Vec<RemoteComponent> = ["ets", "js", "toolchains"]
            .iter()
            .map(|p| RemoteComponent {
                path: p.to_string(),
                display_name: p.to_uppercase(),
                archive_url: format!("https://x/{}", p),
                size: 100,
                checksum: String::new(),
            })
            .collect();
        // empty filter = all
        assert_eq!(select_components(&all, &[]).len(), 3);
        // by path
        assert_eq!(select_components(&all, &["ets".into()]).len(), 1);
        // by display name
        assert_eq!(select_components(&all, &["TOOLCHAINS".into()]).len(), 1);
        // unknown name selects nothing (caller must report)
        assert_eq!(select_components(&all, &["nope".into()]).len(), 0);
    }

    #[test]
    fn fmt_size_humans() {
        assert_eq!(fmt_size(74454307), "74.5 MB");
        assert_eq!(fmt_size(937100000), "937.1 MB");
        assert_eq!(fmt_size(2_100_000_000), "2.10 GB");
        assert_eq!(fmt_size(1500), "1.5 KB");
        assert_eq!(fmt_size(999), "999 B");
    }

    #[test]
    fn newest_component_link_picks_other_installed_build() {
        // temp store: v26.0.0.25 (native only, to be skipped) + v26.0.0.38 (native+ets)
        let root = std::env::temp_dir().join(format!("hvolt-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mk = |name: &str, ver: &str, comps: &[&str]| {
            let d = root.join(name);
            for c in comps {
                fs::create_dir_all(d.join("openharmony").join(c)).unwrap();
            }
            fs::write(
                d.join("sdk-pkg.json"),
                sdk_pkg_json("26.0.0", ver, "Release").to_string(),
            )
            .unwrap();
            d
        };
        let va = mk("v26.0.0.25", "26.0.0.25", &["native"]);
        let vb = mk("v26.0.0.38", "26.0.0.38", &["native", "ets"]);

        let r = newest_component_link(&root, "26.0.0", "native", &[&va])
            .expect("should re-point to the other build");
        assert!(
            r.starts_with(&vb),
            "pointed at wrong build: {}",
            r.display()
        );

        assert!(
            newest_component_link(&root, "26.0.0", "previewer", &[&vb]).is_none(),
            "component absent everywhere must yield None"
        );
        assert!(
            newest_component_link(&root, "18.0.0", "native", &[&va]).is_none(),
            "other API level must not match"
        );

        let _ = fs::remove_dir_all(&root);
    }
}

/// SHA-256 of a file, hex lowercase.
pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut f = fs::File::open(path).map_err(|e| format!("open: {}", e))?;
    let mut h = <sha2::Sha256 as sha2::Digest>::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("read: {}", e))?;
        if n == 0 {
            break;
        }
        sha2::Digest::update(&mut h, &buf[..n]);
    }
    Ok(format!("{:x}", sha2::Digest::finalize(h)))
}

#[cfg(test)]
mod config_loader_tests {
    use super::*;

    /// missing/empty must be Ok(default); corrupt must be Err —
    /// conflating them is what let a write path erase the user's config.
    #[test]
    fn missing_empty_and_corrupt_are_distinguished() {
        let dir = std::env::temp_dir().join(format!("hvolt-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");

        let _ = std::fs::remove_file(&p);
        assert!(
            load_global_config_from(&p).is_ok(),
            "missing file = default"
        );

        std::fs::write(&p, "   \n").unwrap();
        assert!(load_global_config_from(&p).is_ok(), "empty file = default");

        std::fs::write(&p, "{ this is not json").unwrap();
        assert!(
            load_global_config_from(&p).is_err(),
            "garbage must be an error"
        );

        // valid JSON but a field of the wrong type must NOT silently become defaults
        std::fs::write(&p, r#"{"sdk_path": "/real/sdk", "device_target": ["x"]}"#).unwrap();
        assert!(
            load_global_config_from(&p).is_err(),
            "type mismatch must be an error"
        );

        std::fs::write(&p, r#"{"sdk_path": "/good/sdk"}"#).unwrap();
        assert_eq!(load_global_config_from(&p).unwrap().sdk_path, "/good/sdk");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod sdk_resolution_tests {
    use super::deveco_sdk_path;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("hvolt-sdk-{}-{}", tag, std::process::id()));
        std::fs::remove_dir_all(&p).ok();
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn deveco_skeleton_without_components_is_rejected() {
        let root = scratch("skeleton");
        let deveco = root.join("DevEco Studio");
        std::fs::create_dir_all(deveco.join("sdk")).unwrap();
        assert!(deveco_sdk_path(&deveco).is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    /// The SDK root wins over its `default/openharmony` child: HMS components live beside
    /// openharmony, and handing a consumer the child alone makes runtimeOS=HarmonyOS builds
    /// fail with "SDK component missing".
    #[test]
    fn deveco_install_prefers_the_root_that_carries_hms() {
        let root = scratch("full");
        let deveco = root.join("DevEco Studio");
        std::fs::create_dir_all(deveco.join("sdk/default/openharmony/ets")).unwrap();
        std::fs::create_dir_all(deveco.join("sdk/default/hms")).unwrap();
        let found = deveco_sdk_path(&deveco).expect("component dir");
        assert_eq!(found, deveco.join("sdk"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn deveco_single_tree_install_is_accepted() {
        let root = scratch("single");
        let deveco = root.join("DevEco Studio");
        std::fs::create_dir_all(deveco.join("sdk/openharmony/ets")).unwrap();
        let found = deveco_sdk_path(&deveco).expect("component dir");
        assert!(found.ends_with("sdk"));
        std::fs::remove_dir_all(&root).ok();
    }
}
