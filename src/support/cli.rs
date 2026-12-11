// cli: the command-line surface (clap derive) — every subcommand and its flags.
use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// What to do with the package cache.
#[derive(Subcommand)]
pub enum DepsCommand {
    /// List installed packages with their sizes
    List,
    /// Re-check that every installed package still has its manifest
    Verify,
    /// Remove installed packages (and stale locks/unpack directories)
    Prune {
        /// actually delete; without it the command only reports
        #[arg(long)]
        yes: bool,
    },
}

// `concat!` accepts literals only, so the SDK stamp below cannot reference
// `config::SDK_PLATFORM_VERSION`; `version_stamp_matches_the_config_constant` reads this file
// and fails the suite when the two drift.

#[derive(Parser)]
#[command(
    name = "hvolt",
    about = "HarmonyOS community build tool",
    version = env!("CARGO_PKG_VERSION"),
    long_version = concat!(env!("CARGO_PKG_VERSION"), " (SDK ", "26.0.0", ")"),
    after_help = "Examples:\n  \
        hvolt init myapp && cd myapp && hvolt build       # new project → HAP, no signing needed\n  \
        hvolt migrate --from ./DevEcoProj --dry-run       # see what a migration would change\n  \
        hvolt sign --local && hvolt push                  # development board: sign locally, install\n  \
        hvolt sdk list-remote && hvolt sdk download 26.0.0.38\n  \
        hvolt check --size-limit 2M                       # package quality gate\n  \
        hvolt screenshot <serial>                         # capture from a specific device\n\n\
A build without [app.signing] produces an unsigned HAP; \n\
`hvolt sign --local` signs it for development boards and emulators.\n\
DevEco Studio is NOT required, except for `emulator` (needs its binary and images).\n\
See README § DevEco Studio."
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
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
    /// Dependencies: bring packages already on disk into `deps/`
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
        certificate and a p7b with type \"release\") and writes it to signing/release/."
    )]
    Sign {
        /// Sign this package file instead of the package the project build produced.
        /// The result stays in the package's own directory as `<name>-signed.<ext>`
        /// (an input ending in `-unsigned` becomes `-signed`; the extension is kept).
        #[arg(value_name = "HAP")]
        hap: Option<PathBuf>,
        /// Signing key store (p12). Giving materials switches from the localSign test
        /// chain to these files; omit them all to sign with the test chain.
        #[arg(long, value_name = "FILE")]
        p12: Option<PathBuf>,
        /// Provisioning profile (p7b).
        #[arg(long, value_name = "FILE")]
        profile: Option<PathBuf>,
        /// Signing certificate chain (pem).
        #[arg(long, value_name = "FILE")]
        cert: Option<PathBuf>,
        /// Key alias inside the p12.
        #[arg(long, value_name = "ALIAS", default_value = "hvolt")]
        key_alias: String,
        /// Password of the p12.
        #[arg(long, value_name = "PASSWORD", default_value = "")]
        p12_password: String,
        /// Password of the key entry.
        #[arg(long, value_name = "PASSWORD", default_value = "")]
        key_password: String,
        /// bundleName to bind the profile to when the package does not declare one.
        #[arg(long, value_name = "BUNDLE")]
        bundle: Option<String>,
        /// OpenHarmony localSign with the official public test chain
        /// (dev boards / emulators / source-built ROMs; NOT retail devices)
        #[arg(long)]
        local: bool,
        /// Remote signing: provision the debug profile (debug certificate, the bound
        /// device UDID, `signing/debug/`). This is what the AGC backend does when no
        /// channel flag is given, but state it explicitly instead of relying on the
        /// fallback. Mutually exclusive with `--local` and `--release`.
        #[arg(long, conflicts_with_all = ["local", "release"])]
        debug: bool,
        /// Remote signing: provision a release profile instead of the debug one.
        /// Writes `signing/release/release.{p12,csr,p7b,cer}` and points
        /// `[app.signing.default]` at them. Requires the AGC backend.
        #[arg(long)]
        release: bool,
        /// localSign apl level (normal|system_basic|system_core)
        #[arg(long, default_value = "normal", value_parser = ["normal", "system_basic", "system_core"])]
        apl: String,
        /// localSign certificate flavor (debug|release)
        #[arg(long, default_value = "release", value_parser = ["debug", "release"])]
        flavor: String,
    },
    /// Push the project's signed packages to a device, in bundle order: the entry HAP first,
    /// then each shared package (`.hsp`). Default: the newest signed packages in output/ or
    /// build/.
    Push {
        /// Device address (e.g. 192.168.1.100:38565 or serial number)
        device: Option<String>,
        /// Target device (same as positional; for flag-style muscle memory)
        #[arg(short = 'd', long = "device", value_name = "DEVICE")]
        device_flag: Option<String>,
        /// Install this one package file instead of the project's signed packages
        #[arg(long, value_name = "FILE")]
        hap: Option<PathBuf>,
        /// Answer with the result envelope instead of the progress lines
        #[arg(long)]
        json: bool,
    },
    /// Reassemble the declared package from the last build's intermediates (no recompile)
    Pack {
        /// Reassemble this product instead of the declared default
        #[arg(long)]
        product: Option<String>,
    },
    /// Pack a HAP from an `assemble-hap` output directory (experimental)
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
    /// Merge expanded .ts files into modules.abc with the SDK es2abc (experimental)
    ///
    /// Writes filesInfo.txt/npmEntries.txt and runs
    /// `es2abc --merge-abc "@filesInfo" --npm-module-entry-list npmEntries
    /// --output modules.abc --file-threads N`.
    #[command(hide = true)]
    /// Compile an .ets source tree to a merged modules.abc: every page goes
    /// through the transpile pass, every other file (EntryAbility etc.) gets
    /// its kit imports rewritten, then es2abc merges the tree.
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
    /// Prints one `name<TAB>source file` line per record (the `.record` set ark_disasm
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
    /// ohos.toolchain.cmake (arm64-v8a), run ninja, llvm-strip the .so files,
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
    /// builds the resConfig.json restool consumes, and produces resources.index,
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
    /// pack.info, pkgContextInfo.json). modules.abc and libs/ come from the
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
    /// Render module.json from hvolt.toml + a restool ResourceTable (experimental)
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
    /// SDK), normalizes `.so` imports, and re-indents to a stable layout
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
    /// Reads a component source, rewrites the ArkTS-only constructs (`struct`, builder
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
    /// Push and launch the current package; with [app.signing] it builds and signs first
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
        #[arg(value_name = "PATH")]
        package: Option<std::path::PathBuf>,
        /// also flag files over this size (bytes, or 50K / 2M / 1G, case-insensitive)
        #[arg(long, value_parser = parse_size)]
        size_limit: Option<u64>,
        /// check C/C++ formatting with the SDK's clang-format (read-only dry run)
        #[arg(long)]
        fmt: bool,
        /// file or directory to format-check (default: [native].sources)
        #[arg(long, value_name = "FILE|DIR", requires = "fmt")]
        path: Option<std::path::PathBuf>,
        /// answer with the result envelope (with --fmt)
        #[arg(long, requires = "fmt")]
        json: bool,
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
        /// Answer with the result envelope instead of the step lines
        #[arg(long)]
        json: bool,
        /// Output directory for the run and its artifacts (default: [test].out_dir)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },

    /// Read one artifact (trace, perf series or diagnostics tar) and print what it contains
    Analyze {
        /// Artifact to inspect
        #[arg(value_name = "PATH")]
        path: String,
        /// Answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
    },
    /// Parse every .ets under a directory and report which ones the component parser rejects
    ParseReport {
        /// directory to scan (default: current)
        #[arg(value_name = "DIR")]
        dir: Option<String>,
    },
    /// Dump a `resources.index` as JSON (the oracle compares two builds through this)
    #[command(hide = true)]
    IndexDump {
        /// the `resources.index` to read
        file: PathBuf,
    },
    /// Report import names a staged module does not export (export/link mismatches)
    #[command(hide = true)]
    ExportReport {
        /// staged tree to scan (the `HVOLT_KEEP_TS` output of a build)
        ts_root: std::path::PathBuf,
    },
    /// Language server for editors (LSP over stdio)
    #[command(
        after_help = "ArkTS semantics come from the TypeScript build inside the installed SDK\n\
        (see lsp/DESIGN.md). Consumed by an editor extension, not by hand:\n\
        \n\
        \x20 VS Code (or any LSP client) spawns `hvolt lsp --stdio`.\n\
        \x20 Requires an installed SDK (hvolt sdk download) and a Node.js runtime on PATH."
    )]
    Lsp {
        /// Speak LSP on stdin/stdout (the only supported transport)
        #[arg(long)]
        stdio: bool,
        /// Override the SDK the language service loads its TypeScript from
        #[arg(long)]
        sdk: Option<String>,
    },
    /// Clean build artifacts
    Clean,
    /// Device screenshot (jpeg — the device capture format)
    Screenshot {
        /// output file (default: screenshot-<ts>.jpeg)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// target device (serial or ip:port)
        #[arg(value_name = "ADDR")]
        device_pos: Option<String>,
        /// target device (same as positional)
        #[arg(short, long)]
        device: Option<String>,
    },
    /// Launch an installed bundle: `<bundle>` or `<bundle>/<ability>`
    Start {
        /// `<bundle>` or `<bundle>/<ability>` (default ability: EntryAbility)
        target: String,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },

    /// ArkUI layout tree dump (uitest dumpLayout)
    Ui {
        #[command(subcommand)]
        action: UiAction,
    },
    /// Inspect the package cache registry dependencies are installed into
    Deps {
        #[command(subcommand)]
        action: DepsCommand,
    },

    /// Uninstall an app from the device
    Uninstall {
        /// Bundle name (default: from hvolt.toml)
        bundle: Option<String>,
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
    /// Manage emulators
    #[command(
        after_help = "The emulator binary and system images ship only with DevEco Studio\n\
        (Windows/macOS). Linux has no official emulator binary — use a physical\n\
        device there."
    )]
    Emulator {
        #[command(subcommand)]
        action: EmuAction,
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

/// `hvolt skill` subcommands.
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
        /// JSON array of {id, description}
        #[arg(long)]
        json: bool,
    },
    /// Print one embedded document
    Show {
        /// Document id (see `hvolt skill list`)
        name: String,
        /// The machine payload ({id, description, content}) instead of the document text
        #[arg(long)]
        json: bool,
    },
    /// Return the command contract as JSON: result-data schema and event schemas
    Schema {
        /// Restrict to one command path (dotted, e.g. skill.list); omit for every command
        command: Option<String>,
    },
    /// Return the support verdict for every capability row and command as JSON
    Capabilities,
    /// Check the command registry's internal consistency; JSON verdict, exit 1 on failure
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

