// native_compile: build a native target with the SDK's clang, or delegate to CMake.
//
// A `[native]` block with `sources` is compiled and linked directly:
//   clang++ --target=<triple> --sysroot=<sdk>/native/sysroot <common flags> <build flags>
//           <user flags> -c <source> -o <object>
//   clang++ --shared -Wl,-soname,lib<name>.so <common ldflags> <objects> <libs>
//   llvm-strip --keep-section=.permission -o <stripped> <so>
// The compiler/sysroot/flags come from `sdk::native_profile`, which is versioned by SDK
// family; a direct build therefore does not need CMake at all.
//
// `[native].cmake` is the explicit escape hatch. The legacy behaviour (a native module
// with a root CMakeLists.txt, or `<module>/cpp/CMakeLists.txt`) is kept for modules that
// have no `[native]` block, so imported projects keep building.
//
// Flag order is part of the contract: SDK common -> build type -> user flags. User flags
// are last so a project can override `-O`/visibility without editing the SDK profile.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::sdk::native_profile::SdkNativeProfile;
use crate::support::config::{ModuleConfig, NativeModuleConfig, NativeOptions};

/// Where the SDK's native toolchain lives.
fn native_root(sdk_root: &Path) -> PathBuf {
    crate::sdk::manage::component_root(sdk_root, "native")
}

/// Windows ships the toolchain as `.exe`; plain names resolve in bash but not
/// in `Path::exists`/`Command::new` on Win32.
fn toolchain_bin(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// The NDK's `libc++_shared.so` for arm64.
///
/// A module built with `CMAKE_CXX_STANDARD 20` (`xb_components`) cannot be `dlopen`-ed
/// without it, and the runtime then reports its exports as `undefined` — the device said
/// `export objects of native so is undefined, so name is @normalized:Y&&&libxb_components.so&`
/// (clashbox, measured 2026-11-08). The reference packer ships the NDK's copy unchanged.
pub(crate) fn cxx_runtime(sdk_root: &Path) -> Option<PathBuf> {
    let path = native_root(sdk_root).join("llvm/lib/aarch64-linux-ohos/libc++_shared.so");
    path.is_file().then_some(path)
}

/// Copy the SDK's `libc++_shared.so` beside a target's `.so` for the package.
///
/// The copy is the NDK's file byte for byte (the device's loader and the linked target must
/// agree on one ABI). `Ok(None)` when this SDK has no native toolchain: the caller then
/// leaves the package without the runtime rather than inventing one.
pub(crate) fn inject_shared_runtime(
    sdk_root: &Path,
    libs_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    let Some(runtime) = cxx_runtime(sdk_root) else {
        return Ok(None);
    };
    let abi_dir = libs_dir.join("arm64-v8a");
    std::fs::create_dir_all(&abi_dir).map_err(|e| format!("mkdir {}: {e}", abi_dir.display()))?;
    let dest = abi_dir.join("libc++_shared.so");
    std::fs::copy(&runtime, &dest).map_err(|e| format!("copy {}: {e}", runtime.display()))?;
    Ok(Some(dest))
}

/// The host's own copy of a build tool, falling back to the SDK's.
///
/// `cmake` and `ninja` are general-purpose tools: the SDK ships pinned copies only so a
/// project builds without installing anything. Preferring the host keeps the SDK a source
/// of OHOS-specific pieces (toolchain file, NDK) instead of a generic tool locker. The
/// SDK copy stays the fallback, so a machine with neither still fails at the same place
/// with the same message.
fn host_tool_or_sdk(name: &str, sdk_bin: &Path) -> PathBuf {
    crate::support::platform::on_path(name).unwrap_or_else(|| sdk_bin.join(toolchain_bin(name)))
}

/// Build one native module through CMake (legacy root `CMakeLists.txt`).
/// Returns the directory holding the built (unstripped) `.so` files.
pub(crate) fn build(
    sdk_root: &Path,
    module_dir: &Path,
    build_dir: &Path,
    build_type: &str,
) -> Result<PathBuf, String> {
    let cmake_file = module_dir.join("CMakeLists.txt");
    build_cmake_at(
        sdk_root,
        &cmake_file,
        build_dir,
        build_type,
        "arm64-v8a",
        &include_flags(module_dir),
    )
}

/// Build one CMake project. `extra_args` are appended to the configure command (the legacy
/// vendor include flags); an explicit `[native].cmake` passes none.
pub(crate) fn build_cmake_at(
    sdk_root: &Path,
    cmake_file: &Path,
    build_dir: &Path,
    build_type: &str,
    abi: &str,
    extra_args: &[String],
) -> Result<PathBuf, String> {
    let native = native_root(sdk_root);
    let sdk_bin = native.join("build-tools/cmake/bin");
    let cmake = host_tool_or_sdk("cmake", &sdk_bin);
    let ninja = host_tool_or_sdk("ninja", &sdk_bin);
    if !cmake.exists() {
        return Err(format!("cmake not found at {}", cmake.display()));
    }
    if !ninja.exists() {
        return Err(format!("ninja not found at {}", ninja.display()));
    }
    let source_dir = cmake_file
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", cmake_file.display()))?;
    if !cmake_file.is_file() {
        return Err(format!(
            "CMakeLists.txt not found at {}",
            cmake_file.display()
        ));
    }
    std::fs::create_dir_all(build_dir)
        .map_err(|e| format!("mkdir {}: {e}", build_dir.display()))?;

    let configure = Command::new(&cmake)
        .current_dir(build_dir)
        .arg(format!("-H{}", source_dir.display()))
        .arg(format!("-B{}", build_dir.display()))
        .arg(format!(
            "-DCMAKE_TOOLCHAIN_FILE={}",
            native.join("build/cmake/ohos.toolchain.cmake").display()
        ))
        .arg(format!("-DOHOS_ARCH={abi}"))
        .arg(format!("-DOHOS_SDK_NATIVE={}", native.display()))
        .arg(format!("-DCMAKE_MAKE_PROGRAM={}", ninja.display()))
        // `build_type` comes from the caller, which uses the project's build mode. Compiling
        // a Debug project as Release inlines away template instantiations and drops exported
        // symbols (clashbox, measured 2026-11-08).
        .arg(format!("-DCMAKE_BUILD_TYPE={build_type}"))
        .args(extra_args)
        .arg("-G")
        .arg("Ninja")
        .output()
        .map_err(|e| format!("run cmake: {e}"))?;
    if !configure.status.success() {
        return Err(format!(
            "cmake configure failed: {}{}",
            String::from_utf8_lossy(&configure.stdout).trim_end(),
            String::from_utf8_lossy(&configure.stderr).trim_end()
        ));
    }

    let build = Command::new(&ninja)
        .current_dir(build_dir)
        .output()
        .map_err(|e| format!("run ninja: {e}"))?;
    if !build.status.success() {
        return Err(format!(
            "ninja build failed: {}{}",
            String::from_utf8_lossy(&build.stdout).trim_end(),
            String::from_utf8_lossy(&build.stderr).trim_end()
        ));
    }
    Ok(build_dir.to_path_buf())
}

/// Every `.so` under `dir`, at any depth.
fn collect_built_sos(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_built_sos(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "so") {
            out.push(path);
        }
    }
}

