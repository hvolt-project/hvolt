// cli: command dispatch (one arm per clap variant) and one module per command family.
//
//   build.rs         build chain stages: pack, native, ArkTS/ABC, resources, HAP assembly
//   sign.rs          package signing with given materials or the localSign test chain
//   deploy.rs        push, run, uninstall and HAP introspection after a build
//   device.rs        hdc wire probe, registry, screenshot, UI dump, logs, files
//   project.rs       init, import, doctor, clean, check, reports, parse checks, language server
//   sdk.rs           `hvolt sdk` subcommands
//   agc.rs           `hvolt agc` subcommands
//   config_skill.rs  `hvolt config` values and the embedded-document commands

pub(crate) mod agc;
pub(crate) mod analyze;
pub(crate) mod build;
pub(crate) mod config_skill;
pub(crate) mod deploy;
pub(crate) mod deps;
pub(crate) mod device;
// Public for the same reachability reason as `support::result`: the pack payload producer is
// consumed by the registry's shape gate before any command emits it.
pub mod pack;
pub(crate) mod project;
pub(crate) mod sdk;
pub(crate) mod sign;
pub(crate) mod test;

use crate::support::cli::Command;
use crate::support::cli::DepsCommand;
use crate::support::result::Error;

/// Hand one parsed subcommand to its family module.
///
/// The device leaves answer with the contract's `Error`, so the CLI face and the embedder
/// agree on the terminal status from one verdict; every other family keeps its own exit path
/// (the remaining `cli_exit` callsites retire with their own batches).
pub(crate) fn dispatch(command: Command) -> Result<(), Error> {
    match command {
        Command::Device { action } => device::device_dispatch(action),
        Command::Push {
            device,
            device_flag,
            hap,
        } => deploy::push(device, device_flag, hap),
        Command::Test {
            suites,
            all,
            allow_input,
            max_ops,
            max_duration,
            out,
            device,
        } => test::run(test::TestArgs {
            suites,
            all,
            allow_input,
            max_ops,
            max_duration,
            out,
            device,
        }),
        Command::Analyze {
            path,
            elf_sign,
            disasm,
            lint,
            out,
            rawheap,
            rawheap_json,
            idl,
            taihe,
            syscap,
            compare_with,
            dwarf,
            symbolize,
        } => analyze::run(
            &path,
            analyze::Modes {
                elf_sign,
                disasm,
                lint,
                rawheap,
                rawheap_json,
                idl,
                taihe,
                syscap,
                compare_with,
                dwarf,
                symbolize,
            },
            out.as_deref(),
        ),
        // SIG-03 read half: `sign --verify-profile` is a mode of the `sign` leaf, so it
        // answers with the contract Error/Envelope and writes nothing.
        // SIG-01 read half: `sign --materials` reads the material set and reports the identity
        // that would sign; it never signs and writes nothing. It is the first `Sign` arm on
        // purpose: the arms below carry `..` and would otherwise absorb the flag.
        // SIG-01/SIG-02 creation half: `sign --generate <recipe>` writes the material
        // instead of consuming it, and answers with its own `hvolt.sign.generate/v1` payload.
        Command::Sign {
            generate: Some(recipe),
            generate_alg,
            generate_subject,
            generate_days,
            generate_out,
            ..
        } => sign::generate_run(
            &recipe,
            &generate_alg,
            generate_subject,
            generate_days,
            generate_out,
        ),
        Command::Sign {
            materials: true,
            p12,
            cert,
            key_alias,
            p12_password,
            key_password,
            ..
        } => sign::materials_run(p12, cert, &key_alias, &p12_password, &key_password),
        Command::Sign {
            verify_profile: Some(path),
            ..
        } => sign::verify_profile_run(&path),
        // SIG-04 read half: `sign --verify` is a mode of the `sign` leaf too, so it answers
        // with the contract Error/Envelope and writes nothing.
        Command::Sign {
            verify: Some(path), ..
        } => sign::verify_run(&path),
        // SIG-05 write half: `sign --elf` is a mode of the `sign` leaf, so it answers with
        // the contract Error/Envelope instead of the legacy family exit path.
        Command::Sign {
            elf: Some(elf),
            out,
            p12,
            profile,
            cert,
            key_alias,
            p12_password,
            key_password,
            ..
        } => sign::sign_elf(
            elf,
            out,
            p12,
            profile,
            cert,
            &key_alias,
            &p12_password,
            &key_password,
        ),
        other => {
            legacy(other);
            Ok(())
        }
    }
}