/// `hvolt dep <action>`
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

#[derive(Subcommand)]
pub enum EmuAction {
    /// List available emulator instances
    List {
        /// include image/abi/state details
        #[arg(long)]
        details: bool,
    },
    /// Start an emulator instance
    Start {
        /// emulator instance name (see `hvolt emulator list`)
        name: String,
        /// headless start (CI / no display)
        #[arg(long)]
        no_window: bool,
    },
    /// Stop an emulator instance
    Stop {
        /// emulator instance name (see `hvolt emulator list`)
        name: String,
    },
    /// Create an emulator instance (needs a downloaded image)
    Create {
        name: String,
        /// official device type catalogue (measured -imageList)
        #[arg(long, default_value = "phone", value_parser = ["phone","tablet","2in1","2in1 Foldable","foldable","widefold","triplefold","tv","wearable","wearablekid"])]
        r#type: String,
        /// os version as listed by `emulator images` (the official CLI
        /// REQUIRES it: "The virtual device version cannot be empty")
        #[arg(long, required = true)]
        os_version: Option<String>,
        /// memory in MB
        #[arg(long)]
        memory: Option<u32>,
    },
    /// Delete an emulator instance
    Delete {
        /// emulator instance name (see `hvolt emulator list`)
        name: String,
        /// skip the "is it running?" guard
        #[arg(long)]
        force: bool,
    },
    /// System images: plain lists; `images download <ver>` fetches one
    Images {
        #[command(subcommand)]
        action: Option<ImagesAction>,
        /// only already-downloaded (list mode)
        #[arg(long)]
        downloaded: bool,
    },
    /// Accept the HarmonyOS emulator software agreement
    License,
}