/// Strip every `.so` in `dir` in place, like the reference's CacheNativeLibs.
///
/// The reference keeps `.permission`; a module that declares native permissions would
/// lose them without the flag, and keeping it is harmless for the rest.
pub(crate) fn strip(sdk_root: &Path, dir: &Path) -> Result<(), String> {
    let strip = native_root(sdk_root)
        .join("llvm/bin")
        .join(toolchain_bin("llvm-strip"));
    if !strip.exists() {
        return Err(format!("llvm-strip not found at {}", strip.display()));
    }
    let mut sos: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "so").unwrap_or(false) && p.is_file())
        .collect();
    sos.sort();
    for so in &sos {
        let out = Command::new(&strip)
            .arg("--keep-section=.permission")
            .arg(so)
            .output()
            .map_err(|e| format!("run llvm-strip: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "llvm-strip {} failed: {}",
                so.display(),
                String::from_utf8_lossy(&out.stderr).trim_end()
            ));
        }
    }
    Ok(())
}

/// One produced shared library, tagged with its ABI so the caller can place it under
/// `<out>/<abi>/`.
#[derive(Debug, Clone)]
pub(crate) struct BuiltLib {
    pub(crate) abi: String,
    pub(crate) path: PathBuf,
}

/// Build one module: `[native]` direct, `[native].cmake`, or the legacy conventions.
///
/// `module_dir` is the owning module root; direct-mode paths are relative to it. The
/// produced `.so` files are copied into `out_dir/<abi>/`.
pub(crate) fn build_one(
    sdk_root: &Path,
    module_name: &str,
    module_dir: &Path,
    options: Option<&NativeOptions>,
    build_dir: &Path,
    build_type: &str,
    out_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let module_dir = std::path::absolute(module_dir)
        .map_err(|e| format!("absolute {}: {e}", module_dir.display()))?;
    // The compiler runs with `current_dir = module_dir`, so every output path must be
    // absolute before it reaches the command line; otherwise a relative `build/...` output
    // is resolved under the module instead of the project.
    let build_dir = std::path::absolute(build_dir)
        .map_err(|e| format!("absolute {}: {e}", build_dir.display()))?;
    // `out_dir` stays as the caller wrote it (the project-relative `build/hvolt-out/libs`
    // in a pipeline build). The packer matches produced paths against that same relative
    // root; making the destinations absolute would turn HAP entries into `libs//abs/...`.
    let built = match options {
        Some(options) => {
            options.validate(module_name, &format!("native module `{module_name}`"))?;
            if options.is_cmake() {
                build_cmake_one(
                    sdk_root,
                    module_name,
                    &module_dir,
                    options,
                    &build_dir,
                    build_type,
                )?
            } else {
                build_direct(
                    sdk_root,
                    module_name,
                    &module_dir,
                    options,
                    &build_dir,
                    build_type,
                )?
            }
        }
        None => build_legacy(sdk_root, &module_dir, &build_dir, build_type)?,
    };
    copy_built(&built, out_dir)
}

