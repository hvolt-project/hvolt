// Build: the build chain — pack, native compile, ArkTS/ABC, resources, HAP assembly.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Once;
use std::time::{Duration, SystemTime};

/// SIGINT is an operator stopping the build, not a build verdict: leave with the shell's
/// interrupt status (128 + 2), never 0 and never a generic failure.
const INTERRUPT_EXIT: i32 = 130;
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static SIGNAL_WRITE: AtomicI32 = AtomicI32::new(-1);
static INSTALL: Once = Once::new();

pub(crate) fn build(product: Option<String>) {
    let project = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let started = SystemTime::now();
    arm_interrupt_guard();
    // A killed build can leave a lock or a half-unpacked dependency behind; sweeping before the
    // chain starts keeps the cache from growing one leftover per crash. A failure here is not
    // fatal: the build can still proceed with what is already installed.
    let _ = crate::build::deps::registry::sweep_leftovers();
    match crate::build::deps::pipeline::build_and_sign(Path::new("."), product.as_deref()) {
        Ok(()) if !interrupted() => {}
        Ok(()) => leave_interrupted(&project, started),
        Err(e) if interrupted() => {
            let _ = e;
            leave_interrupted(&project, started);
        }
        Err(e) => {
            eprintln!("✗ {}", e);
            crate::support::cli_exit(1);
        }
    }
}

/// Exit through the interrupt path after cleaning this run's half-built output.
fn leave_interrupted(project: &Path, started: SystemTime) -> ! {
    cleanup_interrupted_build(project, started);
    eprintln!("interrupted");
    std::process::exit(interrupt_exit_code());
}

/// Install the one process-wide SIGINT guard.
///
/// The handler only records the flag and wakes the watcher through a non-blocking pipe: the
/// watcher (a normal thread) can then walk `/proc` and terminate every build child. Keeping the
/// kill outside the signal handler leaves `read`/`wait` interruptible and lets the build map the
/// final exit itself instead of dying mid-write.
#[allow(unsafe_code)]
fn arm_interrupt_guard() {
    INSTALL.call_once(move || {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        let flags = unsafe { libc::fcntl(fds[1], libc::F_GETFL) };
        if flags >= 0 {
            unsafe {
                libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        SIGNAL_WRITE.store(fds[1], Ordering::SeqCst);
        unsafe {
            libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t);
        }
        let read_fd = fds[0];
        let _ = std::thread::Builder::new()
            .name("hvolt-sigint".to_string())
            .spawn(move || watch_for_interrupt(read_fd));
    });
}

#[allow(unsafe_code)]
extern "C" fn on_sigint(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
    let fd = SIGNAL_WRITE.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = b"x";
        unsafe {
            libc::write(fd, byte.as_ptr() as *const libc::c_void, 1);
        }
    }
}

