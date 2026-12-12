// cli: the command-line surface (clap derive) — every subcommand and its flags.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::{FromArgMatches, Parser, Subcommand};

use crate::support::result::{Code, Envelope, Error, Hint};

/// What to do with the package cache and the project's dependency views.
#[derive(Subcommand)]
pub enum DepsCommand {
    /// List installed packages with their sizes (`--project`: what the project declares)
    List {
        /// read the project's declarations and what they resolve to instead of the cache
        #[arg(long)]
        project: bool,
    },
    /// Show one package's metadata (from the cache; `--remote` also asks the registry)
    Info {
        /// `<name>` or `<name>@<version>`
        target: String,
        /// also read the registry's metadata document
        #[arg(long)]
        remote: bool,
    },
    /// Print where the project's dependency tree lives (`--cache`: the shared cache root)
    Root {
        /// print the shared cache root instead of the project's dependency tree
        #[arg(long)]
        cache: bool,
    },
    /// List a package's scripts, or run one of them
    Script {
        /// script name (omit to list the scripts)
        name: Option<String>,
        /// arguments forwarded to the script
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the package version, or bump it (`major` / `minor` / `patch` / an explicit version)
    Version {
        /// `major`, `minor`, `patch`, or `MAJOR.MINOR.PATCH`
        argument: Option<String>,
    },
    /// Re-check that every installed package still has its manifest
    Verify,
    /// Move dependencies to the newest release the cache (or, with `--remote`, the registry) has
    Update {
        /// only these dependencies
        names: Vec<String>,
        /// fetch the new releases; without it the command only reports
        #[arg(long)]
        yes: bool,
        /// ask the registry for releases the cache does not have
        #[arg(long)]
        remote: bool,
    },
    /// Remove installed packages (and stale locks/unpack directories)
    Prune {
        /// actually delete; without it the command only reports
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Parser)]
#[command(
    name = "hvolt",
    about = "HarmonyOS community build tool",
    version = env!("CARGO_PKG_VERSION"),
    after_help = "Examples:\n  \
        hvolt init myapp && cd myapp && hvolt build       # new project → HAP, no signing needed\n  \
        hvolt migrate --from ./DevEcoProj --dry-run       # see what a migration would change\n  \
        hvolt sign --local && hvolt push                  # development board: sign locally, install\n  \
        hvolt sdk list-remote && hvolt sdk download 26.0.0.38\n  \
        hvolt check --size-limit 2M                       # package quality gate\n  \
        hvolt device capture -o shot.png                  # one PNG plus its manifest\n\n\
A build without [app.signing] produces an unsigned HAP; \n\
`hvolt sign --local` signs it for development boards and emulators.\n\
DevEco Studio is NOT required.\n\
See README § DevEco Studio."
)]
pub struct Args {
    /// Answer with the result envelope instead of the text summary. Every command accepts it:
    /// a command with a machine payload answers with that payload, a command without one answers
    /// with the empty contract envelope, and every failure answers with the envelope too.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
// Deferred: each variant's arguments are built by the closure this attribute generates, so one
// variant's argument block pays for itself in its own frame instead of being folded into this
// function's (debug builds keep one stack slot per `let`, and that single frame measured
// 0x118000 bytes). `Command::defer` is clap's supported switch for exactly this: "useful for
// large applications to delay definitions of subcommands until they are being invoked".
#[command(defer = true)]
// clap constructs these variants once at startup; the `Sign` variant's material flags make it
// the largest, and the size difference costs nothing at runtime.
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Create a new hvolt project
    Init {
        /// Project name
        name: String,
    },
    /// Migrate: a DevEco Studio project → the hvolt layout (`hvolt.toml` is its only config)
    ///
    /// Everything the build derives is left to the build: only what a project cannot express
    /// by `hvolt.toml`, its sources and its resources is carried over, and the hvigor
    /// manifests (`oh-package.json5`, `route_map.json`, `form_config.json`,
    /// `backup_config.json`) are folded into the toml instead of being copied.
    Migrate {
        /// Project to migrate (default: current directory)
        #[arg(long, value_name = "DIR")]
        from: Option<PathBuf>,
        /// Where to write the migrated project (default: <cwd>/<name>-flat)
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Only report the mapping and the fields the hvolt layout cannot express
        #[arg(long)]
        dry_run: bool,
    },
    /// Bring packages already on disk into `deps/` and `vendor/` (writing); `hvolt deps`
    /// reads the package cache instead
    Dep {
        #[command(subcommand)]
        action: DepAction,
    },
    /// Build: compile (own ArkTS chain), pack and sign
    Build {
        /// Product variant to build (`[products.<name>]`). Default: the config's
        /// `default_product`, else `default`.
        #[arg(long, value_name = "NAME")]
        product: Option<String>,
        /// Re-run the build whenever a project source or config file changes (hvigor's
        /// `--watch`); ctrl-c stops the loop.
        #[arg(long)]
        watch: bool,
        /// Write a build report to `.hvigor/report/report-<buildId>.json` after the build
        /// (hvigor's `--analyze[=<mode>]`; `normal`/`advanced`/`ultrafine`/`false`).
        #[arg(long, value_name = "MODE", num_args = 0..=1, default_missing_value = "normal")]
        analyze: Option<String>,
    },
    /// Sign: generate signing materials (.p12, .cer, .p7b) and configure project
    #[command(
        after_help = "`--local` works in every build. Remote signing through AppGallery Connect\n\
        is provided by a backend that is not part of this source tree; a build\n\
        configured with it (cargo feature `agc-local`) enables `hvolt sign` without\n\
        `--local` and the `hvolt agc` commands. Without it those commands explain\n\
        that the backend is missing.\n\
        \n\
        `hvolt sign --release` asks the backend for a release profile (release\n\
        certificate and a p7b with type \"release\") and writes it to signing/release/.\n\
        \n\
        `hvolt sign --verify <path>` verifies the signature a package (HAP/APP/HSP)\n\
        or an ELF image carries, in process, and writes nothing."
    )]
    Sign {
        /// Sign this package file instead of the package the project build produced.
        /// The result stays in the package's own directory as `<name>-signed.<ext>`
        /// (an input ending in `-unsigned` becomes `-signed`; the extension is kept).
        #[arg(value_name = "HAP")]
        hap: Option<PathBuf>,
        /// Sign this local ELF image in process instead of a package: the trailing
        /// `elf sign block` is written with the materials from `[app.signing]` or the
        /// explicit `--p12`/`--profile`/`--cert` files.
        #[arg(help_heading = "Sign", long, value_name = "FILE", conflicts_with_all = ["hap", "local", "debug", "release"])]
        elf: Option<PathBuf>,
        /// Verify the signature a package (HAP/APP/HSP) or an ELF image carries: read-only,
        /// in process through `hapsigner`, and it writes nothing.
        #[arg(help_heading = "Verify (read-only)", long, value_name = "PATH", conflicts_with_all = ["hap", "elf", "out", "local", "debug", "release", "p12", "profile", "cert"])]
        verify: Option<PathBuf>,
        /// Verify the provisioning profile a `.p7b` carries: the CMS signature, the
        /// certificate chain that carries it, and the profile contract (type, bundle name,
        /// validity window, device restriction, application certificate). Read-only, in
        /// process through `hapsigner`, and it writes nothing.
        #[arg(help_heading = "Verify (read-only)", long, value_name = "FILE", conflicts_with_all = ["hap", "elf", "verify", "out", "local", "debug", "release", "p12", "profile", "cert"])]
        verify_profile: Option<PathBuf>,
        /// Where `--elf` writes the signed image (default: `<name>-signed.<ext>` beside it).
        #[arg(help_heading = "Sign", long, value_name = "PATH", requires = "elf")]
        out: Option<PathBuf>,
        /// Signing key store (p12). Giving materials switches from the localSign test
        /// chain to these files; omit them all to sign with the test chain.
        #[arg(help_heading = "Sign", long, value_name = "FILE")]
        p12: Option<PathBuf>,
        /// Provisioning profile (p7b).
        #[arg(help_heading = "Sign", long, value_name = "FILE")]
        profile: Option<PathBuf>,
        /// Signing certificate chain (pem).
        #[arg(help_heading = "Sign", long, value_name = "FILE")]
        cert: Option<PathBuf>,
        /// Key alias inside the p12.
        #[arg(
            help_heading = "Sign",
            long,
            value_name = "ALIAS",
            default_value = "hvolt"
        )]
        key_alias: String,
        /// Password of the p12.
        #[arg(
            help_heading = "Sign",
            long,
            value_name = "PASSWORD",
            default_value = ""
        )]
        p12_password: String,
        /// Password of the key entry.
        #[arg(
            help_heading = "Sign",
            long,
            value_name = "PASSWORD",
            default_value = ""
        )]
        key_password: String,
        /// bundleName to bind the profile to when the package does not declare one.
        #[arg(help_heading = "Sign", long, value_name = "BUNDLE")]
        bundle: Option<String>,
        /// Report the signing material without signing with it: the certificate chain with
        /// both fingerprints, the public key, keyUsage/extendedKeyUsage and whether the p12
        /// opens (SIG-01), plus the purpose verdict (SIG-02). Read-only.
        #[arg(help_heading = "Verify (read-only)", long, conflicts_with_all = ["hap", "elf", "verify", "verify_profile", "out", "local", "debug", "release"])]
        materials: bool,
        /// OpenHarmony localSign with the official public test chain
        /// (dev boards / emulators / source-built ROMs; NOT retail devices)
        #[arg(help_heading = "Sign", long)]
        local: bool,
        /// Remote signing: provision the debug profile (debug certificate, the bound
        /// device UDID, `signing/debug/`). This is what the AGC backend does when no
        /// channel flag is given, but state it explicitly instead of relying on the
        /// fallback. Mutually exclusive with `--local` and `--release`.
        #[arg(help_heading = "Sign", long, conflicts_with_all = ["local", "release"])]
        debug: bool,
        /// Remote signing: provision a release profile instead of the debug one.
        /// Writes `signing/release/release.{p12,csr,p7b,cer}` and points
        /// `[app.signing.default]` at them. Requires the AGC backend.
        #[arg(help_heading = "Sign", long)]
        release: bool,
        /// localSign apl level (normal|system_basic|system_core)
        #[arg(help_heading = "Sign", long, default_value = "normal", value_parser = ["normal", "system_basic", "system_core"])]
        apl: String,
        /// localSign certificate flavor (debug|release)
        #[arg(help_heading = "Sign", long, default_value = "release", value_parser = ["debug", "release"])]
        flavor: String,
        /// Create signing materials instead of signing: `keypair`, `csr`, `ca`, `app-cert`,
        /// `profile-cert` or `cert` (the creation half of SIG-01/SIG-02). Writes in process
        /// under `--generate-out` and reports what it generated.
        #[arg(
            help_heading = "Prepare material (write once)",
            long,
            value_name = "RECIPE",
            value_parser = ["keypair", "csr", "ca", "app-cert", "profile-cert", "cert"],
            conflicts_with_all = [
                "hap",
                "elf",
                "verify",
                "verify_profile",
                "out",
                "local",
                "debug",
                "release",
                "materials",
                "p12",
                "profile",
                "cert"
            ]
        )]
        generate: Option<String>,
        /// Key algorithm `--generate` works with (RSA 2048/3072/4096, EC NIST P-256/P-384).
        #[arg(
            help_heading = "Prepare material (write once)",
            long,
            value_name = "ALG",
            default_value = "ec-p256"
        )]
        generate_alg: String,
        /// Subject DN `--generate csr|ca|*cert` uses (`CN=...,O=...,C=...`); the default
        /// depends on the recipe.
        #[arg(
            help_heading = "Prepare material (write once)",
            long,
            value_name = "DN"
        )]
        generate_subject: Option<String>,
        /// Validity written into a generated CA or leaf certificate, in days.
        #[arg(
            help_heading = "Prepare material (write once)",
            long,
            value_name = "DAYS",
            default_value_t = 3650
        )]
        generate_days: u32,
        /// Directory `--generate` writes under.
        #[arg(
            help_heading = "Prepare material (write once)",
            long,
            value_name = "DIR",
            default_value = "signing/generated"
        )]
        generate_out: std::path::PathBuf,
    },
    /// Install the project's signed packages as they are: no build, no signing
    ///
    /// In bundle order (the entry HAP first, then each shared package `.hsp`), from the newest
    /// signed files in output/ or build/ — or the single file `--hap` names. `hvolt run` is the
    /// one-step form that builds and signs first.
    Push {
        /// Device address (e.g. 192.168.1.100:38565 or serial number)
        device: Option<String>,
        /// Target device (same as positional; for flag-style muscle memory)
        #[arg(short = 'd', long = "device", value_name = "DEVICE")]
        device_flag: Option<String>,
        /// Install this one package file instead of the project's signed packages
        #[arg(long, value_name = "FILE")]
        hap: Option<PathBuf>,
    },
    /// Reassemble the declared package from the last build's intermediates (no recompile)
    ///
    /// With a tool mode (`--mode` plus that mode's paths) it is `app_packing_tool` /
    /// `app_unpacking_tool` instead: `hap`/`hsp` build one package from its parts, `app` and
    /// `multiApp` assemble built packages, the three `*Normalize` modes rewrite package
    /// metadata, and `--unpack` extracts a package.
    Pack {
        /// Reassemble this product instead of the declared default
        #[arg(long)]
        product: Option<String>,
        /// The packaging/unpacking tool flag surface (see `hvolt pack --help`)
        ///
        /// Boxed: the ~50 tool options would otherwise be the largest `Command` variant by an
        /// order of magnitude (`large_enum_variant`), and every other subcommand would pay for
        /// that size.
        #[command(flatten)]
        tool: Box<crate::cli::pack::ToolArgs>,
    },
    /// Experimental: pack a HAP from an `assemble-hap` output directory
    #[command(hide = true)]
    PackHap {
        /// Module build directory (…/build/default), or an hvolt-out directory with --hvolt-out
        module_build: std::path::PathBuf,
        /// Output .hap path
        out: std::path::PathBuf,
        /// Interpret the first positional as an `hvolt assemble-hap` output dir
        #[arg(long)]
        hvolt_out: bool,
    },
    /// Experimental: compile an .ets source tree to a merged modules.abc: every page goes through the
    /// transpile pass, every other file gets its kit imports rewritten, then es2abc merges the
    /// tree (experimental)
    //
    // Writes filesInfo.txt/npmEntries.txt and runs `es2abc --merge-abc "@filesInfo"
    // --npm-module-entry-list npmEntries --output modules.abc --file-threads N`.
    #[command(hide = true)]
    AssembleEts {
        /// Directory holding the .ets sources (module root, e.g. `src/`)
        #[arg(value_name = "ETS_DIR")]
        ets_dir: std::path::PathBuf,
        /// Output modules.abc path
        #[arg(long, value_name = "FILE")]
        out: std::path::PathBuf,
        /// bundleName recorded in @Entry page registration
        #[arg(long, default_value = "")]
        bundle: String,
        /// moduleName recorded in @Entry page registration
        #[arg(long, default_value = "")]
        module: String,
    },
    /// Internal: lower expanded .ts files to one modules.abc (called by `build`)
    #[command(hide = true)]
    CompileAbc {
        /// Directory holding the pre-pass expanded .ts files
        ts_root: std::path::PathBuf,
        /// Output modules.abc path
        out: std::path::PathBuf,
        /// Worker threads (default: 8)
        #[arg(long, default_value_t = 8)]
        file_threads: u32,
    },
    /// List the records inside a modules.abc, without the SDK's ark_disasm
    ///
    /// Experimental: prints one `name<TAB>source file` line per record (the `.record` set ark_disasm
    /// would list). It does not read method code, so it cannot compare instructions.
    #[command(hide = true)]
    AbcRecords {
        /// modules.abc path
        #[arg(value_name = "FILE")]
        path: std::path::PathBuf,
    },
    /// Build native modules with the SDK cmake+ninja (experimental)
    ///
    /// For every `libs/<name>` with a CMakeLists.txt: configure with
    /// Experimental: compile with ohos.toolchain.cmake (arm64-v8a), run ninja, llvm-strip the .so files,
    /// and copy them into `<out>/arm64-v8a/`.
    #[command(hide = true)]
    BuildNative {
        /// Project root (contains hvolt.toml)
        project: std::path::PathBuf,
        /// Output directory for `arm64-v8a/*.so` (default: <project>/build/hvolt-out/libs)
        #[arg(long, value_name = "DIR")]
        out: Option<std::path::PathBuf>,
    },
    /// Compile the module's resources with the SDK restool (experimental)
    ///
    /// Stages a resource tree (project resources/ + generated profile/main_pages.json),
    /// Experimental: builds the resConfig.json restool consumes, and produces resources.index,
    /// resources/ and ResourceTable.txt (+ .h/.ts) under <project>/build/hvolt-out/res.
    #[command(hide = true)]
    ResCompile {
        /// Project root (contains hvolt.toml)
        project: std::path::PathBuf,
        /// Module name inside the project (default: first member)
        #[arg(long, default_value = "")]
        module: String,
        /// Output directory (default: <project>/build/hvolt-out/res)
        #[arg(long, value_name = "DIR")]
        out: Option<std::path::PathBuf>,
    },
    /// Assemble the hvolt HAP parts: resources + module.json + pack.info + pkgContextInfo
    ///
    /// Runs the res-compile pipeline, then renders module.json, pack.info and
    /// pkgContextInfo.json from the same manifest. Outputs land in
    /// <project>/build/hvolt-out/ (module.json, resources.index, resources/,
    /// Experimental: assembles pack.info, pkgContextInfo.json). modules.abc and libs/ come from the
    /// compile and native tasks, which plug into the same directory later.
    #[command(hide = true)]
    AssembleHap {
        /// Project root (contains hvolt.toml)
        project: std::path::PathBuf,
        /// Module name inside the project (default: first member)
        #[arg(long, default_value = "")]
        module: String,
        /// Output directory (default: <project>/build/hvolt-out)
        #[arg(long, value_name = "DIR")]
        out: Option<std::path::PathBuf>,
    },
    /// Experimental: render module.json from hvolt.toml + a restool ResourceTable
    #[command(hide = true)]
    RenderModuleJson {
        /// Project root (contains hvolt.toml)
        project: std::path::PathBuf,
        /// restool ResourceTable.txt
        #[arg(long, value_name = "FILE")]
        res_table: std::path::PathBuf,
        /// Module name inside the project (default: first member)
        #[arg(long, default_value = "")]
        module: String,
        /// Build mode: debug or release
        #[arg(long, default_value = "release")]
        build_mode: String,
        /// Also print pack.info derived from the same manifest
        #[arg(long)]
        pack_info: bool,
        /// Also print pkgContextInfo.json derived from dependencies
        #[arg(long)]
        pkg_context: bool,
        /// Full SDK version, e.g. 26.0.0.23
        #[arg(long, default_value = "26.0.0.23")]
        compile_sdk_version: String,
        /// SDK release type
        #[arg(long, default_value = "Beta1")]
        api_release_type: String,
    },
    /// Expand an ArkTS source to the .ts es2abc consumes (experimental)
    ///
    /// Rewrites `@kit.*` imports into `@ohos:*` requests (kit_configs from the
    /// Experimental: transpiles .ts (SDK), normalizes `.so` imports, and re-indents to a stable layout
    /// shape. TDD slice T1/T2; struct expansion lands with T3.
    #[command(hide = true)]
    TranspileEts {
        /// ArkTS source file (.ets)
        input: std::path::PathBuf,
        /// SDK kit_configs directory (default: from the SDK root)
        #[arg(long, value_name = "DIR")]
        kit_configs: Option<std::path::PathBuf>,
        /// Bundle name for the `registerNamedRoute` footer of @Entry pages
        #[arg(long, value_name = "NAME")]
        bundle: Option<String>,
        /// Module name for the `registerNamedRoute` footer
        #[arg(long, value_name = "NAME")]
        module: Option<String>,
        /// Page path relative to `src/main/ets` (e.g. `pages/Index`)
        #[arg(long, value_name = "PATH")]
        page: Option<String>,
    },
    /// Compile ArkTS sources to the JS that es2abc consumes (experimental)
    ///
    /// Experimental: reads a component source, rewrites the ArkTS-only constructs (`struct`, builder
    /// blocks), and prints the `ViewPU` subclass the ArkUI runtime expects.
    #[command(hide = true)]
    CompileEts {
        /// ArkTS source file (.ets)
        input: std::path::PathBuf,
        /// Write the generated JS here; stdout when omitted
        #[arg(long, value_name = "FILE")]
        out: Option<std::path::PathBuf>,
        /// bundleName recorded in the page registration
        #[arg(long, default_value = "")]
        bundle: String,
        /// moduleName recorded in the page registration
        #[arg(long, default_value = "")]
        module: String,
        /// pagePath recorded in the page registration
        #[arg(long, default_value = "")]
        page: String,
        /// ResourceTable.txt from restool; enables `$r('app.<kind>.<name>')` resolution
        #[arg(long, value_name = "FILE")]
        res_table: Option<std::path::PathBuf>,
    },
    /// Build, sign, install and launch in one step
    ///
    /// With an `[app.signing]` table it builds and signs first; without one it installs the
    /// package `hvolt sign` already produced. `hvolt push` installs a signed package without
    /// building, and `hvolt start` launches one that is already installed.
    Run {
        /// Device address (e.g. 192.168.1.100:38565 or serial number)
        device: Option<String>,
        /// Target device (same as positional)
        #[arg(short = 'd', long = "device", value_name = "DEVICE")]
        device_flag: Option<String>,
    },
    /// Package-side quality gate: duplicates/sizes, or C/C++ formatting with --fmt
    Check {
        /// package to inspect (default: the newest signed one in output/ or build/)
        #[arg(value_name = "PACKAGE")]
        package: Option<std::path::PathBuf>,
        /// also flag files over this size (bytes, or 50K / 2M / 1G, case-insensitive)
        #[arg(long, value_parser = parse_size)]
        size_limit: Option<u64>,
        /// check C/C++ formatting with the SDK's clang-format (read-only dry run)
        #[arg(long)]
        fmt: bool,
        /// check C/C++ with the SDK's clang-tidy (read-only static analysis)
        #[arg(long)]
        tidy: bool,
        /// query the SDK's native API <-> SystemCapability mapping
        /// (`HEADER`, `SystemCapability.*`, or a sysroot include `DIR`)
        #[arg(long, value_name = "HEADER|DIR")]
        syscap: Option<String>,
        /// run a `FileCheck` check file against an input text, in process and read-only:
        /// CHECK / CHECK-NEXT / CHECK-SAME / CHECK-DAG / CHECK-NOT / CHECK-LABEL / CHECK-EMPTY,
        /// `{{regex}}` and `[[VAR]]`
        #[arg(long, value_name = "FILE", requires = "path")]
        filecheck: Option<std::path::PathBuf>,
        /// file or directory to check; only with a mode flag (--fmt/--tidy/--syscap),
        /// and with --filecheck: the input text the checks run against
        #[arg(long, value_name = "FILE|DIR")]
        path: Option<std::path::PathBuf>,
    },
    /// Run the test suites declared under [test]: assertions, UI input and monkey
    Test {
        /// Suite name(s) to run; omit to run every declared suite
        #[arg(value_name = "SUITE")]
        suites: Vec<String>,
        /// Run every declared suite explicitly (the default when no name is given)
        #[arg(long)]
        all: bool,
        /// Grant this one run the right to inject input (UI steps and monkey suites)
        #[arg(long)]
        allow_input: bool,
        /// Tighten the run's input-operation budget (cannot exceed [test.input].max_ops)
        #[arg(long, value_name = "N")]
        max_ops: Option<u32>,
        /// Tighten the run's input time budget in seconds
        #[arg(long, value_name = "SECONDS")]
        max_duration: Option<u64>,
        /// Output directory for the run and its artifacts (default: [test].out_dir)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },

    /// Read one artifact (trace, perf, diagnostics, package, ABC or ELF) and print what it contains
    Analyze {
        /// Artifact to inspect
        #[arg(value_name = "PATH")]
        path: String,
        /// Verify the trailing ELF sign block instead of auto-detecting the artifact kind
        #[arg(long, conflicts_with_all = ["disasm", "lint", "out"])]
        elf_sign: bool,
        /// Disassemble a PANDA `.abc`: one `.record`/`.class`/`.method` section with one line
        /// per instruction (registers, immediates and resolved string/method/literal ids)
        #[arg(long, conflicts_with_all = ["elf_sign", "lint"])]
        disasm: bool,
        /// Lint `.ets`/`.ts` sources with hvolt's ArkTS rule table (one file or a directory)
        #[arg(long, conflicts_with_all = ["elf_sign", "disasm"])]
        lint: bool,
        /// Read the DWARF debug sections: line tables, variables and inlined subroutines per
        /// compilation unit
        #[arg(
            long,
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap", "rawheap_json", "idl", "taihe", "syscap", "symbolize"]
        )]
        dwarf: bool,
        /// Symbolize `ADDR`(s) against the DWARF line table and the inlined-subroutine chain;
        /// decimal or `0x`-prefixed hexadecimal, comma separated
        #[arg(
            long,
            value_name = "ADDR",
            value_delimiter = ',',
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap", "rawheap_json", "idl", "taihe", "syscap", "dwarf"]
        )]
        symbolize: Vec<String>,
        /// Write the JSON report (`hvolt.analyze.report/v1`) instead of only printing a summary
        #[arg(long, value_name = "FILE")]
        out: Option<std::path::PathBuf>,
        /// Read a `.rawheap`: report its version, embedded metadata model and section table
        #[arg(
            long,
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap_json", "idl", "taihe", "syscap"]
        )]
        rawheap: bool,
        /// Answer with the metadata model inside a `.rawheap` (the V8 tool's `--translate-json`
        /// intermediate) instead of the container report
        #[arg(
            long,
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap", "idl", "taihe", "syscap"]
        )]
        rawheap_json: bool,
        /// Parse a `.idl` with hvolt's IDL front end: package/import headers, sequenceable,
        /// rawdata, enums, structs and interfaces (the `--dump-ast` half of the SDK tool)
        #[arg(
            long,
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap", "rawheap_json", "taihe", "syscap"]
        )]
        idl: bool,
        /// Parse a `.taihe` with hvolt's taihe front end: use/from, enums, structs, unions,
        /// interfaces and global functions (the grammar half of `taihec`)
        #[arg(
            long,
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap", "rawheap_json", "idl", "syscap"]
        )]
        taihe: bool,
        /// `syscap_tool` parity on a `.sc` image: `decode`, `encode` (needs `--out`) or
        /// `compare` (needs `--compare-with`)
        #[arg(
            long,
            value_name = "OP",
            conflicts_with_all = ["elf_sign", "disasm", "lint", "rawheap", "rawheap_json", "idl", "taihe"]
        )]
        syscap: Option<String>,
        /// Second image for `--syscap compare`: the app's `rpcid.sc` when PATH is a `pcid.sc`
        #[arg(long, value_name = "FILE", requires = "syscap")]
        compare_with: Option<std::path::PathBuf>,
    },
    /// Parse every .ets under a directory and report which ones the component parser rejects
    ParseReport {
        /// directory to scan (default: current)
        #[arg(value_name = "DIR")]
        dir: Option<String>,
    },
    /// Experimental: dump a `resources.index` as JSON (the oracle compares two builds through this)
    #[command(hide = true)]
    IndexDump {
        /// the `resources.index` to read
        file: PathBuf,
    },
    /// Experimental: report import names a staged module does not export (export/link mismatches)
    #[command(hide = true)]
    ExportReport {
        /// staged tree to scan (the `HVOLT_KEEP_TS` output of a build)
        ts_root: std::path::PathBuf,
    },
    /// Clean build artifacts
    Clean,
    /// Launch an installed bundle: `<bundle>` or `<bundle>/<ability>`
    /// (`hvolt device app start` is the same launch with `-a/--ability`)
    Start {
        /// `<bundle>` or `<bundle>/<ability>` (default ability: EntryAbility)
        target: String,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Inspect the package cache registry dependencies are installed into
    Deps {
        #[command(subcommand)]
        action: DepsCommand,
    },

    /// Uninstall an app from the device (bundle from the argument or from `hvolt.toml`);
    /// `hvolt device app uninstall` is the same remove with `-k/-s/-m/-v`
    Uninstall {
        /// Bundle name (default: from hvolt.toml)
        bundle: Option<String>,
        /// confirm the removal; without it nothing is uninstalled
        #[arg(long)]
        yes: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Check environment, SDK, tools, device, auth and project consistency
    Doctor {
        /// Validate this product variant (default: the config's `default_product`)
        #[arg(long, value_name = "NAME")]
        product: Option<String>,
    },
    /// Manage connected devices
    Device {
        #[command(subcommand)]
        action: DevAction,
    },
    /// Manage HarmonyOS SDK
    Sdk {
        #[command(subcommand)]
        action: SdkAction,
    },
    /// Manage AppGallery Connect resources (certs, devices)
    Agc {
        #[command(subcommand)]
        action: AgcAction,
    },
    /// Manage hvolt configuration (sdk_path, device_*; see `config get`)
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Show documentation embedded in the binary (hvolt-skill, clean-code, harmony-device-flow)
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
}

/// Embedded documents: list, show, and the command contract
#[derive(Subcommand)]
pub enum SkillAction {
    /// List embedded documents
    List {
        /// Include the content hash (build fingerprint)
        #[arg(short, long)]
        verbose: bool,
        /// One id per line — nothing else (agent-friendly)
        #[arg(long)]
        plain: bool,
    },
    /// Print one embedded document
    Show {
        /// Document id (see `hvolt skill list`)
        name: String,
    },
    /// Return the command contract as JSON: result-data schema and event schemas
    Schema {
        /// Restrict to one command path (dotted, e.g. skill.list); omit for every command
        command: Option<String>,
    },
    /// Return the support verdict for every capability row and command as JSON
    Capabilities,
    /// Check the command registry's internal consistency; JSON verdict, exit 5 on findings
    Check,
}

#[derive(Subcommand)]
pub enum AgcAction {
    /// Login to Huawei AppGallery Connect (opens browser)
    Login {
        /// Print the authorization URL and exit; the caller opens the browser itself
        #[arg(long)]
        print_url: bool,
        /// Complete the login from the callback URL the browser ended on
        #[arg(long)]
        callback: Option<String>,
        /// Wait for the browser callback on this port and finish the login
        #[arg(long)]
        wait: Option<u16>,
    },
    /// List or delete certificates
    Certs {
        #[command(subcommand)]
        action: Option<CertAction>,
    },
    /// List registered devices
    Devices,
    /// Register a device by UDID
    Device {
        #[command(subcommand)]
        action: AgcDeviceAction,
    },
    /// Show current login user info
    Whoami,
}

/// `hvolt agc device` subcommands.
#[derive(Subcommand)]
pub enum AgcDeviceAction {
    /// Register a device UDID (no-op if already registered)
    Add {
        /// Device UDID (hdc shell bm get --udid)
        udid: String,
        /// Display name in AGC (default: hvolt-device-<last 6 of udid>)
        #[arg(long)]
        name: Option<String>,
    },
    /// Delete a device record by its AGC id (see `hvolt agc devices`)
    Delete {
        /// Service-side device id, not the UDID
        id: String,
    },
}

#[derive(Subcommand)]
pub enum CertAction {
    /// Delete a certificate by ID (irreversible server-side operation)
    Delete {
        /// Certificate ID
        id: String,
        /// actually delete (without it the command refuses)
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub enum SdkAction {
    /// Show current SDK configuration and detected paths
    Info,
    /// Check SDK manifest, required components/tools and conditional tool availability
    Check {
        /// SDK root/directory to inspect (default: the resolved SDK)
        #[arg(value_name = "PATH")]
        path: Option<std::path::PathBuf>,
    },
    /// Set SDK path for current project (or --global for all projects)
    Set {
        /// SDK path
        path: String,
        /// Set globally (write to ~/.hvolt/config.json)
        #[arg(long)]
        global: bool,
    },
    /// List installed SDK versions
    List,
    /// List available SDK versions from remote
    ListRemote,
    /// Download and install a specific SDK version
    Download {
        /// SDK version to download (e.g. 26.0.0.23)
        version: String,
        /// Components to install (ets,js,native,previewer,toolchains; default all)
        #[arg(long, value_delimiter = ',')]
        components: Vec<String>,
        /// Report components and sizes only; download nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Switch to a specific SDK version
    Use {
        /// SDK version to use (e.g. 26.0.0.23)
        version: String,
    },
    /// Import an SDK version directory into ~/.hvolt/sdk/
    Import {
        /// Path to an SDK version directory (containing sdk-pkg.json)
        path: String,
    },
    /// Remove an installed SDK version from ~/.hvolt/sdk/
    Remove {
        /// SDK version to remove (e.g. 26.0.0.23)
        version: String,
        /// actually delete (without it the command refuses — irreversible op)
        #[arg(long)]
        yes: bool,
    },
}

/// Dependency actions: flatten what the registry already put on disk into `deps/` and
/// `vendor/`, or fetch one package into `vendor/`
#[derive(Debug, Subcommand)]
pub enum DepAction {
    /// Flatten registry packages that are already on disk into `deps/<scope>/<name>/`
    Sync {
        /// Project directory (default: current directory)
        #[arg(value_name = "DIR")]
        project: Option<PathBuf>,
    },
    /// Download registry packages into `vendor/` and record them in `hvolt.lock`
    Fetch {
        /// Project directory (default: current directory)
        #[arg(value_name = "DIR")]
        project: Option<PathBuf>,
        /// Package to fetch (`@scope/name`); omit to fetch every declared dependency
        #[arg(long)]
        package: Option<String>,
        /// Version to fetch; required with `--package`
        #[arg(long)]
        version: Option<String>,
    },
}

/// Device logs: one hilog dump or a followed stream, with the device's own filters
//
// The switches live in their own struct so `DevAction` stays small: the log face carries two
// dozen switches and boxing the whole group is the honest shape (not an allow).
#[derive(Debug, Clone, clap::Args)]
pub struct DeviceLogArgs {
    /// Log level filter: D|I|W|E|F (comma list)
    #[arg(long)]
    pub level: Option<String>,
    /// Filter by bundle name (matches the process column)
    #[arg(long)]
    pub bundle: Option<String>,
    /// Hilog tag filter, comma-separated (max 10)
    #[arg(short = 'T', long = "tag")]
    pub tag: Option<String>,
    /// Hilog domain filter, comma-separated (max 5)
    #[arg(short = 'D', long = "domain")]
    pub domain: Option<String>,
    /// Filter by pid (used when no bundle is given)
    #[arg(long)]
    pub pid: Option<u32>,
    /// Keyword filter (repeatable; all must match)
    #[arg(long)]
    pub keyword: Vec<String>,
    /// Crash records only (error level, FAULT domain)
    #[arg(long)]
    pub crash: bool,
    /// Follow the stream instead of one dump (--json is not supported while following)
    #[arg(short = 'f', long)]
    pub follow: bool,
    /// Keep only the last N matching lines
    #[arg(long)]
    pub tail: Option<usize>,
    /// Write the raw device stream to this file as well
    #[arg(short = 'o', long)]
    pub out: Option<String>,
    /// Target device (default: configured target)
    #[arg(short = 'd', long)]
    pub device: Option<String>,
    /// Log type to read or clear (hilog -t): app|core|init|kmsg|only_prerelease
    #[arg(long = "type", value_name = "TYPE")]
    pub log_type: Option<String>,
    /// Device-side regular expression (hilog -e); --keyword stays a local substring match
    #[arg(long)]
    pub regex: Option<String>,
    /// Display format (hilog -v): time|epoch|monotonic|msec|usec|nsec|year|zone|wrap|long|color
    #[arg(long)]
    pub format: Option<String>,
    /// Clear the device log buffer (hilog -r); takes only --type
    #[arg(short = 'r', long = "clear")]
    pub clear: bool,
    /// Lowest level the device prints (hilog -b D|I|W|E|F); a device setting
    #[arg(short = 'b', long)]
    pub baselevel: Option<String>,
    /// Persist the --baselevel setting across restarts (hilog --persist)
    #[arg(long)]
    pub persist: bool,
    /// One flushing task (hilog -w): query|start|stop|refresh|clear
    #[arg(short = 'w', long, value_name = "CONTROL")]
    pub flush: Option<String>,
    /// Flushing task file base name (hilog -f; --flush start only)
    #[arg(long = "file")]
    pub flush_file: Option<String>,
    /// Flushing task file size (hilog -l, e.g. 2M; 64KB..16MB; --flush start only)
    #[arg(long = "length")]
    pub flush_length: Option<String>,
    /// Flushing task rotated-file count (hilog -n; --flush start only)
    #[arg(long = "number")]
    pub flush_number: Option<u32>,
    /// Flushing task compression (hilog -m): none|zlib; --flush start only
    #[arg(long = "stream")]
    pub flush_stream: Option<String>,
    /// Flushing task id (hilog -j; --flush start only)
    #[arg(long = "jobid")]
    pub flush_job: Option<u32>,
    /// Query the hilog buffer size (hilog -g, read-only; takes --type)
    #[arg(short = 'g', long = "buffer-size")]
    pub buffer_size: bool,
    /// Set the hilog buffer size (hilog -G, 64KB..16MB; a persistent device setting)
    #[arg(short = 'G', long = "set-buffer-size", value_name = "SIZE")]
    pub set_buffer_size: Option<String>,
    /// Query the hilog statistics (hilog -s, read-only)
    #[arg(short = 's', long)]
    pub statistics: bool,
    /// Clear the hilog statistics (hilog -S; a device setting)
    #[arg(short = 'S', long = "clear-statistics")]
    pub clear_statistics: bool,
    /// Turn private-log display on or off (hilog -p on|off)
    #[arg(short = 'p', long, value_name = "ON|OFF")]
    pub privacy: Option<String>,
    /// Turn kmsg persistence on or off (hilog -k on|off; a persistent device setting)
    #[arg(short = 'k', long, value_name = "ON|OFF")]
    pub kmsg: Option<String>,
    /// One flow-control switch (hilog -Q pidon|pidoff|domainon|domainoff|domainverifyon|domainverifyoff)
    #[arg(short = 'Q', long = "flow-control", value_name = "TYPE")]
    pub flow_control: Option<String>,
}

/// Device parameters: read or write one system parameter (param ls/get/wait/set/save)
//
// The two write faces (set/save) are both validated before a session is opened, and the
// device's own answer is kept.
#[derive(clap::Args)]
pub struct ParamArgs {
    /// List parameters (param ls; the default when no mode is given)
    #[arg(long, conflicts_with_all = ["get", "get_all", "wait", "set", "save"])]
    pub list: bool,
    /// Match this parameter name (param ls [name])
    #[arg(long, requires = "list")]
    pub name: Option<String>,
    /// List with permission filtering (param ls -r)
    #[arg(long, requires = "list")]
    pub recursive: bool,
    /// Read one parameter (param get NAME)
    #[arg(long, value_name = "NAME", conflicts_with_all = ["list", "get_all", "wait", "set", "save"])]
    pub get: Option<String>,
    /// Read every parameter (param get with no name)
    #[arg(long = "get-all", conflicts_with_all = ["list", "get", "wait", "set", "save"])]
    pub get_all: bool,
    /// Wait for a parameter to match (param wait NAME [VALUE] [TIMEOUT])
    #[arg(long, value_name = "NAME", conflicts_with_all = ["list", "get", "get_all", "set", "save"])]
    pub wait: Option<String>,
    /// Value to wait for (param wait NAME VALUE)
    #[arg(long = "wait-value", value_name = "VALUE", requires = "wait")]
    pub wait_value: Option<String>,
    /// Wait budget in seconds (1..=3600; the device default is 30)
    #[arg(long = "wait-timeout", value_name = "SECONDS", requires = "wait")]
    pub wait_timeout: Option<u32>,
    /// Set a parameter (param set NAME VALUE); the old value is one --get away
    #[arg(long, value_name = "NAME", conflicts_with_all = ["list", "get", "get_all", "wait", "save"])]
    pub set: Option<String>,
    /// Value for --set (required with it; an empty or control-character value is refused)
    #[arg(long = "set-value", value_name = "VALUE", requires = "set")]
    pub set_value: Option<String>,
    /// Persist parameters (param save)
    #[arg(long, conflicts_with_all = ["list", "get", "get_all", "wait", "set"])]
    pub save: bool,
    /// Target device (default: configured target)
    #[arg(short = 'd', long)]
    pub device: Option<String>,
}

#[derive(Subcommand)]
// Deferred for the same reason as `Command`: these 33 device variants fold every argument chain
// into one frame (0x115000 bytes measured), which alone overruns a libtest thread's 2 MiB stack
// when nested under `Command`'s own frame.
#[command(defer = true)]
pub enum DevAction {
    /// List connected devices
    List {
        /// Add transport/state/connection/source and the persisted target to the text listing
        #[arg(short, long)]
        verbose: bool,
        /// Skip the live TCP probe of registered connections; their state is then reported from
        /// the registry only (no daemon is contacted)
        #[arg(long)]
        no_probe: bool,
        /// Probe this IPv4 network for hdc daemons (`/24`../`32`, e.g. 192.168.3.0/24); one
        /// opening frame per reachable host, no command and no registry write
        #[arg(long, value_name = "CIDR")]
        scan: Option<String>,
        /// Whole-scan budget in milliseconds (default 20000); the scan stops there
        #[arg(long = "scan-timeout-ms", value_name = "MS")]
        scan_timeout_ms: Option<u64>,
    },
    /// Connect to a device via TCP
    Connect { addr: String },
    /// System information: model, OS, ABI, memory, storage - each field with its source
    Info {
        /// System ability list (hidumper -ls)
        #[arg(long)]
        services: bool,
        /// Per-process CPU usage (hidumper --cpuusage)
        #[arg(long)]
        cpu: bool,
        /// Memory view (hidumper --mem)
        #[arg(long)]
        memory: bool,
        /// Network view (hidumper --net)
        #[arg(long)]
        network: bool,
        /// Storage view (hidumper --storage)
        #[arg(long)]
        storage: bool,
        /// IPC view (hidumper --ipc)
        #[arg(long)]
        ipc: bool,
        /// CPU frequency of every core (hidumper --cpufreq)
        #[arg(long)]
        cpufreq: bool,
        /// One system ability by name (hidumper -s <SA>; `hidumper -ls` lists them)
        #[arg(long, value_name = "SA")]
        sa: Option<String>,
        /// One process's memory map (hidumper --mem-smaps <pid>; debug-version apps only)
        #[arg(long = "mem-smaps", value_name = "PID")]
        mem_smaps: Option<u32>,
        /// Export the requested views into /data/log/hidumper on the device (hidumper --zip)
        #[arg(long)]
        zip: bool,
        /// List the system information clusters (hidumper -lc, read-only)
        #[arg(long = "list-clusters")]
        list_clusters: bool,
        /// Dump every system information cluster (hidumper -c)
        #[arg(long = "clusters")]
        clusters: bool,
        /// Dump only this cluster label (hidumper -c <label>; repeatable)
        #[arg(short = 'c', long = "cluster", value_name = "LABEL")]
        cluster: Vec<String>,
        /// Simplified memory dump (hidumper --mem [pid] --prune; use with --memory)
        #[arg(long)]
        prune: bool,
        /// JS heap snapshot of one process (hidumper --mem-jsheap <pid>; debuggable apps only)
        #[arg(long = "mem-jsheap", value_name = "PID")]
        mem_jsheap: Option<u32>,
        /// Target pid for --cpu/--memory/--network/--storage/--ipc (hidumper <view> <pid>)
        #[arg(long)]
        pid: Option<u32>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// List the device process table (read-only; nothing is signalled)
    Process {
        /// Keep only rows whose pid or command line contains this (case-insensitive)
        #[arg(long)]
        filter: Option<String>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// One read-only PNG screenshot plus its manifest
    Capture {
        /// output PNG path (default: hvolt-capture-<ts>.png)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// One read-only performance time series (CPU/load/memory)
    Perf {
        #[command(subcommand)]
        action: PerfAction,
    },
    /// Media library: ls/query plus import/export/delete (mediatool + documented media_fuse import)
    Media {
        #[command(subcommand)]
        action: MediaAction,
    },
    /// One reproducible read-only diagnostic archive (manifest, info, process, log, params, faults)
    Diag {
        /// Output path (default: hvolt-diag-<serial>-<utc>.tar)
        #[arg(short = 'o', long)]
        out: Option<String>,
        /// Cap the log snapshot at this many bytes
        #[arg(long)]
        max_log_bytes: Option<usize>,
        /// Ask the device for at most this many log lines
        #[arg(long)]
        max_log_lines: Option<usize>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Bundle facts (bm dump) plus install/uninstall/clean/enable/disable and the aa debug leaves
    App {
        #[command(subcommand)]
        action: AppAction,
    },
    /// Run a bounded monkey suite through `wukong exec` (injects input: needs --allow-input)
    Monkey {
        /// bundle the run is confined to (`wukong exec -b`; the tool would otherwise walk the
        /// whole device)
        bundle: String,
        /// recorded seed (`-s`), so the run can be replayed
        #[arg(short = 's', long)]
        seed: Option<u32>,
        /// iteration bound (`-c`); mutually exclusive with --duration
        #[arg(short = 'c', long, value_name = "N")]
        iterations: Option<u32>,
        /// time bound in seconds (`-T` in minutes, rounded up); mutually exclusive with --iterations
        #[arg(short = 'T', long = "duration", value_name = "SECONDS")]
        duration: Option<u64>,
        /// interval between events in milliseconds (`-i`, default 200)
        #[arg(
            short = 'i',
            long = "interval",
            value_name = "MS",
            default_value_t = 200
        )]
        interval: u32,
        /// capture a screenshot per event (`-I`)
        #[arg(short = 'I', long = "screenshots")]
        screenshots: bool,
        /// black/white screen detection (`-B`; implies --screenshots)
        #[arg(short = 'B', long = "bw-check")]
        bw_check: bool,
        /// grant this one run the right to inject input; without it the run is refused at plan
        /// time and no device is contacted
        #[arg(long = "allow-input")]
        allow_input: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Read the current UI tree (read-only)
    Ui {
        #[command(subcommand)]
        action: UiAction,
    },
    /// Capture one bounded hitrace window into a local file (read-only)
    Trace {
        #[command(subcommand)]
        action: TraceAction,
    },
    /// Run one command on the device (argument boundaries preserved)
    Shell {
        /// Command and its arguments; each element stays one argument
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            required = true,
            value_name = "ARGV"
        )]
        argv: Vec<String>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
        /// Run the command inside this bundle's debug sandbox (hdc `shell -b <bundlename>`)
        #[arg(short = 'b', long)]
        bundle: Option<String>,
    },
    /// Copy files to or from the device
    File {
        #[command(subcommand)]
        action: DeviceFileAction,
    },
    /// Device logs: one hilog dump (or a followed stream) with the event each line encodes
    Log(Box<DeviceLogArgs>),
    /// Device fault records: list, read, or export the crash logs HiviewDFX keeps
    Fault {
        #[command(subcommand)]
        action: DeviceFaultAction,
    },
    /// Connect to a device over TCP and keep it in the connected-target registry (hdc tconn)
    Tconn {
        /// Device daemon address: `<ip>:<port>`, or `<port>` for 127.0.0.1
        #[arg(value_name = "[IP:]PORT", required_unless_present = "server")]
        addr: Option<String>,
        /// Daemon address override for this call (the hdc `-s [ip:]port` slot)
        #[arg(short = 's', long, value_name = "[IP:]PORT")]
        server: Option<String>,
        /// Drop the connection and remove it from the registry (hdc `tconn -remove`)
        #[arg(short = 'r', long)]
        remove: bool,
    },
    /// Check that the device daemon answers the hdc handshake (hdc checkserver)
    Checkserver {
        /// Daemon address to check (the hdc `-s [ip:]port` slot); default: the configured target
        #[arg(short = 's', long, value_name = "[IP:]PORT")]
        server: Option<String>,
    },
    /// System parameters (param): ls/get/wait read; set/save write
    Param(Box<ParamArgs>),
    /// The device's toybox utilities (read-only listing/modes)
    Toybox {
        /// Show every utility's path (toybox --long)
        #[arg(long)]
        long: bool,
        /// Show the toybox version (toybox --version)
        #[arg(long)]
        version: bool,
        /// Show toybox usage (toybox --help)
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Device power state: `help` plus the four `power-shell` state changes
    Power {
        /// Show power-shell help (the read-only face)
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Set the power mode: 600 normal, 601 power save, 602 performance, 603 extreme power save
        #[arg(long, value_name = "MODE")]
        setmode: Option<u16>,
        /// Wake the device and turn the screen on (power-shell wakeup)
        #[arg(long)]
        wakeup: bool,
        /// Suspend the device and turn the screen off (power-shell suspend)
        #[arg(long)]
        suspend: bool,
        /// Override the auto screen-off time in milliseconds (power-shell timeout -o MS)
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout: Option<String>,
        /// Restore the auto screen-off time saved before the override (power-shell timeout -r)
        #[arg(long = "timeout-restore")]
        timeout_restore: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Public events (cem): --help/--dump are read-only; --publish sends a custom event
    Event {
        /// Show cem help
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Print public-event information (cem dump)
        #[arg(long)]
        dump: bool,
        /// Print every event since boot (cem dump -a)
        #[arg(long)]
        all: bool,
        /// Query one event name (cem dump -e) or name the event to publish (cem publish -e)
        #[arg(long = "event", value_name = "EVENT")]
        event: Option<String>,
        /// Publish a custom public event (cem publish; system events are refused)
        #[arg(long)]
        publish: bool,
        /// Payload carried by --publish (cem publish -d)
        #[arg(long, value_name = "DATA")]
        data: Option<String>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Notifications (anm): --help/--dump are read-only; --setting is refused
    Notification {
        /// Show anm help
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Print notification information (anm dump)
        #[arg(long)]
        dump: bool,
        /// Active notifications (anm dump -A)
        #[arg(long)]
        active: bool,
        /// Recent notifications (anm dump -R)
        #[arg(long)]
        recent: bool,
        /// Distributed notifications (anm dump -D)
        #[arg(long)]
        distributed: bool,
        /// One bundle's notifications (anm dump -b)
        #[arg(long)]
        bundle: Option<String>,
        /// One user's notifications (anm dump -u)
        #[arg(long = "user-id", value_name = "UID")]
        user_id: Option<u32>,
        /// Set notification parameters — refused
        #[arg(long)]
        setting: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Access tokens (atm): --help/--perm-help/--dump are read-only; --grant/--cancel/--reset
    /// are the write face (atm perm), refused by the device unless the token is a debug HAP
    Permission {
        /// Show atm help
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Show `atm perm -h`
        #[arg(long = "perm-help")]
        perm_help: bool,
        /// Query access-control data (atm dump)
        #[arg(long)]
        dump: bool,
        /// Query all permission definitions (atm dump -d)
        #[arg(long)]
        definitions: bool,
        /// Query all process token ids (atm dump -t)
        #[arg(long)]
        tokens: bool,
        /// Permission name (atm dump -p filter; atm perm -g/-c -p)
        #[arg(long = "permission", value_name = "NAME")]
        permission_name: Option<String>,
        /// Token id (atm dump -i filter; atm perm -i selector)
        #[arg(long = "token-id", value_name = "ID")]
        token_id: Option<u32>,
        /// Bundle name (atm dump -b filter; atm perm -r -b selector)
        #[arg(long)]
        bundle: Option<String>,
        /// Filter by process name (atm dump -n)
        #[arg(long = "process", value_name = "NAME")]
        process: Option<String>,
        /// Grant a permission (atm perm -g; needs --token-id and --permission)
        #[arg(long)]
        grant: bool,
        /// Cancel a permission (atm perm -c; needs --token-id and --permission)
        #[arg(long)]
        cancel: bool,
        /// Reset user_grant state (atm perm -r; needs --token-id or --bundle)
        #[arg(long)]
        reset: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Device debug entry (devicedebug): --help is read-only; --kill signals a debug app pid
    Devicedebug {
        /// Show devicedebug help
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Send a signal to a debuggable app pid (devicedebug kill -<signal> <pid>)
        #[arg(long, value_name = "PID")]
        kill: Option<u32>,
        /// Signal number for --kill, 1..=64 (default: 9, SIGKILL)
        #[arg(long, value_name = "SIGNAL")]
        signal: Option<u8>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Online profiler (hiprofiler_cmd): --list/--get-port are read-only
    Hiprofiler {
        /// List the profiler plugins (hiprofiler_cmd --list)
        #[arg(long)]
        list: bool,
        /// Print the grpc address (hiprofiler_cmd --getport)
        #[arg(long = "get-port")]
        get_port: bool,
        /// Run one online capture session: the plugin list in this config (`hiprofiler_cmd -c`);
        /// the device reads it under /data/local/tmp
        #[arg(long, value_name = "CONFIG")]
        capture: Option<String>,
        /// Where the session writes its trace on the device (`hiprofiler_cmd -o`)
        #[arg(long, value_name = "DEVICE-PATH")]
        out: Option<String>,
        /// The session's own duration in seconds (`hiprofiler_cmd -t`, 1..=3600)
        #[arg(long, value_name = "SECONDS")]
        seconds: Option<u32>,
        /// Kill the profiler stack (`hiprofiler_cmd -k`): profilerd, plugins, native_memoryd
        #[arg(long)]
        kill: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Input injection tool (uinput): one mouse/keyboard/touch event, or --tool-help
    Uinput {
        /// Show uinput usage (`uinput --help`); cannot be combined with an action
        #[arg(long = "tool-help")]
        tool_help: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
        /// Mouse move (`-M -m DX DY`); four values are the traced form and need --trace
        #[arg(long = "mouse-move", num_args = 2..=4, value_names = ["DX", "DY"])]
        mouse_move: Option<Vec<u32>>,
        /// Mouse button click, button id 0..=7 (`-M -c <buttonId>`)
        #[arg(long = "mouse-click", value_name = "BUTTON")]
        mouse_click: Option<u8>,
        /// Mouse button press, button id 0..=7 (`-M -d <buttonId>`)
        #[arg(long = "mouse-down", value_name = "BUTTON")]
        mouse_down: Option<u8>,
        /// Mouse button release, button id 0..=7 (`-M -u <buttonId>`)
        #[arg(long = "mouse-up", value_name = "BUTTON")]
        mouse_up: Option<u8>,
        /// Key press by key code (`-K -d <keyCode>`)
        #[arg(long = "key-down", value_name = "KEYCODE")]
        key_down: Option<u32>,
        /// Key release by key code (`-K -u <keyCode>`)
        #[arg(long = "key-up", value_name = "KEYCODE")]
        key_up: Option<u32>,
        /// Type ASCII text (`-K -t <text>`, at most 2000 characters)
        #[arg(long = "key-text", value_name = "TEXT")]
        key_text: Option<String>,
        /// Touch tap at X Y (`-T -c <x> <y>`; --interval adds the click interval)
        #[arg(long = "touch-tap", num_args = 2, value_names = ["X", "Y"])]
        touch_tap: Option<Vec<u32>>,
        /// Touch swipe from X1 Y1 to X2 Y2 (`-T -m ...`; --keep-time/--smooth-time optional)
        #[arg(long = "touch-swipe", num_args = 4, value_names = ["X1", "Y1", "X2", "Y2"])]
        touch_swipe: Option<Vec<u32>>,
        /// Traced mouse move: four coordinates describe the path (`-M -m ... --trace`)
        #[arg(long)]
        trace: bool,
        /// Mouse trace or touch swipe smooth time in ms (1..=15000)
        #[arg(long = "smooth-time", value_name = "MS")]
        smooth_time: Option<u32>,
        /// Touch swipe hold time in ms (0..=60000, device `-k`)
        #[arg(long = "keep-time", value_name = "MS")]
        keep_time: Option<u32>,
        /// Touch tap click interval in ms (1..=450)
        #[arg(long = "interval", value_name = "MS")]
        interval: Option<u32>,
    },
    /// JDWP-debuggable processes (jpid snapshot / track-jpid bounded stream)
    Jpid {
        /// Stream pushed updates (track-jpid) instead of one snapshot
        #[arg(long)]
        track: bool,
        /// Show release apps too (-p)
        #[arg(long)]
        all: bool,
        /// Include the debug/release tag (track -a)
        #[arg(long)]
        tag: bool,
        /// Stop after this many pushed snapshots (1..=100)
        #[arg(long, value_name = "N", default_value_t = 1)]
        updates: usize,
        /// Idle budget for one update, in seconds (1..=3600)
        #[arg(long = "timeout", value_name = "SECONDS", default_value_t = 10)]
        timeout_s: u64,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Full device system report (bugreport [FILE])
    Bugreport {
        /// Write the report to this local file (atomic; never replaces on failure)
        #[arg(short = 'o', long, value_name = "FILE")]
        out: Option<std::path::PathBuf>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Discover devices listening on TCP via LAN UDP broadcast (hdc discover)
    Discover {
        /// Broadcast port (default 8710, the hdc daemon port)
        #[arg(long, default_value_t = 8710)]
        port: u16,
        /// How long to collect answers, in seconds (1..=60)
        #[arg(long = "timeout", value_name = "SECONDS", default_value_t = 2)]
        timeout_s: u64,
    },
    /// Spawn a subserver that listens on one address for one device serial (hdc spawn-sub)
    SpawnSub {
        /// Device serial to serve
        #[arg(long, value_name = "SERIAL")]
        serial: String,
        /// Listen address: `<ip>:<port>` or `<port>` for 127.0.0.1
        #[arg(long, value_name = "[IP:]PORT")]
        listen: String,
    },
    /// Kill every subserver hvolt spawned (hdc killall-sub)
    KillallSub {},
    /// Internal: run the subserver child process (spawned by `device spawn-sub`)
    #[command(hide = true)]
    SubserverRun {
        /// internal: the target device to serve (spawned by `device spawn-sub`; not for direct use)
        #[arg(short = 'i', long)]
        serial: String,
        /// internal: the local address to listen on (spawned by `device spawn-sub`)
        #[arg(short = 'o', long)]
        listen: String,
    },
    /// Generate the host RSA key pair (keygen FILE, FILE.pub) — no device is contacted
    Keygen {
        /// Private key path; the public half is written to FILE.pub
        file: String,
        /// Replace an existing pair
        #[arg(long)]
        force: bool,
    },
}

/// Whether the parsed command line asked for the result envelope.
///
/// Read from the parse result, not from the raw tokens: a `--json` that clap handed to a
/// positional argument (a `device shell` argv) was never a flag, and treating it as one would
/// answer with an envelope the caller did not ask for.
static JSON_REQUESTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Whether the answer already printed a JSON object, so the top-level fallback stays quiet.
static JSON_EMITTED: AtomicBool = AtomicBool::new(false);

/// The deepest parsed subcommand, joined with `.` — the registry's command path.
static COMMAND_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The process's real stdout, kept when the human output of a payload-less command is diverted
/// to stderr so that `--json` still leaves exactly one JSON object on stdout.
static REAL_STDOUT: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// `--version`'s long line: this binary's version plus the SDK platform the installed SDK
/// declares.
///
/// The platform is not hvolt's to hardcode (`concat!` would force a literal): the installed SDK
/// answers it from `ets/oh-uni-package.json` `platformVersion`, the same value
/// `hvolt init` writes into `compileSdkVersion`. `clap` takes a `&'static str`, so the composed
/// line is leaked once per process — there is exactly one version line per process.
fn long_version_line() -> &'static str {
    match crate::sdk::manage::installed_platform_version() {
        Some(sdk) if !sdk.is_empty() => {
            Box::leak(format!("{} (SDK {sdk})", env!("CARGO_PKG_VERSION")).into_boxed_str())
        }
        _ => env!("CARGO_PKG_VERSION"),
    }
}

pub fn parse() -> Args {
    use clap::CommandFactory;
    // hdc spells the client working directory as a one-dash long option (`-cwd`); clap wants
    // `--cwd`, so the exact token is normalized before parsing instead of growing a second flag.
    let mut argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
    for arg in argv.iter_mut() {
        if arg == "-cwd" {
            *arg = std::ffi::OsString::from("--cwd");
        }
    }
    // The examples the registry already carries are rendered into `--help` here, so one table
    // stays the only source of the command-line examples (they used to be reachable only
    // through `skill schema`). `build()` first: the subcommand tree is deferred, so a command
    // walk before it sees no leaves at all.
    // Two names moved under `device`: they still answer, with the path that replaced them, so
    // a script that calls the old name gets the replacement instead of clap's bare
    // "unrecognized subcommand".
    if let Some((path, message, hint)) = retired_command(&argv) {
        let _ = JSON_REQUESTED.set(argv.iter().any(|arg| arg == "--json"));
        let _ = COMMAND_ID.set(path.to_string());
        let code = Code::new("CLI.USAGE").unwrap_or_else(|_| Code::internal());
        report_and_exit(Error::new(code, message).hint(Hint::suggestion(hint)));
    }
    let command = decorate(Args::command().long_version(long_version_line()));
    let matches = command.get_matches_from(argv);
    let _ = JSON_REQUESTED.set(json_flag(&matches));
    let _ = COMMAND_ID.set(subcommand_path(&matches));
    Args::from_arg_matches(&matches).unwrap_or_else(|error| error.exit())
}

/// A top-level name that moved under `device`, with where it went.
///
/// The retired names are read off the raw argv, before clap: the point is to answer them with a
/// redirect even when the rest of the line (the old flag set) no longer parses.
fn retired_command(
    argv: &[std::ffi::OsString],
) -> Option<(&'static str, &'static str, &'static str)> {
    let words: Vec<&str> = argv
        .iter()
        .skip(1)
        .filter_map(|arg| arg.to_str())
        .filter(|arg| !arg.starts_with('-'))
        .take(2)
        .collect();
    match words.first().copied()? {
        "screenshot" => Some((
            "device.capture",
            "`hvolt screenshot` moved to `hvolt device capture`",
            "run `hvolt device capture -o <OUT>`: one PNG plus its manifest, and `--json` answers \
             the same envelope",
        )),
        "ui" => Some(match words.get(1).copied() {
            Some("dump") => (
                "device.ui.dump",
                "`hvolt ui dump` moved to `hvolt device ui dump`",
                "run `hvolt device ui dump`",
            ),
            Some("test") => (
                "device.ui.test",
                "`hvolt ui test` moved to `hvolt device ui test`",
                "run `hvolt device ui test` — same assertions, same exit codes",
            ),
            _ => (
                "device.ui",
                "`hvolt ui` moved to `hvolt device ui`",
                "run `hvolt device ui dump` or `hvolt device ui test`",
            ),
        }),
        _ => None,
    }
}

/// The registry path of the parsed command: the subcommand names joined with `.`.
fn subcommand_path(matches: &clap::ArgMatches) -> String {
    let mut id = String::new();
    let mut current = matches;
    while let Some((name, next)) = current.subcommand() {
        if !id.is_empty() {
            id.push('.');
        }
        id.push_str(name);
        current = next;
    }
    id
}

/// Whether `--json` was parsed as a flag anywhere on the command line.
fn json_flag(matches: &clap::ArgMatches) -> bool {
    fn asked(matches: &clap::ArgMatches) -> bool {
        matches
            .try_get_one::<bool>("json")
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false)
    }
    if asked(matches) {
        return true;
    }
    let mut current = matches;
    while let Some((_, next)) = current.subcommand() {
        if asked(next) {
            return true;
        }
        current = next;
    }
    false
}

/// Render the registry's examples into every leaf's `--help`.
fn decorate(command: clap::Command) -> clap::Command {
    let mut command = command;
    command.build();
    let names: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_string())
        .collect();
    for name in names {
        command = command.mut_subcommand(&name, |sub| attach_examples(sub, ""));
    }
    command
}

fn attach_examples(command: clap::Command, prefix: &str) -> clap::Command {
    let name = command.get_name().to_string();
    let path = if prefix.is_empty() {
        name
    } else {
        format!("{prefix}.{name}")
    };
    let names: Vec<String> = command
        .get_subcommands()
        .map(|sub| sub.get_name().to_string())
        .collect();
    if names.is_empty() {
        return add_examples(command, &path);
    }
    let mut command = command;
    for child in names {
        let path = path.clone();
        command = command.mut_subcommand(&child, move |sub| attach_examples(sub, &path));
    }
    command
}

/// Append the row's examples under `Examples:` after any help text the command already carries.
fn add_examples(command: clap::Command, path: &str) -> clap::Command {
    let Some(row) = crate::support::registry::spec(path) else {
        return command;
    };
    if row.examples.is_empty() {
        return command;
    }
    let mut text = String::from("Examples:");
    for example in row.examples {
        text.push_str("\n  hvolt ");
        text.push_str(&example.argv.join(" "));
        if !example.why.is_empty() {
            text.push_str("   # ");
            text.push_str(example.why);
        }
    }
    match command
        .get_after_help()
        .map(|existing| existing.to_string())
    {
        Some(existing) => command.after_help(format!("{existing}\n\n{text}")),
        None => command.after_help(text),
    }
}

/// The executable leaves of the command tree, as the parser builds it.
pub(crate) fn clap_leaves() -> Vec<crate::support::registry::Leaf> {
    clap_tree().0.clone()
}

/// The grouping paths of that tree (a command with subcommands, which runs nothing itself).
pub(crate) fn clap_groups() -> Vec<crate::support::registry::Leaf> {
    clap_tree().1.clone()
}

/// One command's `about` from the tree itself, or `None` when no such path exists.
///
/// This is the one home of the human wording: the registry does not repeat it, so the contract
/// and `--help` cannot say different things about one command.
pub(crate) fn about_of(path: &str) -> Option<String> {
    let (leaves, groups) = clap_tree();
    leaves
        .iter()
        .chain(groups.iter())
        .find(|leaf| leaf.path == path)
        .map(|leaf| leaf.about.clone())
}

fn clap_tree() -> &'static (
    Vec<crate::support::registry::Leaf>,
    Vec<crate::support::registry::Leaf>,
) {
    static TREE: std::sync::OnceLock<(
        Vec<crate::support::registry::Leaf>,
        Vec<crate::support::registry::Leaf>,
    )> = std::sync::OnceLock::new();
    TREE.get_or_init(|| {
        use clap::CommandFactory;
        let mut command = Args::command();
        command.build();
        let mut leaves = Vec::new();
        let mut groups = Vec::new();
        for sub in command
            .get_subcommands()
            .filter(|sub| sub.get_name() != "help")
        {
            walk_command(sub, "", &mut leaves, &mut groups);
        }
        (leaves, groups)
    })
}

fn walk_command(
    command: &clap::Command,
    prefix: &str,
    leaves: &mut Vec<crate::support::registry::Leaf>,
    groups: &mut Vec<crate::support::registry::Leaf>,
) {
    let path = if prefix.is_empty() {
        command.get_name().to_string()
    } else {
        format!("{prefix}.{}", command.get_name())
    };
    let about = command
        .get_about()
        .map(|about| about.to_string())
        .unwrap_or_default();
    // `help` is clap's own subcommand, not a leaf of this surface.
    let children: Vec<&clap::Command> = command
        .get_subcommands()
        .filter(|child| child.get_name() != "help")
        .collect();
    if children.is_empty() {
        leaves.push(crate::support::registry::Leaf { path, about });
        return;
    }
    groups.push(crate::support::registry::Leaf {
        path: path.clone(),
        about,
    });
    for child in children {
        walk_command(child, &path, leaves, groups);
    }
}

/// Whether the parsed command line asked for the result envelope.
pub fn json_requested() -> bool {
    JSON_REQUESTED.get().copied().unwrap_or(false)
}

/// The parsed command's registry path (`device.app.info`); empty when nothing was parsed.
pub fn command_id() -> &'static str {
    COMMAND_ID.get().map(String::as_str).unwrap_or_default()
}

/// Whether a JSON object already went to stdout for this run.
pub fn json_emitted() -> bool {
    JSON_EMITTED.load(Ordering::Relaxed)
}

/// Print one JSON object to the real stdout and remember that the answer was machine-readable.
///
/// Every `--json` producer goes through here, so the top-level fallback can tell an answer that
/// carried its own payload from one that did not.
pub fn emit(envelope: &Envelope) {
    let envelope = attach_report(envelope.clone());
    emit_raw(&envelope)
}

/// The answer plus what the run recorded on the side (`ffi::report`): every stage a command ran
/// and every file it wrote belongs to the envelope, not to a channel only the embedder reads.
///
/// A command that already named its own artifacts keeps them; the recorded ones are appended
/// when the path is new, so `capture` and `pack` can both answer with one list.
fn attach_report(envelope: Envelope) -> Envelope {
    let report = crate::ffi::report::peek();
    let mut envelope = envelope;
    for stage in report.stages {
        envelope = envelope.with_stage(stage);
    }
    let mut listed: Vec<String> = envelope
        .artifacts()
        .iter()
        .map(|artifact| artifact.path().to_string())
        .collect();
    for artifact in report.artifacts {
        if !listed.contains(&artifact.path().to_string()) {
            listed.push(artifact.path().to_string());
            envelope = envelope.with_artifact(artifact);
        }
    }
    envelope
}

fn emit_raw(envelope: &Envelope) {
    emit_text(&serde_json::to_string_pretty(envelope).expect("envelope serialises"));
}

/// Print a command's own JSON payload (a `skill` document) and mark the answer as emitted.
pub fn emit_value(payload: &serde_json::Value) {
    emit_text(&serde_json::to_string_pretty(payload).expect("payload serialises"));
}

fn emit_text(text: &str) {
    use std::io::Write;
    JSON_EMITTED.store(true, Ordering::Relaxed);
    match REAL_STDOUT.get() {
        // The human output was diverted to stderr; the answer still belongs on real stdout.
        Some(stdout) => {
            let mut stdout = stdout;
            let _ = writeln!(stdout, "{text}");
            let _ = stdout.flush();
        }
        None => println!("{text}"),
    }
}

/// Send everything the command prints as text to stderr.
///
/// A payload-less command cannot answer `--json` with only JSON unless its human lines leave
/// stdout; diverting fd 1 keeps them visible (on stderr) while the contract envelope — printed
/// through [`emit`] on the saved descriptor — stays the only thing on stdout.
pub fn divert_human_output() {
    #[cfg(unix)]
    {
        use std::os::fd::FromRawFd;
        // SAFETY: `dup`/`dup2` on the process's own standard descriptors, each return checked.
        #[allow(unsafe_code)] // documented site: fd redirection, no safe wrapper in std
        unsafe {
            let saved = libc::dup(libc::STDOUT_FILENO);
            if saved < 0 {
                return;
            }
            let _ = REAL_STDOUT.set(std::fs::File::from_raw_fd(saved));
            let _ = libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO);
        }
    }
}

/// Report a failure and stop with the status its code carries.
///
/// One exit path for every failure that does not have an `Error` in hand: the text face is
/// `✗ [CODE] message` (plus the hint), and `--json` answers with the contract envelope.
pub fn report_and_exit(error: Error) -> ! {
    let exit = error.exit_code();
    if json_requested() {
        if !json_emitted() {
            emit(&Envelope::new(command_id()).fail(error));
        }
    } else {
        report(&error);
    }
    crate::support::cli_exit(exit)
}

/// Print one failure the way the text face spells it: `✗ [CODE] message`, then the hint.
pub fn report(error: &Error) {
    let diagnostic = error.diagnostic();
    eprintln!("✗ [{}] {}", diagnostic.code(), diagnostic.message());
    if let Some(hint) = diagnostic.repair_hint() {
        eprintln!("  → {}", hint.text());
    }
}

/// Build the `Error` for `code`/`message` and hand it to [`report_and_exit`].
pub fn fail(code: &str, message: impl std::fmt::Display) -> ! {
    let code = Code::new(code).unwrap_or_else(|_| Code::internal());
    report_and_exit(Error::new(code, message.to_string()))
}

/// Stop with `code`'s status without printing a second failure line (the command already
/// printed its findings, e.g. a gate that answered with diagnostics).
pub fn exit_with_code(code: &str) -> ! {
    let code = Code::new(code).unwrap_or_else(|_| Code::internal());
    crate::support::cli_exit(code.exit().as_i32())
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Show all configuration values
    Get,
    /// Set a configuration key (valid keys are listed by `hvolt config get`)
    Set {
        /// Configuration key
        key: String,
        /// Configuration value
        value: String,
    },
    /// Unset a configuration key
    Unset {
        /// Configuration key to remove
        key: String,
    },
}

#[derive(Subcommand)]
pub enum DeviceFileAction {
    /// Copy a file onto the device
    Push {
        /// path on this machine
        local: String,
        /// path on the device (e.g. /data/local/tmp/x)
        remote: String,
        /// Write into this bundle's sandbox (same as `hdc file send -b`)
        #[arg(short = 'b', long)]
        bundle: Option<String>,
        /// Only send entries the device does not already have (size and mtime)
        #[arg(long)]
        newer: bool,
        /// Hold the target file timestamp (hdc file send -a)
        #[arg(short = 'a', long = "preserve-timestamps")]
        preserve_timestamps: bool,
        /// Compress the transfer (hdc file send -z, LZ4)
        #[arg(short = 'z', long)]
        compress: bool,
        /// Sync the source file mode/owner (hdc file send -m)
        #[arg(short = 'm', long = "preserve-mode")]
        preserve_mode: bool,
        /// Client working directory sent with the request (hdc file send -cwd)
        #[arg(long = "cwd", value_name = "DIR")]
        cwd: Option<String>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Copy a file or directory tree from the device (a failed transfer never replaces the destination)
    Pull {
        /// path on the device (a directory is walked and pulled file by file)
        remote: String,
        /// path on this machine
        local: String,
        /// Only receive entries the local tree does not already have (size and mtime)
        #[arg(long)]
        newer: bool,
        /// Hold the local file timestamp (hdc file recv -a)
        #[arg(short = 'a', long = "preserve-timestamps")]
        preserve_timestamps: bool,
        /// Ask the device to compress the transfer (hdc file recv -z, LZ4)
        #[arg(short = 'z', long)]
        compress: bool,
        /// Sync the device entry's mode/owner (hdc file recv -m)
        #[arg(short = 'm', long = "preserve-mode")]
        preserve_mode: bool,
        /// Client working directory sent with the request (hdc file recv -cwd)
        #[arg(long = "cwd", value_name = "DIR")]
        cwd: Option<String>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
}

/// Device fault records: enumerate, read one record, or copy one record's bytes
#[derive(Subcommand)]
pub enum DeviceFaultAction {
    /// List the records the device keeps (newest first, as the device prints them)
    List {
        /// Only records whose process/module matches
        #[arg(long)]
        process: Option<String>,
        /// Inclusive lower bound, `YYYY-MM-DD HH:MM:SS`
        #[arg(long)]
        since: Option<String>,
        /// Inclusive upper bound, `YYYY-MM-DD HH:MM:SS`
        #[arg(long)]
        until: Option<String>,
        /// At most this many records
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Print one record's body: `latest`, a record id, or a record file name
    Show {
        /// `latest`, a record id, or a record file name
        target: String,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Copy one record to a local path (atomic; the bytes and their source are reported)
    Export {
        /// `latest`, a record id, or a record file name
        target: String,
        /// local destination path
        #[arg(short = 'o', long)]
        out: String,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum UiAction {
    /// Find components in the current layout and assert on the match (read-only; no input injection)
    Test {
        /// component text to match (case-sensitive substring)
        #[arg(long)]
        text: Option<String>,
        /// component type to match (exact, e.g. Button)
        #[arg(long = "type")]
        node_type: Option<String>,
        /// resource id to match (exact, the layout's id/hashcode attribute)
        #[arg(long = "resource-id")]
        resource_id: Option<String>,
        /// fail unless at least one component matches
        #[arg(long)]
        exists: bool,
        /// fail when any component matches
        #[arg(long)]
        absent: bool,
        /// keep the raw dump at this local path (default: a temporary file)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// target device (default: configured target)
        #[arg(short, long)]
        device: Option<String>,
        /// assertion suite file (JSON or TOML): an ordered list of read-only assertions; an
        /// action step (click/swipe/key) is parsed and refused, never dispatched
        #[arg(long, value_name = "FILE")]
        assertions: Option<std::path::PathBuf>,
        /// how --text compares: contains|exact|regex (default: contains)
        #[arg(long = "match", value_name = "MODE")]
        match_mode: Option<String>,
        /// per-assertion retry budget in milliseconds (0 = one attempt; default 0)
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout_ms: Option<u64>,
        /// wait between attempts in milliseconds (default 200; only while a budget has room)
        #[arg(long = "interval-ms", value_name = "MS")]
        interval_ms: Option<u64>,
        /// dump this bundle's window instead of the focused one (read-only window target)
        #[arg(long, value_name = "BUNDLE", conflicts_with = "window")]
        bundle: Option<String>,
        /// dump this window id instead of the focused one (hidumper lists them; read-only)
        #[arg(long, value_name = "ID", conflicts_with = "bundle")]
        window: Option<String>,
    },
    /// Dump the current layout hierarchy: structured summary + raw export
    Dump {
        /// output file for the raw uitest JSON (default: hvolt-ui-<ts>.json)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// target device (default: configured target)
        #[arg(short, long)]
        device: Option<String>,
        /// dump this bundle's window instead of the focused one (read-only window target)
        #[arg(long, value_name = "BUNDLE", conflicts_with = "window")]
        bundle: Option<String>,
        /// dump this window id instead of the focused one (hidumper lists them; read-only)
        #[arg(long, value_name = "ID", conflicts_with = "bundle")]
        window: Option<String>,
    },
}

/// Device apps: bundle facts (bm dump) plus the install/uninstall/clean/enable/disable
/// write face and the `aa` lifecycle/debug leaves.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum AppAction {
    /// Bundle facts from `bm dump -n <bundle> -u <user>`
    Info {
        /// bundle name (e.g. com.example.demo)
        bundle: String,
        /// user id passed to bm dump (default 100; this ROM requires it)
        #[arg(short = 'u', long)]
        user: Option<u64>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Installed bundles from `bm dump -a`
    List {
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Launch an installed bundle (`aa start -a <ability> -b <bundle>`)
    Start {
        /// bundle name
        bundle: String,
        /// ability name (default EntryAbility)
        #[arg(short = 'a', long)]
        ability: Option<String>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Force-stop an installed bundle (`aa force-stop <bundle>`; the app-level stop)
    ForceStop {
        /// bundle name
        bundle: String,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Install a package through hdc's app transfer (`hdc install` semantics)
    Install {
        /// package file (.hap/.hsp/.app); a directory via --path expands to its packages
        #[arg(value_name = "PACKAGE")]
        package: Option<std::path::PathBuf>,
        /// hdc `-p`: the package path, or a directory holding the packages
        #[arg(short = 'p', long = "path", value_name = "PATH")]
        path: Option<std::path::PathBuf>,
        /// overwrite an existing bundle (`bm install -r`)
        #[arg(short = 'r', long)]
        replace: bool,
        /// the package is an inter-app HSP (`bm install -s`)
        #[arg(short = 's', long)]
        shared: bool,
        /// grant the debug package's user_grant permissions (`bm install -g`)
        #[arg(short = 'g', long)]
        grant: bool,
        /// install for this user id (`bm install -u`)
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Uninstall a bundle or one of its modules (`bm uninstall`)
    Uninstall {
        /// bundle name
        bundle: String,
        /// keep the bundle data (`bm uninstall -k`)
        #[arg(short = 'k', long)]
        keep_data: bool,
        /// the bundle name is a shared bundle (`bm uninstall -s`)
        #[arg(short = 's', long)]
        shared: bool,
        /// uninstall one module instead of the whole bundle (`bm uninstall -m`)
        #[arg(short = 'm', long)]
        module: Option<String>,
        /// uninstall one shared-bundle version (`bm uninstall -v`)
        #[arg(long, value_name = "VERSION")]
        version: Option<u64>,
        /// uninstall for this user id (`bm uninstall -u`)
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// confirm the removal; without it nothing is uninstalled
        #[arg(long)]
        yes: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Clear a bundle's cache, or its data with --data (`bm clean`)
    Clear {
        /// bundle name
        bundle: String,
        /// clear the data directory instead of the cache (`bm clean -d`)
        #[arg(long)]
        data: bool,
        /// confirm clearing the data directory; without it `--data` is refused
        #[arg(long)]
        yes: bool,
        /// clear for this user id (`bm clean -u`)
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Enable a bundle or one ability (`bm enable`; root-version devices only)
    Enable {
        /// bundle name
        bundle: String,
        /// enable one ability of the bundle (`bm enable -a`)
        #[arg(short = 'a', long)]
        ability: Option<String>,
        /// enable for this user id (`bm enable -u`)
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Disable a bundle or one ability (`bm disable`; root-version devices only)
    Disable {
        /// bundle name
        bundle: String,
        /// disable one ability of the bundle (`bm disable -a`)
        #[arg(short = 'a', long)]
        ability: Option<String>,
        /// disable for this user id (`bm disable -u`)
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// The shared libraries a bundle or one module depends on (`bm dump-dependencies`)
    DumpDependencies {
        /// bundle name
        bundle: String,
        /// one module of the bundle (`bm dump-dependencies -m`)
        #[arg(short = 'm', long)]
        module: Option<String>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Put an application into debugging mode (`aa attach -b <bundle>`)
    Attach {
        /// bundle name
        bundle: String,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Take an application out of debugging mode (`aa detach -b <bundle>`)
    Detach {
        /// bundle name
        bundle: String,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Set, cancel or read the waiting-for-debugging state (`aa appdebug`)
    #[command(name = "appdebug")]
    AppDebug {
        /// bundle name to set the waiting state for (`-b`)
        #[arg(short = 'b', long = "bundle")]
        bundle: Option<String>,
        /// keep the state across restarts (`-p`; needs --bundle)
        #[arg(short = 'p', long)]
        persist: bool,
        /// cancel the waiting state (`-c`)
        #[arg(short = 'c', long)]
        cancel: bool,
        /// read the bundle currently waiting (`-g`)
        #[arg(short = 'g', long)]
        get: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Trigger `onMemoryLevel` for one process (`aa send-memory-level -p <pid> -l <level>`)
    SendMemoryLevel {
        /// process id (`-p`)
        #[arg(short = 'p', long, value_name = "PID")]
        pid: u32,
        /// memory level: 0 moderate, 1 low, 2 critical (`-l`)
        #[arg(short = 'l', long, value_name = "0|1|2")]
        level: u8,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Install/query/remove an HQF quick-fix patch (`bm quickfix`)
    Quickfix {
        /// `-q`: query the patch applied to the bundle
        #[arg(short = 'q', long)]
        query: bool,
        /// `-r`: remove the patch applied to the bundle
        #[arg(short = 'r', long)]
        remove: bool,
        /// `-b <bundle>`: the bundle the query/remove names (not used by --file)
        #[arg(short = 'b', long = "bundle", value_name = "BUNDLE")]
        bundle: Option<String>,
        /// `-a -f <file>`: apply these HQF files (a path, a directory, or several files)
        #[arg(short = 'f', long = "file", value_name = "FILE")]
        files: Vec<String>,
        /// `-d`: apply in debug mode (long form here: `-d` is the shared --device shorthand)
        #[arg(long)]
        debug: bool,
        /// `-t <path>`: the target path the patch is applied to
        #[arg(short = 't', long = "target", value_name = "PATH")]
        target: Option<String>,
        /// overwrite an existing patch (no short flag: `-o` is `--out` everywhere else)
        #[arg(long)]
        overwrite: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// AOT-compile or reset one bundle's artefacts (`bm compile`)
    Compile {
        /// `-m <mode>`: partial or full AOT mode (with <BUNDLE>)
        #[arg(short = 'm', long = "mode", value_name = "MODE")]
        mode: Option<String>,
        /// `-r`: reset the bundle's AOT configuration instead of compiling
        #[arg(short = 'r', long)]
        reset: bool,
        /// `-a`: every bundle (only with --reset; the tool spells it `bm compile -r -a`)
        #[arg(short = 'a', long)]
        all: bool,
        /// the bundle to compile or reset (omit with --all)
        #[arg(value_name = "BUNDLE")]
        bundle: Option<String>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Copy a bundle's `ap` files to /data/local/pgo (`bm copy-ap`)
    CopyAp {
        /// the bundle to copy (omit with --all)
        #[arg(value_name = "BUNDLE")]
        bundle: Option<String>,
        /// `-a`: every bundle
        #[arg(short = 'a', long)]
        all: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Inter-application shared library information (`bm dump-shared`)
    DumpShared {
        /// the bundle to dump (omit with --all)
        #[arg(value_name = "BUNDLE")]
        bundle: Option<String>,
        /// `-a`: list every shared library in the system
        #[arg(short = 'a', long)]
        all: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Overlay information of one overlay bundle (`bm dump-overlay -b`)
    DumpOverlay {
        /// the overlay bundle name (`-b`)
        bundle: String,
        /// `-m <module>`: one module of the overlay bundle
        #[arg(short = 'm', long = "module", value_name = "MODULE")]
        module: Option<String>,
        /// `-t <target-module>`: the target module the overlay applies to
        #[arg(short = 't', long = "target-module", value_name = "MODULE")]
        target_module: Option<String>,
        /// `-u <user>`: user id
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Overlay information of one target bundle (`bm dump-target-overlay -b`)
    DumpTargetOverlay {
        /// the target bundle name (`-b`)
        bundle: String,
        /// `-m <module>`: one module of the target bundle
        #[arg(short = 'm', long = "module", value_name = "MODULE")]
        module: Option<String>,
        /// `-u <user>`: user id
        #[arg(short = 'u', long, value_name = "USER")]
        user: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
}

/// Device media: media library ls/query plus the import/export/delete write faces
#[derive(Debug, Clone, clap::Subcommand)]
pub enum MediaAction {
    /// List one media directory (Photo subtree only; no recv/delete/query)
    Ls {
        /// media path (default /storage/media/local/files/Photo)
        #[arg(long)]
        path: Option<String>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Query one media asset by display name (read-only; mediatool query)
    Query {
        /// display name exactly as the gallery shows it (with suffix)
        #[arg(value_name = "DISPLAY-NAME")]
        display_name: String,
        /// return the source file path (mediatool query -p)
        #[arg(long, conflicts_with = "uri")]
        path: bool,
        /// return the media uri (mediatool query -u)
        #[arg(long)]
        uri: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Delete one media asset by its library uri (mediatool delete; irreversible)
    Delete {
        /// full asset uri from `device media query <NAME> -u` (file://media/Photo/<bucket>/<id>/<name>)
        #[arg(value_name = "URI")]
        uri: String,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Export one media asset to /data/local/tmp (mediatool recv)
    Export {
        /// media asset uri, or one file path under /storage/media[/<uid>]/local/files/Photo
        #[arg(value_name = "MEDIA-TARGET")]
        target: String,
        /// destination file under /data/local/tmp
        #[arg(value_name = "DEST")]
        dest: String,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// Import one local image/video into the library (documented hdc file send channel)
    Import {
        /// local image or video file; its own name becomes the gallery display name
        #[arg(value_name = "LOCAL")]
        local: String,
        /// existing album directory under the Photo root (default: the Photo root itself)
        #[arg(long)]
        album: Option<String>,
        /// current user id for /mnt/data/<uid>/media_fuse/Photo (default: detected)
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=999_999))]
        uid: Option<u32>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
}

/// Performance: one bounded, read-only time series (sample) or the hiperf surface (hlist)
#[derive(Debug, Clone, clap::Subcommand)]
pub enum PerfAction {
    /// The device's hiperf entry: list event types, or record/stat/dump/report a `perf.data`
    ///
    /// With no mode flag it only lists the event types (read-only, writes nothing). With
    /// `--record`/`--stat`/`--dump`/`--report` it runs that documented hiperf command, and the
    /// collecting modes write a `perf.data` on the device (`-o` pulls it here).
    Hlist {
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
        /// record a bounded sample into one device perf.data (hiperf record)
        #[arg(long, conflicts_with_all = ["stat", "dump", "report"])]
        record: bool,
        /// collect performance counters (hiperf stat)
        #[arg(long, conflicts_with_all = ["record", "dump", "report"])]
        stat: bool,
        /// dump an existing device perf.data (hiperf dump)
        #[arg(long, value_name = "FILE", conflicts_with_all = ["record", "stat", "report"])]
        dump: Option<String>,
        /// report an existing device perf.data (hiperf report --json)
        #[arg(long, value_name = "FILE", conflicts_with_all = ["record", "stat", "dump"])]
        report: Option<String>,
        /// target application bundle for --record/--stat (hiperf --app)
        #[arg(long)]
        app: Option<String>,
        /// target process id for --record/--stat (hiperf -p)
        #[arg(long)]
        pid: Option<u32>,
        /// collection duration in seconds for --record/--stat (hiperf -d; 1..=60)
        #[arg(long, value_name = "SECONDS")]
        duration: Option<u64>,
        /// comma-separated event names from `hiperf list` (-e)
        #[arg(long)]
        events: Option<String>,
        /// device perf.data path (record output / dump, report input)
        #[arg(long)]
        file: Option<String>,
        /// write the recorded file as .gz (hiperf record -z)
        #[arg(short = 'z', long = "compress")]
        compress: bool,
        /// pull the recorded perf.data to this local path (--record only)
        #[arg(short = 'o', long)]
        out: Option<std::path::PathBuf>,
        /// collect system-wide (hiperf -a; needs CAP_PERFMON, refused by the device otherwise)
        #[arg(short = 'a', long = "system-wide", conflicts_with_all = ["app", "pid"])]
        system_wide: bool,
        /// hiperf control command (--control prepare|start|pause|resume|output|stop; record/stat)
        #[arg(long, value_name = "COMMAND")]
        control: Option<String>,
    },
    /// One bounded SmartPerf collection (SP_daemon -N <n> [metrics…])
    Sp {
        /// collection times, 1..=600 (no default: pass it explicitly)
        #[arg(short = 'N', long)]
        samples: u64,
        /// comma separated metrics: cpu|mem|temp|gpu|ddr|net (default cpu)
        #[arg(long, default_value = "cpu")]
        metrics: String,
        /// bundle name for the per-process readings (SP_daemon -PKG)
        #[arg(long)]
        bundle: Option<String>,
        /// output JSON path (default: hvolt-perf-sp-<ts>.json)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// One bounded read-only time series over the sampling window (CPU/load/memory)
    Sample {
        /// sampling window in seconds (default 5, max 120)
        #[arg(short = 't', long)]
        duration: Option<u64>,
        /// interval in milliseconds (default 500, 100..=10000)
        #[arg(short = 'i', long)]
        interval: Option<u64>,
        /// output JSON path (default: hvolt-perf-<ts>.json)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// also write CSV next to the JSON
        #[arg(long)]
        csv: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
}

/// Device traces: one bounded hitrace capture, or the category list
#[derive(Debug, Clone, clap::Subcommand)]
pub enum TraceAction {
    /// Capture hitrace categories for a bounded time into a local file
    Record {
        /// comma separated categories (default: sched)
        #[arg(short, long)]
        categories: Option<String>,
        /// capture duration in seconds (default 5, max 60)
        #[arg(short = 't', long)]
        seconds: Option<u64>,
        /// trace buffer in KB (default 4096, max 65536)
        #[arg(short = 'b', long)]
        buffer_kb: Option<u64>,
        /// output file (default: hvolt-trace-<ts>.ftrace)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// text output format (hitrace --text; conflicts with --raw)
        #[arg(long, conflicts_with = "raw")]
        text: bool,
        /// raw trace output format (hitrace --raw)
        #[arg(long)]
        raw: bool,
        /// trace clock: boot / global / mono / uptime / perf
        #[arg(long)]
        trace_clock: Option<String>,
        /// raw trace file size in KB (hitrace --file_size; raw mode only)
        #[arg(long)]
        file_size: Option<u64>,
        /// total trace size in KB (hitrace --total_size; raw mode only)
        #[arg(long)]
        total_size: Option<u64>,
        /// discard the newest traces when the buffer is full (hitrace --overwrite)
        #[arg(long)]
        overwrite: bool,
        /// long-term collection flag (hitrace --record)
        #[arg(long = "record")]
        record: bool,
        /// enable the snapshot-mode trace service (hitrace --start_bgsrv; changes device state)
        #[arg(long)]
        start_bgsrv: bool,
        /// compress the captured trace (hitrace -z)
        #[arg(short = 'z', long = "compress")]
        compress: bool,
        /// trigger the snapshot service dump (hitrace --dump_bgsrv; changes device state)
        #[arg(long)]
        dump_bgsrv: bool,
        /// stop the snapshot-mode trace service (hitrace --stop_bgsrv; changes device state)
        #[arg(long)]
        stop_bgsrv: bool,
        /// refused: hitrace --trace_level writes persist.hitrace.level.threshold (system parameter)
        #[arg(long)]
        trace_level: Option<String>,
        /// target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// List hitrace categories and the current level threshold (read-only)
    List {
        /// target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
}

/// Human sizes: "50000" | "50K" | "2M" | "1G" (case-insensitive, K=1024).
fn parse_size(v: &str) -> Result<u64, String> {
    let t = v.trim().to_uppercase();
    let (num, mult) = match t.strip_suffix('K') {
        Some(n) => (n, 1024u64),
        None => match t.strip_suffix('M') {
            Some(n) => (n, 1024 * 1024),
            None => match t.strip_suffix('G') {
                Some(n) => (n, 1024 * 1024 * 1024),
                None => (t.as_str(), 1),
            },
        },
    };
    num.trim()
        .parse::<u64>()
        .map(|x| x * mult)
        .map_err(|e| format!("bad size {v}: {e}"))
}

#[cfg(test)]
mod cli_tests {
    #[test]
    fn size_suffixes() {
        assert_eq!(super::parse_size("50000"), Ok(50000));
        assert_eq!(super::parse_size("50K"), Ok(51200));
        assert_eq!(super::parse_size("2m"), Ok(2 * 1024 * 1024));
        assert_eq!(super::parse_size(" 1 G "), Ok(1024 * 1024 * 1024));
        assert!(super::parse_size("xK").is_err());
    }
}

#[cfg(test)]
mod version_stamp_tests {
    /// The long `--version` line names this binary's version and the SDK platform the installed
    /// SDK declares: the SDK is the single source (`config::default_sdk_version` and the
    /// `compileSdkVersion` default read the same metadata), so no platform literal lives in this
    /// file and a machine without an SDK answers the bare version instead of a stale platform.
    #[test]
    fn the_long_version_line_names_the_installed_sdk() {
        let line = super::long_version_line();
        assert!(line.starts_with(env!("CARGO_PKG_VERSION")), "{line}");
        match crate::sdk::manage::installed_platform_version() {
            Some(sdk) => assert_eq!(line, format!("{} (SDK {sdk})", env!("CARGO_PKG_VERSION"))),
            None => assert_eq!(line, env!("CARGO_PKG_VERSION")),
        }
    }
}