fn copy_built(built: &[BuiltLib], out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut produced = Vec::new();
    for lib in built {
        let dest_dir = out_dir.join(&lib.abi);
        std::fs::create_dir_all(&dest_dir)
            .map_err(|e| format!("mkdir {}: {e}", dest_dir.display()))?;
        let file_name = lib
            .path
            .file_name()
            .ok_or_else(|| format!("{} has no file name", lib.path.display()))?;
        let dest = dest_dir.join(file_name);
        std::fs::copy(&lib.path, &dest).map_err(|e| format!("copy {}: {e}", lib.path.display()))?;
        produced.push(dest);
    }
    Ok(produced)
}

/// The pre-`[native]` path: a root `CMakeLists.txt` in a native module.
fn build_legacy(
    sdk_root: &Path,
    module_dir: &Path,
    build_dir: &Path,
    build_type: &str,
) -> Result<Vec<BuiltLib>, String> {
    if !module_dir.join("CMakeLists.txt").exists() {
        return Err(format!(
            "native module has no CMakeLists.txt at {}; declare `[native] sources` or `[native] cmake`",
            module_dir.display()
        ));
    }
    let built = build(sdk_root, module_dir, build_dir, build_type)?;
    strip(sdk_root, &built)?;
    let mut found = Vec::new();
    collect_built_sos(&built, &mut found);
    Ok(found
        .into_iter()
        .map(|path| BuiltLib {
            abi: "arm64-v8a".to_string(),
            path,
        })
        .collect())
}

/// Explicit `[native].cmake`: build the declared CMakeLists for every ABI.
fn build_cmake_one(
    sdk_root: &Path,
    module_name: &str,
    module_dir: &Path,
    options: &NativeOptions,
    build_dir: &Path,
    build_type: &str,
) -> Result<Vec<BuiltLib>, String> {
    let cmake_rel = options
        .cmake
        .as_deref()
        .ok_or_else(|| format!("native module `{module_name}` has no cmake path"))?;
    let cmake_file = module_dir.join(cmake_rel);
    if !cmake_file.is_file() {
        return Err(format!(
            "native module `{module_name}`: CMakeLists.txt not found at {}",
            cmake_file.display()
        ));
    }
    let mut built = Vec::new();
    for abi in options.abis() {
        let abi_dir = build_dir.join(&abi);
        let out = build_cmake_at(sdk_root, &cmake_file, &abi_dir, build_type, &abi, &[])?;
        let mut found = Vec::new();
        collect_built_sos(&out, &mut found);
        if found.is_empty() {
            return Err(format!(
                "native module `{module_name}`: CMake produced no .so under {}",
                out.display()
            ));
        }
        if options.strip_or_default() {
            for so in &found {
                strip_one(sdk_root, so)?;
            }
        }
        built.extend(found.into_iter().map(|path| BuiltLib {
            abi: abi.clone(),
            path,
        }));
    }
    Ok(built)
}

fn strip_one(sdk_root: &Path, so: &Path) -> Result<(), String> {
    let strip = native_root(sdk_root)
        .join("llvm/bin")
        .join(toolchain_bin("llvm-strip"));
    if !strip.exists() {
        return Err(format!("llvm-strip not found at {}", strip.display()));
    }
    let out = Command::new(&strip)
        .arg("--keep-section=.permission")
        .arg(so)
        .output()
        .map_err(|e| format!("run llvm-strip: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "llvm-strip {} failed: {}",
            so.display(),
            String::from_utf8_lossy(&out.stderr).trim_end()
        ));
    }
    Ok(())
}