/// The families that still own their exit codes.
fn legacy(command: Command) {
    match command {
        // Handled in `dispatch`: these leaves answer with the contract's `Error`.
        Command::Device { .. } | Command::Push { .. } => {}
        Command::Test { .. } => {}
        Command::Analyze { .. } => {}
        Command::Deps { action } => match action {
            DepsCommand::List { project: true } => deps::list_project(),
            DepsCommand::List { project: false } => deps::list(),
            DepsCommand::Info { target, remote } => deps::info(&target, remote),
            DepsCommand::Root { cache } => deps::root(cache),
            DepsCommand::Script { name, args } => deps::script(name.as_deref(), &args),
            DepsCommand::Version { argument } => deps::version(argument.as_deref()),
            DepsCommand::Verify => deps::verify(),
            DepsCommand::Update { names, yes, remote } => deps::update(&names, yes, remote),
            DepsCommand::Prune { yes } => deps::prune(yes),
        },

        Command::Init { name } => project::init(name),
        Command::Migrate { from, out, dry_run } => project::migrate(from, out, dry_run),
        Command::Dep { action } => project::dep(action),
        Command::Build {
            product,
            watch,
            analyze,
        } => build::build(product, watch, analyze),
        Command::Sign {
            hap,
            local,
            release,
            debug,
            apl,
            flavor,
            p12,
            profile,
            cert,
            key_alias,
            p12_password,
            key_password,
            bundle,
            ..
        } => sign::sign(
            hap,
            local,
            release,
            debug,
            apl,
            flavor,
            p12,
            profile,
            cert,
            key_alias,
            p12_password,
            key_password,
            bundle,
        ),
        Command::Pack { product, tool } => pack::pack(product, *tool),
        Command::PackHap {
            module_build,
            out,
            hvolt_out,
        } => build::pack_hap(module_build, out, hvolt_out),
        Command::BuildNative { project, out } => build::build_native(project, out),
        Command::AssembleEts {
            ets_dir,
            out,
            bundle,
            module,
        } => build::assemble_ets(ets_dir, out, bundle, module),
        Command::CompileAbc {
            ts_root,
            out,
            file_threads,
        } => build::compile_abc(ts_root, out, file_threads),
        Command::AbcRecords { path } => build::abc_records(path),
        Command::ResCompile {
            project,
            module,
            out,
        } => build::res_compile(project, module, out),
        Command::AssembleHap {
            project,
            module,
            out,
        } => build::assemble_hap(project, module, out),
        Command::RenderModuleJson {
            project,
            res_table,
            module,
            build_mode,
            compile_sdk_version,
            api_release_type,
            pack_info,
            pkg_context,
        } => build::render_module_json(
            project,
            res_table,
            module,
            build_mode,
            compile_sdk_version,
            api_release_type,
            pack_info,
            pkg_context,
        ),
        Command::TranspileEts {
            input,
            kit_configs,
            bundle,
            module,
            page,
        } => build::transpile_ets(input, kit_configs, bundle, module, page),
        Command::CompileEts {
            input,
            out,
            bundle,
            module,
            page,
            res_table,
        } => build::compile_ets(input, out, bundle, module, page, res_table),
        Command::Run {
            device,
            device_flag,
        } => deploy::run(device, device_flag),
        Command::Start { target, device } => device::start(target, device),
        Command::Uninstall {
            bundle,
            yes,
            device,
        } => deploy::uninstall(bundle, yes, device),
        Command::Doctor { product } => project::doctor(product),
        Command::ExportReport { ts_root } => project::export_report(ts_root),
        Command::IndexDump { file } => project::index_dump(file),
        Command::ParseReport { dir } => project::parse_report(dir),
        Command::Check {
            package,
            size_limit,
            fmt,
            tidy,
            syscap,
            filecheck,
            path,
        } => project::check(project::CheckArgs {
            package,
            size_limit,
            fmt,
            tidy,
            syscap,
            filecheck,
            path,
        }),
        Command::Clean => project::clean(),
        Command::Sdk { action } => sdk::sdk(action),
        Command::Agc { action } => agc::agc(action),
        Command::Config { action } => config_skill::config(action),
        Command::Skill { action } => config_skill::skill(action),
    }
}