#[allow(unsafe_code)]
fn watch_for_interrupt(read_fd: i32) {
    let mut byte = [0u8; 1];
    loop {
        let n = unsafe { libc::read(read_fd, byte.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            break;
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
    }
    terminate_descendants();
}

/// Signal every descendant until it is gone: SIGINT first, then SIGTERM, then SIGKILL.
#[allow(unsafe_code)]
fn terminate_descendants() {
    for round in 0..100 {
        let pids = descendants(std::process::id() as i32);
        if pids.is_empty() {
            return;
        }
        let signal = if round < 20 {
            libc::SIGINT
        } else if round < 60 {
            libc::SIGTERM
        } else {
            libc::SIGKILL
        };
        for pid in pids {
            unsafe {
                libc::kill(pid, signal);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Build children from `/proc/<pid>/task/<pid>/children`, recursively.
fn descendants(root: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        let path = format!("/proc/{pid}/task/{pid}/children");
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for token in text.split_whitespace() {
            if let Ok(child) = token.parse::<i32>() {
                out.push(child);
                stack.push(child);
            }
        }
    }
    out
}

/// Remove this run's build output, keep artifacts that predate it, and sweep dependency locks.
fn cleanup_interrupted_build(project: &Path, started: SystemTime) {
    let build = project.join("build");
    let out = build.join("hvolt-out");
    for _ in 0..3 {
        if !out.exists() {
            break;
        }
        if std::fs::remove_dir_all(&out).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Ok(entries) = std::fs::read_dir(&build) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let new = entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|modified| modified >= started)
                .unwrap_or(false);
            if new {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let _ = crate::build::deps::registry::sweep_leftovers();
}

fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

fn interrupt_exit_code() -> i32 {
    if interrupted() {
        INTERRUPT_EXIT
    } else {
        1
    }
}

pub(crate) fn pack_hap(module_build: PathBuf, out: PathBuf, hvolt_out: bool) {
    let _ = hvolt_out;
    let inputs = crate::build::artifacts::hap_pack::inputs_from_hvolt_out(&module_build);
    match crate::build::artifacts::hap_pack::pack(&inputs, &out) {
        Ok(()) => println!("✓ packed {}", out.display()),
        Err(e) => {
            eprintln!("✗ {}", e);
            crate::support::cli_exit(1);
        }
    }
}

pub(crate) fn build_native(project: PathBuf, out: Option<PathBuf>) {
    let run = || -> Result<(), String> {
        let app = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))
            .map_err(|e| format!("read {}: {e}", project.join("hvolt.toml").display()))?;
        let (_modules, native) = crate::translator::discover_modules(&project, &app)
            .map_err(|e| format!("discover modules: {e}"))?;
        let sdk_root =
            crate::sdk::manage::sdk_root().ok_or_else(|| "no SDK root resolved".to_string())?;
        let default_out = project.join("build/hvolt-out/libs");
        let out_dir = out.unwrap_or(default_out);
        let native_names: Vec<(String, std::path::PathBuf)> = native
            .iter()
            .map(|(name, _)| {
                let dir = app
                    .dependencies
                    .get(name)
                    .and_then(|dep| dep.path.as_deref());
                let dir = dir
                    .map(|path| project.join(path))
                    .unwrap_or_else(|| project.join("libs").join(name));
                (name.clone(), dir)
            })
            .collect();
        let produced =
            crate::build::artifacts::native_compile::build_all(&sdk_root, &native_names, &out_dir)?;
        for p in &produced {
            println!("  lib {}", p.display());
        }
        println!(
            "✓ native built: {} files → {}",
            produced.len(),
            out_dir.display()
        );
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

pub(crate) fn assemble_ets(ets_dir: PathBuf, out: PathBuf, bundle: String, module: String) {
    let result = (|| -> Result<(), String> {
        let kit_configs = crate::build::ets_assemble::sdk_kit_configs()?;
        let ts_root = std::env::temp_dir().join(format!("hvolt-ets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ts_root);
        let staged = [crate::build::ets_assemble::StageModule {
            name: &module,
            dir: &ets_dir,
            entry_file: "EntryAbility.ets",
            // The command assembles a bare ETS tree, not a configured module, so every
            // source under it is compiled.
            entries: &[],
            // A bare ETS tree assembled by this command is not a configured module, so it is
            // not a HAR.
            compile_har: false,
            main: None,
        }];
        let abc = crate::build::ets_assemble::assemble(
            &staged,
            &ts_root,
            &out,
            &crate::build::ets_assemble::AssembleOptions {
                bundle: &bundle,
                version: "1.0.0",
                // The command assembles a bare ETS tree, not a configured project: the profile
                // carries the values `AppFields` would derive for the `1.0.0` it names above.
                version_code: 1_000_000,
                bundle_type: "app",
                product: "default",
                target: "default",
                build_mode: "debug",
                build_version: None,
                kit_configs_dir: &kit_configs,
                compile_context_info: None,
                packages: &[],
                // Same supply as the product path (`pipeline.rs` hands `assemble_packages`
                // `compiler_target_api_version()`): the compile pin's plain level floored at
                // API26 (user ruling 2026-12-04), not the compatible pin read here before.
                target_api_version: crate::support::config::AppConfig::from_file(
                    &std::path::Path::new(".").join("hvolt.toml"),
                )
                .map(|cfg| cfg.app.compiler_target_api_version())
                .unwrap_or(26),
                debug: true,
            },
        )?;
        println!("✓ assembled {}", abc.display());
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

/// Write an already-staged `.ts` tree as one `modules.abc`.
///
/// `file_threads` no longer has an effect: the in-tree `aim2abc` writer lowers the whole tree
/// into one program and writes it in a single pass, where the external merge compiled files in
/// parallel. The CLI flag is kept so existing invocations keep parsing.
pub(crate) fn compile_abc(ts_root: PathBuf, out: PathBuf, _file_threads: u32) {
    // 编译前先核对每个具名 import 在源模块里确有对应导出。设备端只会在启动时
    // 报 "Cannot execute ark file ..."，那时拿不到原因，所以判据必须放在这里。
    if let Err(problem) = crate::build::imports::check(&ts_root) {
        eprintln!("\u{2717} 具名 import 解析失败:\n{}", problem);
        crate::support::cli_exit(1);
    }
    let result = (|| -> Result<(), String> {
        // The same supply the product path uses (`pipeline.rs` hands `assemble_packages`
        // `compiler_target_api_version()`): the compile pin's plain level floored at API26
        // (user ruling 2026-12-04). A bare staged tree names no project, so an unreadable
        // `hvolt.toml` keeps the supported floor 26, the supply's answer for an absent pin.
        let target_api_version = crate::support::config::AppConfig::from_file(
            &std::path::Path::new(".").join("hvolt.toml"),
        )
        .map(|cfg| cfg.app.compiler_target_api_version())
        .unwrap_or(26);
        // The tree is already staged and names its own packages; no module table is available
        // to filter by, so every staged file goes into the one program.
        let scope = crate::build::lower::program_emit::Scope {
            name: "",
            count: 1,
            staged_modules: &[],
            modules: &[],
            // A bare staged tree names no dependency table, so no staged file is a package
            // source: every record keeps `record_name_from_ts`'s path plus the module version.
            packages: &[],
        };
        let version = crate::aim::backend::abc::header::Version(
            crate::support::config::bc_version_for_api(target_api_version, "beta1"),
        );
        let emission =
            crate::build::lower::program_emit::emit_package(&ts_root, &scope, &out, version, true)?;
        println!(
            "✓ merged {} (records={} bytes={})",
            out.display(),
            emission.records,
            emission.bytes.len()
        );
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

pub(crate) fn abc_records(path: PathBuf) {
    crate::build::compile::abc_records::run(&path);
}

pub(crate) fn res_compile(project: PathBuf, module: String, out: Option<PathBuf>) {
    let run = || -> Result<(), String> {
        let declared = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))
            .map_err(|e| format!("read {}: {e}", project.join("hvolt.toml").display()))?;
        let app = declared.with_product(declared.default_product_name())?;
        let (modules, _native) = crate::translator::discover_modules(&project, &app)
            .map_err(|e| format!("discover modules: {e}"))?;
        let module_cfg = pick_module(&modules, &module)?;
        let module_dir = modules
            .iter()
            .find(|(_, cfg)| cfg.module.name == module_cfg.module.name)
            .map(|(dir, _)| dir.clone())
            .or_else(|| modules.first().map(|(dir, _)| dir.clone()))
            .ok_or_else(|| "no modules found in hvolt.toml".to_string())?;
        let default_out = project.join("build/hvolt-out/res");
        let out_dir = out.unwrap_or(default_out);
        let env = crate::sdk::manage::detect("")?;
        let api = crate::build::deps::sdk_facts::compatible_api(&app.app.compatible_sdk_version)
            .unwrap_or_default();
        let facts = crate::build::deps::sdk_facts::SdkFacts::detect(&env.ohos_sdk, api)?;
        let table = crate::build::artifacts::res_compile::run(
            &project,
            &project.join(&module_dir),
            module_cfg,
            &app,
            &out_dir,
            "debug",
            &facts,
        )?;
        println!("✓ resources compiled: {}", table.display());
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

pub(crate) fn assemble_hap(project: PathBuf, module: String, out: Option<PathBuf>) {
    if let Err(e) = crate::build::artifacts::assemble_hap::run(&project, &module, out.as_deref()) {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

#[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
pub(crate) fn render_module_json(
    project: PathBuf,
    res_table: PathBuf,
    module: String,
    build_mode: String,
    compile_sdk_version: String,
    api_release_type: String,
    pack_info: bool,
    pkg_context: bool,
) {
    let run = || -> Result<(), String> {
        let declared = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))
            .map_err(|e| format!("read {}: {e}", project.join("hvolt.toml").display()))?;
        let app = declared.with_product(declared.default_product_name())?;
        let (modules, native) = crate::translator::discover_modules(&project, &app)
            .map_err(|e| format!("discover modules: {e}"))?;
        let (module_dir, module_cfg) = match modules
            .iter()
            .find(|(m, _)| module.is_empty() || m == &module)
        {
            Some((m, c)) => (m.clone(), c),
            None => return Err(format!("module '{}' not found", module)),
        };
        let text = std::fs::read_to_string(&res_table)
            .map_err(|e| format!("read {}: {}", res_table.display(), e))?;
        let ids = crate::build::compile::ets_resources::parse_table(&text);
        let dependencies =
            crate::build::artifacts::module_json::module_dependencies(&project, &app, module_cfg);
        let out = crate::build::artifacts::module_json::render(
            &crate::build::artifacts::module_json::RenderInput {
                app: &app,
                module: module_cfg,
                module_dir: Some(std::path::Path::new(&module_dir)),
                ids: &ids,
                build_mode: &build_mode,
                compile_sdk_version: &compile_sdk_version,
                api_release_type: &api_release_type,
                virtual_machine: "",
                has_insight_intent: false,
                has_route_map: !module_cfg.module.router_map.is_empty(),
                dependencies: &dependencies,
            },
        );
        let formatted =
            serde_json::to_string_pretty(&out).map_err(|e| format!("serialize: {e}"))?;
        println!("{formatted}");
        if pkg_context {
            let pc = crate::build::artifacts::pkg_context::render(
                &crate::build::artifacts::pkg_context::PkgContextInput {
                    module_name: &module_dir,
                    project_dir: &project,
                    native_deps: &native,
                    own_entry_path: if module_cfg.module.is_hsp() {
                        ""
                    } else {
                        "src/main/"
                    },
                    ets_deps: &[],
                    packages: &[],
                    app: &app,
                },
            );
            let pc_formatted = serde_json::to_string_pretty(&pc)
                .map_err(|e| format!("serialize pkgContextInfo: {e}"))?;
            println!("{}", pc_formatted);
        }
        if pack_info {
            let pi = crate::build::artifacts::pack_info::render(
                &crate::build::artifacts::pack_info::PackInput {
                    module_dir: Some(std::path::Path::new(&module_dir)),
                    module_name: &module_dir,
                    module: module_cfg,
                    app: &app,
                    product: app
                        .resolved
                        .as_ref()
                        .map(|product| product.name.as_str())
                        .unwrap_or("default"),
                    build_mode: &build_mode,
                    compile_sdk_version: &compile_sdk_version,
                    api_release_type: &api_release_type,
                    virtual_machine: "",
                    has_insight_intent: false,
                    ids: &ids,
                    dependencies: &dependencies,
                },
            );
            let pi_formatted = serde_json::to_string_pretty(&pi)
                .map_err(|e| format!("serialize pack.info: {e}"))?;
            println!("{}", pi_formatted);
        }
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

pub(crate) fn transpile_ets(
    input: PathBuf,
    kit_configs: Option<PathBuf>,
    bundle: Option<String>,
    module: Option<String>,
    page: Option<String>,
) {
    let result = (|| -> Result<(), String> {
        let src = std::fs::read_to_string(&input)
            .map_err(|e| format!("read {}: {}", input.display(), e))?;
        let dirs = match kit_configs {
            Some(d) => vec![d],
            None => crate::build::ets_assemble::sdk_kit_configs()?,
        };
        let route = match (&bundle, &module, &page) {
            (Some(b), Some(m), Some(p)) => Some(crate::build::lower::ets_transpile::RouteInfo {
                bundle: b,
                module: m,
                page: p,
                compile_har: false,
            }),
            _ => None,
        };
        let out = crate::build::lower::ets_transpile::transpile(
            &src,
            &crate::build::lower::ets_transpile::TranspileOptions {
                kit_config_dirs: &dirs,
                project_builders: &[],
                route,
            },
        )?;
        print!("{}", out.text());
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

pub(crate) fn compile_ets(
    input: PathBuf,
    out: Option<PathBuf>,
    bundle: String,
    module: String,
    page: String,
    res_table: Option<PathBuf>,
) {
    // 与 `transpile-ets` 同一个入口：命令行编译不另起一套展开实现。
    let result = (|| -> Result<String, String> {
        let src = std::fs::read_to_string(&input)
            .map_err(|e| format!("read {}: {}", input.display(), e))?;
        let dirs = crate::build::ets_assemble::sdk_kit_configs()?;
        let mut js = crate::build::lower::ets_transpile::transpile(
            &src,
            &crate::build::lower::ets_transpile::TranspileOptions {
                kit_config_dirs: &dirs,
                project_builders: &[],
                route: Some(crate::build::lower::ets_transpile::RouteInfo {
                    bundle: &bundle,
                    module: &module,
                    page: &page,
                    compile_har: false,
                }),
            },
        )?
        .text();
        // `$r('app.…')` 在转译完成后再换成运行时可解析的 id：转译阶段它是普通调用，
        // 不会被子块识别成组件参数。
        if let Some(path) = &res_table {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("read {}: {}", path.display(), e))?;
            let table = crate::build::compile::ets_resources::parse_table(&text);
            let (rewritten, missing) =
                crate::build::compile::ets_resources::rewrite(&js, &table, &bundle, &module);
            js = rewritten;
            if !missing.is_empty() {
                return Err(format!("$r 未解析: {}", missing.join(", ")));
            }
        }
        Ok(js)
    })();
    match result {
        Ok(js) => match out {
            Some(path) => match std::fs::write(&path, &js) {
                Ok(()) => println!("✓ wrote {}", path.display()),
                Err(e) => {
                    eprintln!("✗ write {}: {}", path.display(), e);
                    crate::support::cli_exit(1);
                }
            },
            None => print!("{js}"),
        },
        Err(e) => {
            eprintln!("✗ {e}");
            crate::support::cli_exit(1);
        }
    }
}

/// Pick the module to build: explicit name, else the first member.
fn pick_module<'a>(
    modules: &'a [(String, crate::support::config::ModuleConfig)],
    module: &str,
) -> Result<&'a crate::support::config::ModuleConfig, String> {
    if module.is_empty() {
        modules
            .first()
            .map(|(_, m)| m)
            .ok_or_else(|| "no modules found in hvolt.toml".to_string())
    } else {
        modules
            .iter()
            .find(|(n, _)| n == module)
            .map(|(_, m)| m)
            .ok_or_else(|| format!("module {module} not found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupt_maps_to_130_and_a_normal_failure_to_1() {
        INTERRUPTED.store(true, Ordering::SeqCst);
        assert!(interrupted());
        assert_eq!(interrupt_exit_code(), 130);
        INTERRUPTED.store(false, Ordering::SeqCst);
        assert!(!interrupted());
        assert_eq!(interrupt_exit_code(), 1);
    }

    #[test]
    fn cleanup_removes_this_runs_output_and_keeps_older_packages() {
        let root = std::env::temp_dir().join(format!("hvolt-sigint-clean-{}", std::process::id()));
        let build = root.join("build");
        std::fs::create_dir_all(build.join("hvolt-out")).unwrap();
        std::fs::write(build.join("hvolt-out/partial"), b"x").unwrap();
        let started = SystemTime::now();
        let old = build.join("old-signed.hap");
        std::fs::write(&old, b"old").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(started - Duration::from_secs(60))
            .unwrap();
        let new = build.join("new-unsigned.hap");
        std::fs::write(&new, b"new").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(started + Duration::from_secs(1))
            .unwrap();
        cleanup_interrupted_build(&root, started);
        assert!(!build.join("hvolt-out").exists());
        assert!(!new.exists());
        assert!(old.exists(), "a package from an earlier build survives");
        let _ = std::fs::remove_dir_all(&root);
    }
}