/// Compile and link a direct `[native]` target for every declared ABI.
pub(crate) fn build_direct(
    sdk_root: &Path,
    module_name: &str,
    module_dir: &Path,
    options: &NativeOptions,
    build_dir: &Path,
    build_type: &str,
) -> Result<Vec<BuiltLib>, String> {
    let target = options.target_name(module_name);
    let sources = collect_sources(module_dir, &options.sources)?;
    if sources.is_empty() {
        return Err(format!(
            "native module `{module_name}`: sources matched no .c/.cc/.cpp/.cxx files"
        ));
    }
    let includes: Vec<PathBuf> = options
        .include_dirs
        .iter()
        .map(|dir| module_dir.join(dir))
        .collect();
    let lib_dirs: Vec<PathBuf> = options
        .lib_dirs
        .iter()
        .map(|dir| module_dir.join(dir))
        .collect();
    let prebuilt: Vec<PathBuf> = options
        .prebuilt
        .iter()
        .map(|file| module_dir.join(file))
        .collect();
    for file in &prebuilt {
        if !file.exists() {
            return Err(format!(
                "native prebuilt library not found at {}",
                file.display()
            ));
        }
    }

    let mut built = Vec::new();
    for abi in options.abis() {
        let profile = SdkNativeProfile::resolve(sdk_root, &abi)?;
        let abi_dir = build_dir.join(&abi);
        let obj_dir = abi_dir.join("obj");
        std::fs::create_dir_all(&obj_dir)
            .map_err(|e| format!("mkdir {}: {e}", obj_dir.display()))?;

        let mut objects = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            let is_c = source.extension().is_some_and(|ext| ext == "c");
            let compiler = if is_c {
                &profile.clang
            } else {
                &profile.clangxx
            };
            let stem = source
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("source");
            let object = obj_dir.join(format!("{index:03}-{stem}.o"));
            let flags = user_flags(options, is_c);
            let cxx_std = if is_c {
                None
            } else {
                Some(options.cxx_std_or_default())
            };
            let argv = compile_argv(CompileSpec {
                profile: &profile,
                source,
                object: &object,
                includes: &includes,
                user_flags: &flags,
                defines: &options.defines,
                cxx_std: cxx_std.as_deref(),
                target: &target,
                build_type,
            });
            run(compiler, &argv, module_dir, "compile", source)?;
            objects.push(object);
        }

        let so = abi_dir.join(format!("lib{target}.so"));
        let argv = link_argv(LinkSpec {
            profile: &profile,
            target: &target,
            out: &so,
            objects: &objects,
            lib_dirs: &lib_dirs,
            prebuilt: &prebuilt,
            libs: &options.libs,
            stl: &options.stl_or_default(),
            module_dir,
        })?;
        run(&profile.clangxx, &argv, module_dir, "link", &so)?;

        // A prebuilt `.so` is a runtime dependency too: copy it next to the target and
        // return it as a built lib, otherwise `copy_built` only ships the target `.so` and
        // the package loses the library it links against. `.a` files stay link-only.
        let mut prebuilt_sos = Vec::new();
        for file in &prebuilt {
            if file.extension().is_some_and(|ext| ext == "so") {
                let dest = abi_dir.join(file.file_name().unwrap());
                if dest != *file {
                    std::fs::copy(file, &dest)
                        .map_err(|e| format!("copy {}: {e}", file.display()))?;
                }
                // The reference strips every `.so` it packages, prebuilt ones included.
                if options.strip_or_default() {
                    strip_one(sdk_root, &dest)?;
                }
                prebuilt_sos.push(dest);
            }
        }

        let final_path = if options.strip_or_default() {
            let strip_dir = abi_dir.join("stripped");
            std::fs::create_dir_all(&strip_dir)
                .map_err(|e| format!("mkdir {}: {e}", strip_dir.display()))?;
            let stripped = strip_dir.join(format!("lib{target}.so"));
            let strip = &profile.llvm_strip;
            let argv = vec![
                "--keep-section=.permission".to_string(),
                "-o".to_string(),
                stripped.display().to_string(),
                so.display().to_string(),
            ];
            run(strip, &argv, module_dir, "strip", &so)?;
            stripped
        } else {
            so
        };
        built.push(BuiltLib {
            abi: profile.abi.as_str().to_string(),
            path: final_path,
        });
        for path in prebuilt_sos {
            built.push(BuiltLib {
                abi: profile.abi.as_str().to_string(),
                path,
            });
        }
    }
    Ok(built)
}

