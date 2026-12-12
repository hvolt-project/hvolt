// hap: HAP file introspection utilities.
//
// Currently: extract aclPermissions from unsigned HAP's module.json.

use std::fs;
use std::io::Read;
use std::path::Path;

/// Extract aclPermissions from an unsigned HAP's module.json.
#[cfg_attr(not(feature = "agc-local"), allow(dead_code))] // used by the optional AGC backend
pub fn extract_permissions(hap_path: &Path) -> Vec<String> {
    if !hap_path.exists() {
        return vec![];
    }
    let Ok(file) = fs::File::open(hap_path) else {
        return vec![];
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return vec![];
    };
    let Ok(mut entry) = archive.by_name("module.json") else {
        return vec![];
    };
    let mut json_str = String::new();
    if entry.read_to_string(&mut json_str).is_err() {
        return vec![];
    }
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&json_str) else {
        return vec![];
    };
    let perms = match json["module"]["requestPermissions"].as_array() {
        Some(arr) => arr,
        None => return vec![],
    };
    perms
        .iter()
        .filter_map(|p| p["name"].as_str().map(|s| s.to_string()))
        .collect()
}

// ─── package stat (computed from the archive directory) ─────────────

/// Package-side quality data, computed from the archive by `crate::project::check`.
#[derive(Debug, PartialEq)]
pub struct PackageStat {
    /// byte-size threshold the scan ran with, if --stat-file-size was given
    pub size_limit: Option<u64>,
    /// entries over the threshold: (path, bytes) desc by size
    pub over_limit: Vec<(String, u64)>,
    /// duplicate file groups: (pathA, [pathB...], bytes)
    pub duplicates: Vec<(String, Vec<String>, u64)>,
    /// per-suffix totals: (suffix, total bytes, count) desc by total
    pub suffixes: Vec<(String, u64, usize)>,
}

// ─── hap info (pure Rust, no java needed) ───────────────────────────

/// Read the module.json embedded in a (signed or unsigned) HAP and print
/// identity facts straight from the package — the acceptance discipline
/// says trust the package, not build logs.
/// The manifest a package carries: `module.json`, or `bundle-info` in the older layout.
///
/// Both readers below need it, so the archive walk lives here once.
fn read_manifest(hap_path: &Path) -> Result<(serde_json::Value, usize), String> {
    let file = fs::File::open(hap_path).map_err(|e| {
        if hap_path.exists() {
            format!("open {}: {}", hap_path.display(), e)
        } else {
            format!(
                "{} not found — pass a .hap path or run `hvolt build` first",
                hap_path.display()
            )
        }
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("zip: {}", e))?;
    let name = ["module.json", "bundle-info"]
        .iter()
        .find(|n| archive.by_name(n).is_ok())
        .ok_or("module.json not found in hap".to_string())?
        .to_string();
    let n_entries = archive.len();
    let mut entry = archive.by_name(&name).map_err(|e| e.to_string())?;
    let mut raw = String::new();
    entry.read_to_string(&mut raw).map_err(|e| e.to_string())?;
    let j: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("module.json: {}", e))?;
    Ok((j, n_entries))
}

/// bundleName as the package itself declares it.
///
/// Read from the package rather than from a project file: a package that came from elsewhere
/// must have its profile bound to its own identity, and there is no other source for it.
pub fn bundle_name(hap_path: &Path) -> Result<String, String> {
    let (j, _) = read_manifest(hap_path)?;
    let bundle = j["app"]["bundleName"]
        .as_str()
        .or_else(|| j["bundleName"].as_str())
        .or_else(|| j["bundle"]["name"].as_str())
        .ok_or_else(|| "bundleName not found in module.json".to_string())?;
    Ok(bundle.to_string())
}

/// Whether the package already carries a signature block.
///
/// Judged from the archive, not from the file name: an unsigned package may well be named
/// `app-signed.hap`, and refusing to sign it on the strength of its name would be wrong.
/// Report whether the archive carries a signing block, which is what `verify-app` reads.
///
/// The block lives in the zip signing-block area (outside the entry table), not in a `META-INF`
/// entry, so an archive inspection error means "unsigned" rather than a failure: callers gate a
/// push on this answer instead of diagnosing the archive.
pub fn is_signed(hap_path: &Path) -> Result<bool, String> {
    let bytes = fs::read(hap_path).map_err(|e| format!("read {}: {}", hap_path.display(), e))?;
    let Ok(info) = hapsigner::SigningBlockInspector::new(&bytes).inspect() else {
        return Ok(false);
    };
    Ok(has_signature_block(&info.blocks))
}

/// A signing block without the signature entry is not a signed package.
fn has_signature_block(blocks: &[hapsigner::SigningBlockEntry]) -> bool {
    blocks
        .iter()
        .any(|entry| entry.kind() == hapsigner::SigningBlockType::Signature)
}
