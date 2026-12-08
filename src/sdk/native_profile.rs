// sdk/native_profile: versioned SDK facts for the direct native build.
//
// The reference chain inherits these from `ohos.toolchain.cmake`; a direct clang build
// must supply them itself. The values are versioned by SDK family (the first two dotted
// components of `native/oh-uni-package.json`) instead of being scattered constants: an
// unknown family is a hard error with the supported families listed, so a new SDK cannot
// silently change a build through a stale flag set.
//
// Sources: `native/build/cmake/ohos.toolchain.cmake` (26.0.0.38) and the 26.0.0.23
// DevEco SDK. The two families share the flags this profile carries; they differ only in
// how the toolchain re-appends existing linker flags, which does not affect a fresh build.

use std::path::{Path, PathBuf};

/// One ABI the SDK ships a sysroot for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Abi {
    Arm64V8a,
    ArmeabiV7a,
    X86_64,
}

impl Abi {
    pub(crate) fn parse(value: &str) -> Result<Self, String> {
        match value {
            "arm64-v8a" => Ok(Self::Arm64V8a),
            "armeabi-v7a" => Ok(Self::ArmeabiV7a),
            "x86_64" => Ok(Self::X86_64),
            other => Err(format!(
                "unknown ABI `{other}`; the SDK profile supports arm64-v8a, armeabi-v7a and x86_64"
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Arm64V8a => "arm64-v8a",
            Self::ArmeabiV7a => "armeabi-v7a",
            Self::X86_64 => "x86_64",
        }
    }

    pub(crate) fn triple(self) -> &'static str {
        match self {
            Self::Arm64V8a => "aarch64-linux-ohos",
            Self::ArmeabiV7a => "arm-linux-ohos",
            Self::X86_64 => "x86_64-linux-ohos",
        }
    }
}

/// The per-SDK-family flag set. `family` is the first two dotted components of the native
/// component version (`26.0.0.38` -> `26.0`).
struct FlagSet {
    family: &'static str,
    common_cflags: &'static [&'static str],
    debug_cflags: &'static [&'static str],
    release_cflags: &'static [&'static str],
    common_ldflags: &'static [&'static str],
}

/// Common C/C++ flags from `OHOS_C_COMPILER_FLAGS` + the `-D__MUSL__` / `-fPIC` that the
/// toolchain appends. Kept as individual arguments (not one string) so `Command` passes
/// them through without a shell.
const COMMON_CFLAGS: &[&str] = &[
    "-fdata-sections",
    "-ffunction-sections",
    "-funwind-tables",
    "-fstack-protector-strong",
    "-no-canonical-prefixes",
    "-fno-addrsig",
    "-Wa,--noexecstack",
    "-Wformat",
    "-Werror=format-security",
    "-D__MUSL__",
    "-fPIC",
];

const DEBUG_CFLAGS: &[&str] = &["-O0", "-g", "-fno-limit-debug-info"];
const RELEASE_CFLAGS: &[&str] = &["-O2", "-DNDEBUG"];

/// `OHOS_COMMON_LINKER_FLAGS` from the same toolchain file. `--rtlib=compiler-rt` is not
/// cosmetic: omitting it changed the produced `.so` by ~152 KB in the M4 research run.
const COMMON_LDFLAGS: &[&str] = &[
    "--rtlib=compiler-rt",
    "-fuse-ld=lld",
    "-Wl,--build-id=sha1",
    "-Wl,--warn-shared-textrel",
    "-Wl,--fatal-warnings",
    "-lunwind",
    "-Wl,--no-undefined",
    "-Qunused-arguments",
    "-Wl,-z,noexecstack",
];

const FLAG_SETS: &[FlagSet] = &[FlagSet {
    family: "26.0",
    common_cflags: COMMON_CFLAGS,
    debug_cflags: DEBUG_CFLAGS,
    release_cflags: RELEASE_CFLAGS,
    common_ldflags: COMMON_LDFLAGS,
}];

/// The standard libraries the toolchain appends (`CMAKE_CXX_STANDARD_LIBRARIES_INIT "-lm"`).
const STANDARD_LDFLAGS: &[&str] = &["-lm"];

/// SDK-derived facts for one (SDK, ABI) pair.
#[derive(Debug, Clone)]
pub(crate) struct SdkNativeProfile {
    pub(crate) abi: Abi,
    pub(crate) sysroot: PathBuf,
    pub(crate) clang: PathBuf,
    pub(crate) clangxx: PathBuf,
    pub(crate) llvm_strip: PathBuf,
    pub(crate) common_cflags: &'static [&'static str],
    pub(crate) debug_cflags: &'static [&'static str],
    pub(crate) release_cflags: &'static [&'static str],
    pub(crate) common_ldflags: &'static [&'static str],
    /// HarmonyOS SDKs put an extra include root in front of the project includes.
    pub(crate) hms_include: Option<PathBuf>,
}