fn user_flags(options: &NativeOptions, is_c: bool) -> Vec<String> {
    let mut flags = options.flags.clone();
    if is_c {
        flags.extend(options.cflags.iter().cloned());
    } else {
        flags.extend(options.cxxflags.iter().cloned());
    }
    flags
}

/// The contract's order: SDK common, build type, default standard, defines, user flags.
/// User flags are last by design, so a project can override `-O`/visibility.
fn ordered_compile_flags(
    common: &[&str],
    build: &[&str],
    cxx_std: Option<&str>,
    defines: &[String],
    user: &[String],
) -> Vec<String> {
    let mut flags: Vec<String> = common.iter().map(|s| s.to_string()).collect();
    flags.extend(build.iter().map(|s| s.to_string()));
    if let Some(std) = cxx_std {
        flags.push(format!("-std={std}"));
        // The matrix contract: a C++ target starts with exceptions and RTTI on. User flags
        // stay last, so a project can still opt out explicitly with `-fno-exceptions` /
        // `-fno-rtti`.
        flags.push("-fexceptions".to_string());
        flags.push("-frtti".to_string());
    }
    flags.extend(defines.iter().map(|d| format!("-D{d}")));
    flags.extend(user.iter().cloned());
    flags
}

struct CompileSpec<'a> {
    profile: &'a SdkNativeProfile,
    source: &'a Path,
    object: &'a Path,
    includes: &'a [PathBuf],
    user_flags: &'a [String],
    defines: &'a [String],
    cxx_std: Option<&'a str>,
    target: &'a str,
    build_type: &'a str,
}

fn compile_argv(spec: CompileSpec<'_>) -> Vec<String> {
    let mut argv = vec![
        format!("--target={}", spec.profile.abi.triple()),
        format!("--sysroot={}", spec.profile.sysroot.display()),
    ];
    if let Some(hms) = &spec.profile.hms_include {
        argv.push(format!("-I{}", hms.display()));
    }
    for include in spec.includes {
        argv.push(format!("-I{}", include.display()));
    }
    argv.extend(ordered_compile_flags(
        spec.profile.common_cflags,
        spec.profile.build_cflags(spec.build_type),
        spec.cxx_std,
        spec.defines,
        spec.user_flags,
    ));
    argv.push(format!("-D{}_EXPORTS", spec.target.replace('-', "_")));
    argv.push("-c".to_string());
    argv.push(spec.source.display().to_string());
    argv.push("-o".to_string());
    argv.push(spec.object.display().to_string());
    argv
}

struct LinkSpec<'a> {
    profile: &'a SdkNativeProfile,
    target: &'a str,
    out: &'a Path,
    objects: &'a [PathBuf],
    lib_dirs: &'a [PathBuf],
    prebuilt: &'a [PathBuf],
    libs: &'a [String],
    stl: &'a str,
    module_dir: &'a Path,
}

fn link_argv(spec: LinkSpec<'_>) -> Result<Vec<String>, String> {
    let mut argv = vec![
        format!("--target={}", spec.profile.abi.triple()),
        format!("--sysroot={}", spec.profile.sysroot.display()),
        "-shared".to_string(),
        "-o".to_string(),
        spec.out.display().to_string(),
        format!("-Wl,-soname,lib{}.so", spec.target),
    ];
    argv.extend(spec.profile.common_ldflags.iter().map(|s| s.to_string()));
    argv.extend(spec.objects.iter().map(|p| p.display().to_string()));
    for dir in spec.lib_dirs {
        argv.push(format!("-L{}", dir.display()));
    }
    for file in spec.prebuilt {
        argv.push(file.display().to_string());
    }
    for lib in spec.libs {
        argv.push(map_lib(lib, spec.module_dir)?);
    }
    argv.extend(
        spec.profile
            .stl_ldflags(spec.stl)?
            .iter()
            .map(|s| s.to_string()),
    );
    argv.extend(
        spec.profile
            .standard_ldflags()
            .iter()
            .map(|s| s.to_string()),
    );
    Ok(argv)
}

/// `libs` entry: a bare name is `-l<name>`, a path is passed through, a raw `-…` flag is
/// kept as-is.
fn map_lib(entry: &str, module_dir: &Path) -> Result<String, String> {
    if entry.starts_with('-') {
        return Ok(entry.to_string());
    }
    let looks_like_path = entry.contains('/') || entry.ends_with(".so") || entry.ends_with(".a");
    if looks_like_path {
        let path = module_dir.join(entry);
        if !path.exists() {
            return Err(format!("native library not found at {}", path.display()));
        }
        return Ok(path.display().to_string());
    }
    Ok(format!("-l{entry}"))
}