#[derive(Subcommand)]
pub enum DevAction {
    /// List connected devices
    List {
        /// Answer with the result envelope instead of the text listing
        #[arg(long)]
        json: bool,
        /// Add transport/state/connection/source and the persisted target to the text listing
        #[arg(short, long)]
        verbose: bool,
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
        /// Answer with the result envelope instead of the human summary
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// List the device process table (read-only; nothing is signalled)
    Process {
        /// Keep only rows whose pid or command line contains this (case-insensitive)
        #[arg(long)]
        filter: Option<String>,
        /// Answer with the result envelope instead of the table
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// One read-only PNG screenshot plus its manifest
    Capture {
        /// output PNG path (default: hvolt-capture-<ts>.png)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// One read-only performance time series (CPU/load/memory)
    Perf {
        #[command(subcommand)]
        action: PerfAction,
    },
    /// Read-only listing of the system media directory (mediatool ls -l)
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
        /// Answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Read-only bundle facts (bm dump)
    App {
        #[command(subcommand)]
        action: AppAction,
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
        /// Answer with the result envelope instead of the raw output
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Copy files to or from the device
    File {
        #[command(subcommand)]
        action: DeviceFileAction,
    },
    /// Device logs: one hilog dump (or a followed stream) with the event each line encodes
    Log {
        /// Log level filter: D|I|W|E|F (comma list)
        #[arg(long)]
        level: Option<String>,
        /// Filter by bundle name (matches the process column)
        #[arg(long)]
        bundle: Option<String>,
        /// hilog tag filter, comma-separated (max 10)
        #[arg(short = 'T', long = "tag")]
        tag: Option<String>,
        /// hilog domain filter, comma-separated (max 5)
        #[arg(short = 'D', long = "domain")]
        domain: Option<String>,
        /// Filter by pid (used when no bundle is given)
        #[arg(long)]
        pid: Option<u32>,
        /// Keyword filter (repeatable; all must match)
        #[arg(short = 'k', long)]
        keyword: Vec<String>,
        /// Crash records only (error level, FAULT domain)
        #[arg(long)]
        crash: bool,
        /// Follow the stream instead of one dump (--json is not supported while following)
        #[arg(short = 'f', long)]
        follow: bool,
        /// Keep only the last N matching lines
        #[arg(long)]
        tail: Option<usize>,
        /// Write the raw device stream to this file as well
        #[arg(short = 'o', long)]
        out: Option<String>,
        /// Answer with the result envelope instead of the raw lines
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Device fault records: list, read, or export the crash logs HiviewDFX keeps
    Fault {
        #[command(subcommand)]
        action: DeviceFaultAction,
    },
}

pub fn parse() -> Args {
    Args::parse()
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
        /// Answer with the result envelope instead of the summary line
        #[arg(long)]
        json: bool,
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
        /// Answer with the result envelope instead of the summary line
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
}

/// `device fault …` leaves: enumerate, read one record, or copy one record's bytes.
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
        /// Answer with the result envelope instead of one line per record
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// Print one record's body: `latest`, a record id, or a record file name
    Show {
        /// `latest`, a record id, or a record file name
        target: String,
        /// Answer with the result envelope instead of the body text
        #[arg(long)]
        json: bool,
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
        /// Answer with the result envelope instead of the summary line
        #[arg(long)]
        json: bool,
        /// Target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum UiAction {
    /// dump the current layout hierarchy: structured summary + raw export
    Dump {
        /// output file for the raw uitest JSON (default: hvolt-ui-<ts>.json)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short, long)]
        device: Option<String>,
    },
}

/// `device app`: read-only bundle queries. No install/uninstall/clear/enable/disable here.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum AppAction {
    /// bundle facts from `bm dump -n <bundle> -u <user>`
    Info {
        /// bundle name (e.g. com.example.demo)
        bundle: String,
        /// user id passed to bm dump (default 100; this ROM requires it)
        #[arg(short = 'u', long)]
        user: Option<u64>,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// installed bundles from `bm dump -a`
    List {
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// launch an installed bundle (`aa start -a <ability> -b <bundle>`)
    Start {
        /// bundle name
        bundle: String,
        /// ability name (default EntryAbility)
        #[arg(short = 'a', long)]
        ability: Option<String>,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// force-stop an installed bundle (`aa force-stop <bundle>`; the app-level stop)
    ForceStop {
        /// bundle name
        bundle: String,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
}

/// `device perf`: bounded read-only performance sampling.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum MediaAction {
    /// List one media directory (Photo subtree only; no recv/delete/query)
    Ls {
        /// media path (default /storage/media/local/files/Photo)
        #[arg(long)]
        path: Option<String>,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
}

/// : bounded read-only performance sampling.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum PerfAction {
    /// list the device's hiperf event types (read-only, no files)
    Hlist {
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
    /// one minimal SmartPerf collection (SP_daemon -N <n> -c; CPU only)
    Sp {
        /// collection times, 1..=600 (no default: pass it explicitly)
        #[arg(short = 'N', long)]
        samples: u64,
        /// comma separated metrics; this slice supports cpu only
        #[arg(long, default_value = "cpu")]
        metrics: String,
        /// output JSON path (default: hvolt-perf-sp-<ts>.json)
        #[arg(short, long)]
        out: Option<std::path::PathBuf>,
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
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
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long = "device")]
        device: Option<String>,
    },
}

/// `device trace`: one bounded hitrace capture.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum TraceAction {
    /// capture hitrace categories for a bounded time into a local file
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
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
        /// target device (default: configured target)
        #[arg(short = 'd', long)]
        device: Option<String>,
    },
    /// list hitrace categories and the current level threshold (read-only)
    List {
        /// answer with the result envelope instead of the summary lines
        #[arg(long)]
        json: bool,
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

#[derive(Subcommand)]
pub enum ImagesAction {
    /// Download a system image (as listed by `hvolt emulator images`)
    Download {
        /// osVersion string — QUOTE IT, it contains spaces/parens:
        ///   hvolt emulator images download "HarmonyOS 6.1.1(24)"
        os_version: String,
        /// official device type (see `hvolt emulator images`)
        #[arg(long, default_value = "phone", value_parser = ["phone","tablet","2in1","2in1 Foldable","foldable","widefold","triplefold","tv","wearable","wearablekid"])]
        r#type: String,
    },
}

#[cfg(test)]
mod version_stamp_tests {
    /// `concat!` forces a literal in this file, so the guard reads the source and fails when
    /// the stamp drifts from the single source in `config.rs`.
    #[test]
    fn version_stamp_matches_the_config_constant() {
        let src = include_str!("cli.rs");
        let expected = format!(
            "\" (SDK \", \"{}\", \")\"",
            crate::support::config::SDK_PLATFORM_VERSION
        );
        assert!(
            src.contains(&expected),
            "cli.rs --version stamp drifted from config::SDK_PLATFORM_VERSION"
        );
    }
}