impl SdkNativeProfile {
    /// Resolve the profile for `sdk_root` and `abi`, failing early when the SDK is
    /// incomplete or the family has no versioned flag set.
    pub(crate) fn resolve(sdk_root: &Path, abi: &str) -> Result<Self, String> {
        let abi = Abi::parse(abi)?;
        let native_root = crate::sdk::manage::component_root(sdk_root, "native");
        let version = read_version(&native_root)?;
        let family = family_of(&version);
        let flags = FLAG_SETS
            .iter()
            .find(|set| set.family == family)
            .ok_or_else(|| {
                let supported: Vec<&str> = FLAG_SETS.iter().map(|set| set.family).collect();
                format!(
                    "no native SDK profile for `{version}` (family `{family}`); supported: {}",
                    supported.join(", ")
                )
            })?;

        let sysroot = native_root.join("sysroot");
        let clang = native_root.join("llvm/bin").join(tool("clang"));
        let clangxx = native_root.join("llvm/bin").join(tool("clang++"));
        let llvm_strip = native_root.join("llvm/bin").join(tool("llvm-strip"));
        let napi_header = sysroot.join("usr/include/napi/native_api.h");
        let napi_lib = sysroot
            .join("usr/lib")
            .join(abi.triple())
            .join("libace_napi.z.so");

        for (label, path) in [
            ("sysroot", &sysroot),
            ("clang", &clang),
            ("clang++", &clangxx),
            ("llvm-strip", &llvm_strip),
            ("NAPI header", &napi_header),
            ("NAPI library", &napi_lib),
        ] {
            if !path.exists() {
                return Err(format!(
                    "SDK native profile {version} is incomplete: {label} not found at {}",
                    path.display()
                ));
            }
        }

        let hms_include = sdk_root.join("default/hms/native/sysroot/usr/include");
        let hms_include = hms_include.is_dir().then_some(hms_include);

        Ok(Self {
            abi,
            sysroot,
            clang,
            clangxx,
            llvm_strip,
            common_cflags: flags.common_cflags,
            debug_cflags: flags.debug_cflags,
            release_cflags: flags.release_cflags,
            common_ldflags: flags.common_ldflags,
            hms_include,
        })
    }

    pub(crate) fn build_cflags(&self, build_type: &str) -> &'static [&'static str] {
        if build_type.eq_ignore_ascii_case("release") {
            self.release_cflags
        } else {
            self.debug_cflags
        }
    }

    /// Linker flags for the selected C++ runtime. `-lm` is always added separately.
    pub(crate) fn stl_ldflags(&self, stl: &str) -> Result<&'static [&'static str], String> {
        match stl {
            "c++_shared" => Ok(&["-lc++"]),
            // `-static-libstdc++` selects the static libc++ and its ABI library; adding
            // `-lc++` first would resolve through libc++.so -> libc++_shared.so and defeat it.
            "c++_static" => Ok(&["-static-libstdc++"]),
            "none" => Ok(&["-nostdlib++"]),
            other => Err(format!(
                "unknown STL `{other}`; expected c++_shared, c++_static or none"
            )),
        }
    }

    pub(crate) fn standard_ldflags(&self) -> &'static [&'static str] {
        STANDARD_LDFLAGS
    }
}

fn read_version(native_root: &Path) -> Result<String, String> {
    let path = native_root.join("oh-uni-package.json");
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
    value
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("{} has no `version`", path.display()))
}

fn family_of(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn tool(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_triples_match_the_toolchain_file() {
        assert_eq!(
            Abi::parse("arm64-v8a").unwrap().triple(),
            "aarch64-linux-ohos"
        );
        assert_eq!(
            Abi::parse("armeabi-v7a").unwrap().triple(),
            "arm-linux-ohos"
        );
        assert_eq!(Abi::parse("x86_64").unwrap().triple(), "x86_64-linux-ohos");
        assert!(Abi::parse("mips").is_err());
    }

    #[test]
    fn version_family_is_the_first_two_components() {
        assert_eq!(family_of("26.0.0.38"), "26.0");
        assert_eq!(family_of("26.0.0.23"), "26.0");
        assert_eq!(family_of("27.1.2.3"), "27.1");
    }

    #[test]
    fn the_known_family_has_a_flag_set_and_unknown_families_do_not() {
        assert!(FLAG_SETS.iter().any(|set| set.family == "26.0"));
        assert!(!FLAG_SETS.iter().any(|set| set.family == "99.0"));
    }

    #[test]
    fn stl_flags_are_explicit() {
        let profile = SdkNativeProfile {
            abi: Abi::Arm64V8a,
            sysroot: PathBuf::new(),
            clang: PathBuf::new(),
            clangxx: PathBuf::new(),
            llvm_strip: PathBuf::new(),
            common_cflags: COMMON_CFLAGS,
            debug_cflags: DEBUG_CFLAGS,
            release_cflags: RELEASE_CFLAGS,
            common_ldflags: COMMON_LDFLAGS,
            hms_include: None,
        };
        assert_eq!(profile.stl_ldflags("c++_shared").unwrap(), &["-lc++"]);
        assert_eq!(
            profile.stl_ldflags("c++_static").unwrap(),
            &["-static-libstdc++"]
        );
        assert_eq!(profile.stl_ldflags("none").unwrap(), &["-nostdlib++"]);
        assert!(profile.stl_ldflags("shared").is_err());
    }
}