pub(crate) fn collect_sources(
    module_dir: &Path,
    entries: &[String],
) -> Result<Vec<PathBuf>, String> {
    let mut sources = Vec::new();
    for entry in entries {
        if entry.contains('*') || entry.contains('?') {
            return Err(format!(
                "native source `{entry}`: glob patterns are not supported; list files or directories"
            ));
        }
        let path = if Path::new(entry).is_absolute() {
            PathBuf::from(entry)
        } else {
            module_dir.join(entry)
        };
        if path.is_dir() {
            collect_sources_in_dir(&path, &mut sources)?;
        } else if path.is_file() {
            if !is_source(&path) {
                return Err(format!(
                    "native source `{entry}` is not a .c/.cc/.cpp/.cxx file"
                ));
            }
            sources.push(path);
        } else {
            return Err(format!(
                "native source `{entry}` not found under {}",
                module_dir.display()
            ));
        }
    }
    sources.sort();
    sources.dedup();
    Ok(sources)
}

fn collect_sources_in_dir(dir: &Path, sources: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_sources_in_dir(&path, sources)?;
        } else if is_source(&path) {
            sources.push(path);
        }
    }
    Ok(())
}

fn is_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("c" | "cc" | "cpp" | "cxx" | "c++")
    )
}

fn run(
    program: &Path,
    argv: &[String],
    cwd: &Path,
    stage: &str,
    subject: &Path,
) -> Result<(), String> {
    let output = Command::new(program)
        .args(argv)
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("{stage} {}: {e}", subject.display()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{stage} {} failed: {}{}",
        subject.display(),
        String::from_utf8_lossy(&output.stdout).trim_end(),
        String::from_utf8_lossy(&output.stderr).trim_end()
    ))
}

/// Build every declared native module, deciding per module between direct, explicit CMake
/// and the legacy conventions.
pub(crate) fn build_all_with(
    sdk_root: &Path,
    modules: &[(String, PathBuf, Option<NativeOptions>)],
    out_dir: &Path,
    build_type: &str,
) -> Result<Vec<PathBuf>, String> {
    let mut produced = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (name, module_dir, options) in modules {
        // Discovery can see a native dependency twice (once through `[dependencies]`, once
        // through the member scan). Building the same directory twice overwrites the same
        // artifact and inflates the reported count; deduplicate by resolved directory.
        let key = std::path::absolute(module_dir).unwrap_or_else(|_| module_dir.clone());
        if !seen.insert(key) {
            continue;
        }
        let build_root = out_dir
            .parent()
            .unwrap_or(out_dir)
            .join(format!(".native-build-{name}"));
        let files = build_one(
            sdk_root,
            name,
            module_dir,
            options.as_ref(),
            &build_root,
            build_type,
            out_dir,
        )?;
        produced.extend(files);
    }
    Ok(produced)
}

/// Legacy entry point used by `hvolt build-native`: it reads each module's `hvolt.toml`
/// (if present) so a `[native]` block works without a CLI change.
pub(crate) fn build_all(
    sdk_root: &Path,
    native_names: &[(String, std::path::PathBuf)],
    out_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let mut modules = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (name, dir) in native_names {
        let key = std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
        if !seen.insert(key) {
            continue;
        }
        let options = load_options(dir)?;
        modules.push((name.clone(), dir.clone(), options));
    }
    build_all_with(sdk_root, &modules, out_dir, "Debug")
}

/// Read `[native]` from a module's `hvolt.toml`. `None` means "no declaration" (legacy).
pub(crate) fn load_options(module_dir: &Path) -> Result<Option<NativeOptions>, String> {
    let toml_path = module_dir.join("hvolt.toml");
    if !toml_path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&toml_path)
        .map_err(|e| format!("read {}: {e}", toml_path.display()))?;
    let value: toml::Value =
        toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", toml_path.display()))?;
    if value.get("native").is_none() {
        return Ok(None);
    }
    let is_native = value.get("type").and_then(|v| v.as_str()) == Some("native");
    let (module_name, options) = if is_native {
        let cfg: NativeModuleConfig =
            toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", toml_path.display()))?;
        (cfg.name.clone(), cfg.native)
    } else {
        let cfg: ModuleConfig =
            toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", toml_path.display()))?;
        (cfg.module.name.clone(), cfg.native)
    };
    if let Some(options) = &options {
        options.validate(&module_name, &toml_path.display().to_string())?;
    }
    Ok(options)
}

///  flags for every  under the project vendor, found from  upwards.
fn include_flags(module_dir: &Path) -> Vec<String> {
    // The project root, not the module: members carry an `hvolt.toml` of their own, and their
    // `vendor/` is not where packages live.
    let Some(root) = module_dir
        .ancestors()
        .filter(|dir| dir.join("hvolt.toml").is_file())
        .last()
    else {
        return Vec::new();
    };
    let vendor = root.join("vendor");
    let mut flags = Vec::new();
    let Ok(scopes) = std::fs::read_dir(&vendor) else {
        return flags;
    };
    for scope in scopes.flatten() {
        let path = scope.path();
        if !path.is_dir() {
            continue;
        }
        // vendor/<name>@<version>/include and vendor/<scope>/<name>@<version>/include.
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(inner) = std::fs::read_dir(&path) {
            for package in inner.flatten() {
                candidates.push(package.path().join("include"));
            }
        }
        candidates.push(path.join("include"));
        for include in candidates {
            if include.is_dir() {
                flags.push(format!("-I{}", include.display()));
            }
        }
    }
    if flags.is_empty() {
        return Vec::new();
    }
    // One flag, not one per directory: cmake keeps only the last -DCMAKE_CXX_FLAGS given.
    vec![format!("-DCMAKE_CXX_FLAGS={}", flags.join(" "))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::native_profile::Abi;

    fn test_dir(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/m4-native-tests")
            .join(format!("{name}-{}", std::process::id()))
    }

    /// The C++ runtime is read from the SDK's own toolchain directory.
    #[test]
    fn cxx_runtime_resolves_the_ndk_copy() {
        let root = test_dir("cxx");
        let abi_dir =
            crate::sdk::manage::component_root(&root, "native").join("llvm/lib/aarch64-linux-ohos");
        std::fs::create_dir_all(&abi_dir).expect("mkdir");
        let expected = abi_dir.join("libc++_shared.so");
        std::fs::write(&expected, b"x").expect("write");
        assert_eq!(cxx_runtime(&root), Some(expected));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    /// A tree without the SDK's toolchain yields nothing rather than a wrong path.
    #[test]
    fn cxx_runtime_is_absent_without_the_toolchain() {
        let root = test_dir("nocxx");
        std::fs::create_dir_all(&root).expect("mkdir");
        assert_eq!(cxx_runtime(&root), None);
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn user_flags_come_after_build_type_flags() {
        let flags = ordered_compile_flags(
            &["-common"],
            &["-O0"],
            Some("c++17"),
            &["FOO=1".to_string()],
            &["-O3".to_string()],
        );
        assert_eq!(
            flags,
            vec![
                "-common",
                "-O0",
                "-std=c++17",
                "-fexceptions",
                "-frtti",
                "-DFOO=1",
                "-O3"
            ]
        );
        assert_eq!(flags.iter().position(|f| f == "-common"), Some(0));
        assert_eq!(flags.iter().position(|f| f == "-O0"), Some(1));
        assert_eq!(flags.iter().position(|f| f == "-O3"), Some(6));
    }

    #[test]
    fn cxx_compile_flags_enable_exceptions_and_rtti_but_c_does_not() {
        let profile = flags_profile();
        let cxx = compile_argv(CompileSpec {
            profile: &profile,
            source: Path::new("entry.cpp"),
            object: Path::new("entry.o"),
            includes: &[],
            user_flags: &[],
            defines: &[],
            cxx_std: Some("c++17"),
            target: "entry",
            build_type: "Debug",
        });
        assert!(cxx.iter().any(|f| f == "-std=c++17"), "{cxx:?}");
        assert!(cxx.iter().any(|f| f == "-fexceptions"), "{cxx:?}");
        assert!(cxx.iter().any(|f| f == "-frtti"), "{cxx:?}");
        let c = compile_argv(CompileSpec {
            profile: &profile,
            source: Path::new("hello.c"),
            object: Path::new("hello.o"),
            includes: &[],
            user_flags: &[],
            defines: &[],
            cxx_std: None,
            target: "entry",
            build_type: "Debug",
        });
        assert!(!c.iter().any(|f| f == "-fexceptions"), "{c:?}");
        assert!(!c.iter().any(|f| f == "-frtti"), "{c:?}");
    }

    #[test]
    fn link_flags_carry_the_selected_shared_stl() {
        let profile = flags_profile();
        let argv = link_argv(LinkSpec {
            profile: &profile,
            target: "entry",
            out: Path::new("libentry.so"),
            objects: &[PathBuf::from("entry.o")],
            lib_dirs: &[],
            prebuilt: &[],
            libs: &["ace_napi.z".to_string()],
            stl: "c++_shared",
            module_dir: Path::new("."),
        })
        .expect("link");
        assert!(argv.iter().any(|f| f == "-lc++"), "{argv:?}");
        assert!(argv.iter().any(|f| f == "-lace_napi.z"), "{argv:?}");
        assert!(argv.iter().any(|f| f == "-lm"), "{argv:?}");
    }

    #[test]
    fn the_shared_runtime_is_injected_beside_the_target() {
        let root = test_dir("inject");
        let sdk_runtime =
            crate::sdk::manage::component_root(&root, "native").join("llvm/lib/aarch64-linux-ohos");
        std::fs::create_dir_all(&sdk_runtime).expect("mkdir");
        let source = sdk_runtime.join("libc++_shared.so");
        std::fs::write(&source, b"runtime").expect("write");
        let libs = root.join("libs");
        let dest = inject_shared_runtime(&root, &libs)
            .expect("inject")
            .expect("the SDK has a runtime");
        assert_eq!(dest, libs.join("arm64-v8a/libc++_shared.so"));
        assert_eq!(std::fs::read(&dest).expect("copy"), b"runtime");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bare_library_names_become_dash_l_and_paths_are_resolved() {
        let dir = Path::new("/nonexistent-module");
        assert_eq!(map_lib("ace_napi.z", dir).unwrap(), "-lace_napi.z");
        assert_eq!(map_lib("-lfoo", dir).unwrap(), "-lfoo");
        assert!(map_lib("libmissing.so", dir).is_err());
    }

    #[test]
    fn source_globs_are_rejected_with_a_clear_error() {
        let err = collect_sources(Path::new("."), &["src/*.cpp".to_string()]).unwrap_err();
        assert!(err.contains("glob patterns are not supported"));
    }

    #[test]
    fn abi_strings_round_trip() {
        for abi in ["arm64-v8a", "armeabi-v7a", "x86_64"] {
            assert_eq!(Abi::parse(abi).unwrap().as_str(), abi);
        }
    }

    fn flags_profile() -> SdkNativeProfile {
        SdkNativeProfile {
            abi: Abi::Arm64V8a,
            sysroot: PathBuf::new(),
            clang: PathBuf::new(),
            clangxx: PathBuf::new(),
            llvm_strip: PathBuf::new(),
            common_cflags: &["-D__MUSL__"],
            debug_cflags: &["-O0", "-g"],
            release_cflags: &["-O2", "-DNDEBUG"],
            common_ldflags: &["-Wl,--no-undefined"],
            hms_include: None,
        }
    }

    #[test]
    fn release_flags_replace_debug_flags_and_user_flags_stay_last() {
        let profile = flags_profile();
        let argv = compile_argv(CompileSpec {
            profile: &profile,
            source: Path::new("a.cpp"),
            object: Path::new("a.o"),
            includes: &[],
            user_flags: &["-O3".to_string()],
            defines: &[],
            cxx_std: Some("c++17"),
            target: "x",
            build_type: "Release",
        });
        assert!(argv.iter().any(|f| f == "-O2"), "{argv:?}");
        assert!(argv.iter().any(|f| f == "-DNDEBUG"), "{argv:?}");
        assert!(!argv.iter().any(|f| f == "-O0"), "{argv:?}");
        let release = argv.iter().position(|f| f == "-O2").unwrap();
        let user = argv.iter().position(|f| f == "-O3").unwrap();
        assert!(user > release, "user flags must be last: {argv:?}");
    }

    #[test]
    fn link_argv_carries_lib_dirs_prebuilt_and_stl() {
        let profile = flags_profile();
        let argv = link_argv(LinkSpec {
            profile: &profile,
            target: "x",
            out: Path::new("libx.so"),
            objects: &[PathBuf::from("a.o")],
            lib_dirs: &[PathBuf::from("prebuilt")],
            prebuilt: &[PathBuf::from("prebuilt/libshared.so")],
            libs: &["helper".to_string()],
            stl: "none",
            module_dir: Path::new("."),
        })
        .unwrap();
        assert!(argv.iter().any(|f| f == "-Lprebuilt"), "{argv:?}");
        assert!(
            argv.iter().any(|f| f == "prebuilt/libshared.so"),
            "{argv:?}"
        );
        assert!(argv.iter().any(|f| f == "-lhelper"), "{argv:?}");
        assert!(argv.iter().any(|f| f == "-nostdlib++"), "{argv:?}");
        assert!(argv.iter().any(|f| f == "-lm"), "{argv:?}");
        let lib = argv.iter().position(|f| f == "-lhelper").unwrap();
        let stl = argv.iter().position(|f| f == "-nostdlib++").unwrap();
        assert!(
            stl > lib,
            "stl flags must follow the project libs: {argv:?}"
        );
    }
}
