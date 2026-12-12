// Config types

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Root hvolt.toml: [app] + optional [dependencies] + optional [app.signing] +
/// optional product variants (`[products.<name>]`).
///
/// `[[app.hnp]]`, `[[app.patch]]` and `[[app.appqf]]` are pack-level packaging inputs read
/// straight from the document by `pack`; they are not part of this typed model because no
/// other command consumes them.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct AppConfig {
    pub app: AppFields,
    /// Product variants: `[products.<name>]` overrides the identity fields, the signing
    /// config, and the resource directories. Unwritten fields inherit from the root.
    #[serde(default)]
    pub products: BTreeMap<String, ProductConfig>,
    /// Product a build selects when `--product` is absent. None = `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_product: Option<String>,
    /// App-wide dependencies: every member sees them.
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
    /// Named dependency sources; a dependency picks one by name, `default` otherwise.
    #[serde(default)]
    pub registries: BTreeMap<String, Registry>,
    /// Set by `with_product`; never read from or written to the file.
    #[serde(skip)]
    pub resolved: Option<ResolvedProduct>,
}

/// `[app.build]` — the table build hooks live under.
///
/// AOT is not modelled here, on purpose. The reference enables it with the build-mode env trio
/// `AOT_TYPE` / `AOT_FULL` / `AOT_PARTIAL` (read back as `anBuildMode`), then runs
/// `ark_aot_compiler --aot-file=<out>/<module> --compiler-target-triple=aarch64-unknown-linux-gnu`
/// — FULL hands it the `.abc`, PARTIAL additionally needs `--enable-pgo-profiler=true
/// --compiler-pgo-profiler-path=<apPath>` — after pre-creating an empty `.an`/`.ai` pair, and it
/// only warns when the compiler fails (that is `gen_aot` in `ets-loader`). Porting it is a
/// capability, not a pass, and it needs three things that do not exist: (1) a switch for the
/// three modes (CLI flag or a field here), (2) an `.an`/`.ai` artifact contract — where they are
/// written and that `hap_pack` archives them, (3) a delivery form for `ark_aot_compiler` in the
/// SDK that `sdk::manage::detect` resolves. Until all three land, `hvolt build` emits the
/// interpreter-only package the device runs anyway.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct BuildFields {
    /// Steps run after assembly and before packing, in table order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<BuildStep>,
}

/// One `[[app.build.steps]]` entry.
///
/// `kind` is a registry with one entry today: `run` executes the `.rhai` script at `path`
/// (project-root relative). The field exists so later kinds do not need a config break.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct BuildStep {
    pub kind: String,
    pub path: String,
    /// When the step runs: `pre` before the ArkTS compile, `post` after assembly and before
    /// packing (the default). A step that generates source has to be `pre` — a file written
    /// after the compile pass never reaches the package.
    #[serde(default = "default_step_phase")]
    pub phase: String,
}

fn default_step_phase() -> String {
    "post".to_string()
}

/// One `[products.<name>]` table.
///
/// The override set is deliberately narrow: `bundle` / `name` / `version` / `version_code` /
/// `vendor` / `icon`. `sdk_version`, `runtime_os`, `members` and `dependencies` describe the
/// project (toolchain and module set), not the artifact, so they cannot vary per product.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct ProductConfig {
    #[serde(default)]
    pub app: ProductApp,
    /// Signing materials. Unwritten fields inherit from `[app.signing.<product>]` or
    /// `[app.signing.default]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing: Option<ProductSigning>,
    #[serde(default)]
    pub resources: ProductResources,
}

/// What `icon` accepts: a resource reference or a file path, or a foreground/background pair
/// for the layered icon HarmonyOS uses.
///
/// `app.json` can only hold `$media:` references, so a path or a pair is a build input, not a
/// manifest value: the build copies the files into `resources/base/media` and points the
/// manifest at the result.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
#[serde(untagged)]
pub enum IconInput {
    /// `$media:name` or a project-relative image path.
    Ref(String),
    /// `{ foreground = "...", background = "..." }`.
    Layered {
        foreground: String,
        background: String,
    },
}

impl Default for IconInput {
    fn default() -> Self {
        IconInput::Ref(default_icon())
    }
}

impl IconInput {
    /// The manifest value: the reference itself, or the layered icon the pair becomes.
    pub fn reference(&self) -> &str {
        match self {
            IconInput::Ref(value) => value,
            IconInput::Layered { .. } => "$media:layered_image",
        }
    }

    /// The pair when one was given, plus the value as written for a `Ref`.
    pub fn as_layers(&self) -> Option<(&str, &str)> {
        match self {
            IconInput::Layered {
                foreground,
                background,
            } => Some((foreground, background)),
            IconInput::Ref(_) => None,
        }
    }
}

/// The artifact-level identity fields a product may override.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct ProductApp {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_code: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconInput>,
}

/// `[products.<name>.resources]`: resource directories this product overlays.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct ProductResources {
    /// Project-root-relative directories, in overlay order. A later directory replaces an
    /// entry of the same name from an earlier one.
    #[serde(default)]
    pub directories: Vec<String>,
}

/// `[products.<name>.signing]`: a partial signing config; omitted fields inherit.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct ProductSigning {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_alg: Option<String>,
}

impl ProductSigning {
    /// Merge these overrides over `base`: an unwritten field keeps the inherited value.
    fn over(&self, base: SigningConfig) -> SigningConfig {
        fn pick(override_value: &Option<String>, inherited: String) -> String {
            override_value.clone().unwrap_or(inherited)
        }
        SigningConfig {
            store_file: pick(&self.store_file, base.store_file),
            store_password: pick(&self.store_password, base.store_password),
            key_alias: pick(&self.key_alias, base.key_alias),
            key_password: pick(&self.key_password, base.key_password),
            certpath: pick(&self.certpath, base.certpath),
            profile: pick(&self.profile, base.profile),
            sign_alg: pick(&self.sign_alg, base.sign_alg),
        }
    }
}

/// What `with_product` resolved: the selected product and its resource overlay order.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProduct {
    pub name: String,
    pub resource_directories: Vec<String>,
}

/// One dependency source: a public registry or a local directory served as one.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct Registry {
    /// `https://…` or `file:///…`.
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct AppFields {
    pub bundle: String,
    pub name: String,
    pub version: String,
    /// versionCode. 0 = derive from `version` (semver → NNNN); DevEco tracks it separately.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version_code: u32,
    /// app.json5 buildVersion. Empty = "1" (DevEco's default for new projects).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub build_version: String,
    #[serde(default = "default_vendor")]
    pub vendor: String,
    #[serde(default)]
    pub icon: IconInput,
    /// SDK installation path. None = auto-detect from env / global config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_path: Option<String>,
    #[serde(default = "default_sdk_version")]
    pub sdk_version: String,
    #[serde(default = "default_sdk_version")]
    pub compile_sdk_version: String,
    /// targetSdkVersion; empty = same as compile_sdk_version. A project may pin the compile
    /// SDK and declare a lower target (6.1.1(24)), and that decides runtime behaviour.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_sdk_version: String,
    /// Minimum compatible SDK version. Empty = same as sdk_version.
    #[serde(default)]
    pub compatible_sdk_version: String,
    /// Bundle type: "app" or "atomicService"
    #[serde(default = "default_bundle_type")]
    pub bundle_type: String,
    /// Products to build (default: ["default"])
    #[serde(default = "default_products")]
    pub products: Vec<String>,
    /// Runtime OS written into build-profile products: "HarmonyOS" (default) or "OpenHarmony".
    /// "OpenHarmony" uses the OH SDK channel (OHOS_BASE_SDK_HOME) and does not require
    /// hmscore SDK components — those are not published for linux by the getSdkList API.
    #[serde(default = "default_runtime_os")]
    pub runtime_os: String,
    /// Module member directories (relative to project root).
    #[serde(default)]
    pub members: Vec<String>,
    /// Build mode: `debug` (default) or `release`.
    ///
    /// hvigor resolves an obfuscator only for a build that is not debuggable
    /// (`tasks/abstract-ark-compile.js` returns early for a debuggable one), so this is what makes
    /// `[module] obfuscation` mean anything: in `debug` the module's rules are inert.
    #[serde(default = "default_build_mode")]
    pub build_mode: String,
    /// `[app.build]`: build-time hooks. Written as `[[app.build.steps]]` in hvolt.toml.
    #[serde(default)]
    pub build: BuildFields,
    /// Signing configs per product (keyed by product name).
    /// Supports legacy format `[app.signing]` (maps to "default") and new `[app.signing.default]`.
    #[serde(default, deserialize_with = "deserialize_signing")]
    pub signing: BTreeMap<String, SigningConfig>,
}

/// Custom deserializer: accept both `[app.signing]` (legacy single) and `[app.signing.default]` (new map).
fn deserialize_signing<'de, D>(deserializer: D) -> Result<BTreeMap<String, SigningConfig>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SigningFormat {
        Map(BTreeMap<String, SigningConfig>),
        Single(SigningConfig),
    }

    match SigningFormat::deserialize(deserializer)? {
        SigningFormat::Map(m) => Ok(m),
        SigningFormat::Single(s) => {
            let mut m = BTreeMap::new();
            m.insert("default".to_string(), s);
            Ok(m)
        }
    }
}

/// Signing materials for one build mode (debug/release).
impl SigningConfig {
    /// The all-empty value a product's partial signing merges over when it inherits nothing.
    fn empty() -> Self {
        Self {
            store_file: String::new(),
            store_password: String::new(),
            key_alias: String::new(),
            key_password: String::new(),
            certpath: String::new(),
            profile: String::new(),
            sign_alg: default_sign_alg(),
        }
    }

    /// Material fields a signing config cannot do without (empty = the field is missing).
    fn missing_materials(&self) -> Vec<&'static str> {
        [
            ("store_file", &self.store_file),
            ("store_password", &self.store_password),
            ("key_alias", &self.key_alias),
            ("key_password", &self.key_password),
            ("certpath", &self.certpath),
            ("profile", &self.profile),
        ]
        .into_iter()
        .filter(|(_, value)| value.trim().is_empty())
        .map(|(name, _)| name)
        .collect()
    }

    /// DevEco Studio stores signing passwords encoded (long hex), and hap-sign-tool needs the
    /// plaintext — such a config can never sign, no matter how the build is driven.
    pub fn passwords_look_encoded(&self) -> bool {
        [&self.store_password, &self.key_password]
            .into_iter()
            .any(|pw| Self::password_looks_encoded(pw))
    }

    /// One value: 32+ hex characters is DevEco's encoded form, never a real password.
    pub fn password_looks_encoded(value: &str) -> bool {
        value.len() >= 32 && value.chars().all(|c| c.is_ascii_hexdigit())
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct SigningConfig {
    pub store_file: String,
    pub store_password: String,
    pub key_alias: String,
    pub key_password: String,
    pub certpath: String,
    pub profile: String,
    #[serde(default = "default_sign_alg")]
    pub sign_alg: String,
}

impl AppFields {
    /// targetAPIVersion: HarmonyOS's `apiTransform` concatenates every dotted part
    /// left-padded to two digits plus the major version padded to three, then strips
    /// leading zeros: "26.0.0" + 26 → "26"+"00"+"00"+"026" → 260000026. OpenHarmony
    /// keeps the bare major (26). Mirrors merge-profile.js `resolveApi`.
    pub fn target_api_version(&self) -> u32 {
        // targetSdkVersion is its own statement: a project may compile against one API level
        // and target another, and the package records the target.
        let pinned = if self.target_sdk_version.trim().is_empty() {
            &self.compile_sdk_version
        } else {
            &self.target_sdk_version
        };
        if self.runtime_os.eq_ignore_ascii_case("openharmony") {
            pinned
                .split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(26)
        } else {
            api_transform(pinned)
        }
    }
    /// The API level a version string names: `5.0.5(17)` carries 17, `6.0.0` carries the
    /// major number. pack.info records this plain number, not the encoded form.
    pub fn api_level(version: &str) -> Option<u32> {
        if let (Some(open), Some(close)) = (version.find('('), version.rfind(')')) {
            if close > open {
                return version[open + 1..close].trim().parse().ok();
            }
        }
        version
            .split('.')
            .next()
            .and_then(|s| s.trim().parse().ok())
    }
    pub fn compatible_api_level(&self) -> Option<u32> {
        Self::api_level(&self.compatible_sdk_version)
    }
    pub fn target_api_level(&self) -> Option<u32> {
        let pinned = if self.target_sdk_version.trim().is_empty() {
            &self.compile_sdk_version
        } else {
            &self.target_sdk_version
        };
        Self::api_level(pinned)
    }
    /// The plain API level the Ark compiler targets: the compile pin's level, floored at 26.
    /// User ruling (2026-12-04): hvolt supports >=24 and tracks only API26+; earlier pins keep
    /// compatibility but compile at the supported floor, so target_api = compile_sdk_version
    /// (API26+). `26.0.0` names 26; a compile pin `6.0.0(20)` names 20 and is floored to 26.
    /// es2abc's codegen gates read this int untruncated (`parserImpl.cpp:118
    /// SetTargetApiVersion(options.targetApiVersion)`): at 26 `IsDefaultApiVersion` is false
    /// (the non-default instruction family aim2abc models), the >=18 gates
    /// (ExpectedPropertyCount, SUPER_CALL_OPT) and the >=26 SOURCE_FILE gate are all open
    /// (`util/helpers.h:240-244`), and `GetVersionByApi(26)` selects bc 24.0.0.0
    /// (`isa.yaml:110,114-116`). hvigor's own `generateEs2AbcCmd` passes the compatible pin
    /// (`module_mode.js`, measured); hvolt's ruling targets the compile pin instead. Not the
    /// encoded manifest value `target_api_version()` returns: es2abc narrows that to `uint8_t`
    /// (`EmitterConfig.api`, `assembler/assembly-emitter.h:37`), 60000020 truncates to 20 and
    /// selects the wrong bc 13.0.1.0.
    pub fn compiler_target_api_version(&self) -> u32 {
        Self::api_level(&self.compile_sdk_version)
            .unwrap_or(26)
            .max(26)
    }
    /// The bc version this app's compile pin (API26+ floor) selects, at the default sub-version `beta1`
    /// (`DEFAULT_SUB_API_VERSION`; hvolt passes no `--target-api-sub-version`, matching es2abc's
    /// default `aot/options.cpp:578`). For the aim2abc writer, which writes the header version
    /// itself; the value is the installed SDK compiler's answer (`bc_version_for_api`), so it
    /// follows `hvolt sdk use` instead of a level table hvolt would have to keep current.
    pub fn compiler_bc_version(&self) -> Result<[u8; 4], String> {
        bc_version_for_api(self.compiler_target_api_version(), "beta1")
    }
    /// minAPIVersion: the same encoding, from the compatible SDK pin.
    pub fn min_api_version(&self) -> u32 {
        if self.runtime_os.eq_ignore_ascii_case("openharmony") {
            self.compatible_sdk_version
                .split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(26)
        } else {
            api_transform(&self.compatible_sdk_version)
        }
    }
    /// compileSdkType: the SDK family the project builds against.
    pub fn compile_sdk_type(&self) -> String {
        if self.runtime_os.eq_ignore_ascii_case("openharmony") {
            "OpenHarmony".into()
        } else {
            "HarmonyOS".into()
        }
    }

    /// Derive versionCode from semantic version string.
    /// "1.0.0" → 1_000_000, "2.3.4" → 2_003_004
    pub fn version_code(&self) -> u32 {
        // An explicit versionCode wins: DevEco tracks it independently of versionName, and
        // deriving it from semver only reproduces the source by coincidence.
        if self.version_code != 0 {
            return self.version_code;
        }
        let parts: Vec<&str> = self.version.split('.').collect();
        let major: u32 = parts.first().and_then(|s| s.parse().ok()).unwrap_or(1);
        let minor: u32 = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let patch: u32 = parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
        major * 1_000_000 + minor * 1_000 + patch
    }

    /// Get signing config for a product, falling back to "default".
    pub fn signing_for(&self, product: &str) -> Option<&SigningConfig> {
        self.signing
            .get(product)
            .or_else(|| self.signing.get("default"))
    }
}

/// One entry of `[dependencies]`.
///
/// Cargo-shaped: `yaml = "^2.8.0"` names a version from a registry, while a table form
/// (`{ path = "deps/x", type = "arkts" }`) adds the fields a local package needs. Every field
/// is optional because the source decides which are meaningful: a path dependency needs no
/// version, a registry dependency needs no path.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
#[serde(from = "DependencyRepr")]
pub struct Dependency {
    /// Directory of a local package, relative to the project root. `None` = from a registry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// semver range (`^1.2.3`, `~`, `>=`, `*`). `None` for a path dependency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Registry this dependency resolves through; `None` = `default`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// `arkts` / `js` / `native`. `None` = detect from the package contents.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Package entry file. `None` = the convention for its kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// Import name when it differs from the dependency's key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Missing package is recorded as a gap instead of failing the build.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

impl Dependency {
    /// The name imports use for this dependency.
    pub fn import_name<'a>(&'a self, key: &'a str) -> &'a str {
        self.alias.as_deref().unwrap_or(key)
    }
}

/// Deserialization surface: accept the shorthand string and the table form.
#[derive(Deserialize)]
#[serde(untagged)]
enum DependencyRepr {
    Version(String),
    Table(DependencyTable),
}

#[derive(Deserialize)]
struct DependencyTable {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    registry: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    entry: Option<String>,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    optional: bool,
}

impl From<DependencyRepr> for Dependency {
    fn from(repr: DependencyRepr) -> Self {
        match repr {
            // `"1.2.3"` is the version, exactly like Cargo's shorthand.
            DependencyRepr::Version(version) => Self {
                version: Some(version),
                ..Self::default()
            },
            DependencyRepr::Table(t) => Self {
                path: t.path,
                version: t.version,
                registry: t.registry,
                kind: t.kind,
                entry: t.entry,
                alias: t.alias,
                optional: t.optional,
            },
        }
    }
}

/// `[native]` — one native target built by hvolt.
///
/// Direct mode (`sources`) is the default. `cmake` is the explicit escape hatch and is
/// mutually exclusive with every direct-mode field. All paths are relative to the module
/// root; the SDK supplies the compiler, sysroot, flags and strip tool (see
/// `sdk::native_profile`).
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct NativeOptions {
    /// Artifact / NAPI module name. Defaults to the module name. The `lib` prefix is
    /// implicit: the artifact is always `lib<name>.so`, and `nm_modname` is `<name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Source files or directories, relative to the module root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Project include directories, relative to the module root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_dirs: Vec<String>,
    /// Link libraries. A bare name becomes `-l<name>`; a path is passed as a file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libs: Vec<String>,
    /// C++ standard, e.g. "c++17". Defaults to c++17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cxx_std: Option<String>,
    /// User flags for both C and C++. Applied last, so they win over build-type flags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// User flags only for C sources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cflags: Vec<String>,
    /// User flags only for C++ sources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cxxflags: Vec<String>,
    /// Preprocessor defines, written as `-D<name>` (with or without a value).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defines: Vec<String>,
    /// Target ABIs. Defaults to ["arm64-v8a"].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub abi: Vec<String>,
    /// C++ runtime: "c++_shared" (default), "c++_static", or "none".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stl: Option<String>,
    /// Strip the built `.so` before packaging. Defaults to true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strip: Option<bool>,
    /// Extra library search directories, relative to the module root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lib_dirs: Vec<String>,
    /// Prebuilt `.so`/`.a` files linked into the target; `.so` files are also packaged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prebuilt: Vec<String>,
    /// Explicit CMake escape hatch. Mutually exclusive with direct-mode fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmake: Option<String>,
}

impl NativeOptions {
    /// The target name, defaulting to the module name. The artifact is `lib<name>.so`.
    pub fn target_name(&self, module: &str) -> String {
        self.name.as_deref().unwrap_or(module).to_string()
    }

    pub fn is_cmake(&self) -> bool {
        self.cmake.is_some()
    }

    /// ABIs to build; the default is the reference's default.
    pub fn abis(&self) -> Vec<String> {
        if self.abi.is_empty() {
            vec!["arm64-v8a".to_string()]
        } else {
            self.abi.clone()
        }
    }

    pub fn cxx_std_or_default(&self) -> String {
        self.cxx_std.clone().unwrap_or_else(|| "c++17".to_string())
    }

    pub fn stl_or_default(&self) -> String {
        self.stl.clone().unwrap_or_else(|| "c++_shared".to_string())
    }

    pub fn strip_or_default(&self) -> bool {
        self.strip.unwrap_or(true)
    }

    pub fn uses_shared_stl(&self) -> bool {
        self.stl_or_default() == "c++_shared"
    }

    /// Check the declaration before any compiler runs. `module` is the owning module name,
    /// used for the default target name.
    pub fn validate(&self, module: &str, context: &str) -> Result<(), String> {
        if let Some(cmake) = &self.cmake {
            if cmake.trim().is_empty() {
                return Err(format!("{context}: [native].cmake is empty"));
            }
            let direct = [
                ("sources", !self.sources.is_empty()),
                ("include_dirs", !self.include_dirs.is_empty()),
                ("libs", !self.libs.is_empty()),
                ("cxx_std", self.cxx_std.is_some()),
                ("flags", !self.flags.is_empty()),
                ("cflags", !self.cflags.is_empty()),
                ("cxxflags", !self.cxxflags.is_empty()),
                ("defines", !self.defines.is_empty()),
                ("stl", self.stl.is_some()),
                ("lib_dirs", !self.lib_dirs.is_empty()),
                ("prebuilt", !self.prebuilt.is_empty()),
            ];
            if let Some((field, _)) = direct.iter().find(|(_, set)| *set) {
                return Err(format!(
                    "{context}: [native].{field} cannot be combined with [native].cmake"
                ));
            }
        } else if self.sources.is_empty() {
            return Err(format!(
                "{context}: [native] needs `sources` (or an explicit `cmake`)"
            ));
        }

        let target = self.target_name(module);
        if target.trim().is_empty()
            || target.contains('/')
            || target.contains('\\')
            || target.starts_with("lib")
        {
            return Err(format!(
                "{context}: native target name `{target}` must be a bare name (no `lib` prefix, no path)"
            ));
        }

        match self.stl_or_default().as_str() {
            "c++_shared" | "c++_static" | "none" => {}
            other => {
                return Err(format!(
                    "{context}: [native].stl must be c++_shared, c++_static or none (got `{other}`)"
                ));
            }
        }
        for abi in self.abis() {
            if !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86_64") {
                return Err(format!("{context}: unknown ABI `{abi}`"));
            }
        }
        for (field, values) in [
            ("sources", &self.sources),
            ("include_dirs", &self.include_dirs),
            ("libs", &self.libs),
            ("lib_dirs", &self.lib_dirs),
            ("prebuilt", &self.prebuilt),
        ] {
            if values.iter().any(|v| v.trim().is_empty()) {
                return Err(format!(
                    "{context}: [native].{field} contains an empty entry"
                ));
            }
        }
        Ok(())
    }
}

/// Module hvolt.toml (in subdirectory): [module]
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct ModuleConfig {
    pub module: ModuleInfo,
    /// Optional `[native]` target owned by this module. Absent = the legacy
    /// `<module>/cpp/CMakeLists.txt` convention.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeOptions>,
    /// Module-scoped `[dependencies]`: what this module itself imports. Declaring them here
    /// keeps `oh-package.json5` honest for shared modules, which used to inherit nothing.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, Dependency>,
}

/// HarmonyOS API-version encoding: every dotted part left-padded to 2 digits, then
/// the API level padded to 3, then leading zeros stripped ("26.0.0"+26 → 260000026).
/// HarmonyOS encodes an SDK pin as `major*10^7 + minor*10^5 + patch*10^3 + release`,
/// where `release` is the API level the pin names.
///
/// A parenthesised pin states that level (`5.0.5(17)`, `6.0.0(20)`); a bare pin names it by its
/// major version, which is the rule [`AppFields::api_level`] already applies to the same string.
/// hvigor resolves a bare pin exactly that way before it writes the manifest — its own rejection
/// text spells the normalisation out (`26.1.0` → `26.1.0(26)`, `27.0.0` → `27.0.0(27)`,
/// `26.0.1` → `26.0.1(26)`) — and bare pins are only accepted from API 26 on, so the older
/// `5.0.5(17)` / `6.0.0(20)` forms always carry their level in parentheses and stay untouched.
///
/// Verified against reference packages: `6.0.0(20)` → 60000020, `5.0.5(17)` → 50005017, and
/// `26.0.0` → 260000026 (`fixtures/probe-memopt-*` golden `minAPIVersion`).
fn api_transform(version: &str) -> u32 {
    let (core, pinned) = match version.split_once('(') {
        Some((core, tail)) => (
            core.trim(),
            Some(
                tail.trim_end_matches(')')
                    .trim()
                    .parse::<u32>()
                    .unwrap_or(0),
            ),
        ),
        None => (version.trim(), None),
    };
    let mut parts = core
        .split('.')
        .map(|p| p.trim().parse::<u32>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    // A bare pin names its API level by its major version (`26.0.0` is API 26).
    let release = pinned.unwrap_or(major);
    major * 10_000_000 + minor * 100_000 + patch * 1_000 + release
}

/// The bytecode version the installed SDK's compiler selects for `api` at `sub_api`.
///
/// The value is the SDK's, not hvolt's: `es2abc --target-bc-version` computes it from the same
/// `GetVersionByApi` table the compiler applies when it emits, so the aim2abc writer's version
/// carrier and the SDK agree by construction. User ruling (2026-12-12): a value the SDK decides
/// is read from the installed SDK at build time, never carried as a source constant or mapping
/// table — a newer SDK that raises a level's bytecode version must change hvolt's answer with no
/// hvolt release, and a table cannot do that. The API-level floor stays the compiler's input
/// (`compiler_target_api_version`); only the version *value* comes from the SDK.
pub fn bc_version_for_api(api: u32, sub_api: &str) -> Result<[u8; 4], String> {
    crate::sdk::manage::bytecode_version(api, sub_api)
}

/// Skill declares actions, entities, and optional URI filters for an ability.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct Skill {
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub entities: Vec<String>,
    #[serde(default)]
    pub uris: Vec<UriScheme>,
    /// Permissions required by other apps to access this ability via this skill.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    /// Enable domain verification for deep linking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_verify: Option<bool>,
}

/// Additional (non-entry) ability. type="" = UIAbility, type="form" = ExtensionAbility.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Default)]
pub struct AbilityConfig {
    pub name: String,
    /// Keys of an ability table this struct does not model, carried into module.json under the
    /// same snake_case -> camelCase rule (e.g. `background_modes` -> `backgroundModes`).
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, toml::Value>,
    /// Source entry file (e.g. "EntryFormAbility.ets").
    pub entry: String,
    /// Resource reference for the ability label (e.g. "$string:My_label").
    /// Empty = generated from the ability name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Resource reference for this ability's icon (`$media:...`). Empty = the app icon, which
    /// is what the manifest schema calls the default ("can be left blank by default").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Resource reference for the start-window icon. Empty = this ability's icon.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub start_window_icon: String,
    /// Resource reference for the ability description. Empty = generated.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Directory under `ets/` this ability lives in (e.g. "entrybackupability").
    /// Empty = the type default (entryability for UIAbility, entryformability for extensions).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    /// Ability type: "" (UIAbility) or "form" etc. (ExtensionAbility).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(rename = "type")]
    pub ability_type: String,
    #[serde(default)]
    pub skills: Vec<Skill>,
    /// Whether the ability is exported. None = omit from json5 output.
    #[serde(default)]
    pub exported: Option<bool>,
    /// Orientation: "auto_rotation", "portrait", "landscape", etc.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub orientation: String,
    /// Extension ability profile config (written to resources/base/profile/{type}_config.json).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_profile: Option<serde_json::Value>,
    /// Launch type: "singleton", "multiton", "specified".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(rename = "launchType")]
    pub launch_type: String,
    /// Permissions required by other apps to access this ability.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ability_permissions: Vec<String>,
    /// Ability-level metadata.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata: Vec<MetadataItem>,
    /// Whether this ability can be continued on another device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuable: Option<bool>,
    /// Enhanced startup window profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "startWindow")]
    pub start_window: Option<String>,
    /// Whether to remove from recent missions after termination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_mission_after_terminate: Option<bool>,
    /// Whether self-redirect is allowed (API 23+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_self_redirect: Option<bool>,
    /// Implicit query priority (0-10, system apps only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<u32>,
    /// Supported window modes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub support_window_mode: Vec<String>,
    /// Maximum window aspect ratio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_window_ratio: Option<f64>,
    /// Minimum window aspect ratio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_window_ratio: Option<f64>,
    /// Maximum window width in vp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_window_width: Option<u32>,
    /// Minimum window width in vp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_window_width: Option<u32>,
    /// Maximum window height in vp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_window_height: Option<u32>,
    /// Minimum window height in vp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_window_height: Option<u32>,
    /// Background modes for long-running tasks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background_modes: Vec<String>,
    /// Whether to exclude from recent missions (system apps only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_from_missions: Option<bool>,
    /// Whether the mission is unclearable (system apps only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unclearable_mission: Option<bool>,
    /// Whether to run in an isolated process (2-in-1/tablet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation_process: Option<bool>,
    /// Whether to exclude from dock (not effective).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_from_dock: Option<bool>,
    /// Whether the ability is recoverable after a crash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recoverable: Option<bool>,
    /// Preferred orientation in multi-window mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefer_multi_window_orientation: Option<String>,
    /// Continuation types for cross-device migration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub continue_type: Vec<String>,
    /// Other app bundle names for cross-device migration (API 13+).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub continue_bundle_name: Vec<String>,
    /// Process name (API 14+, 2-in-1/tablet only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

/// One widget a module declares (`form_config.json` `forms[]`).
///
/// The field set mirrors what the device's form manager reads; defaults follow the manifest
/// the reference project ships, so a field omitted in `hvolt.toml` still lands with the value
/// hvigor would have written.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct FormDef {
    pub name: String,
    /// e.g. `$string:widget_display_name`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Module-relative source of the widget page.
    pub src: String,
    #[serde(default = "default_ui_syntax")]
    pub ui_syntax: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<FormWindow>,
    #[serde(default = "default_color_mode")]
    pub color_mode: String,
    #[serde(default)]
    pub is_dynamic: bool,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub update_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_update_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_duration: Option<u32>,
    pub default_dimension: String,
    #[serde(default)]
    pub support_dimensions: Vec<String>,
}

/// The `window` block of a widget definition.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct FormWindow {
    #[serde(default)]
    pub design_width: u32,
    #[serde(default)]
    pub auto_design_width: bool,
}

/// `backup_config.json`. The only field the device reads is whether the app's data may be
/// restored onto a new device.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct BackupConfig {
    #[serde(default)]
    pub allow_to_backup_restore: bool,
}

fn default_ui_syntax() -> String {
    "arkts".to_string()
}

fn default_color_mode() -> String {
    "auto".to_string()
}

/// One `NavPathStack` route a module registers.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct RouterMapDef {
    /// The name `pushPathByName` is called with.
    pub name: String,
    /// Module-relative page (`components/More/Log.ets`). Derived when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// The `@Builder export function` the installer wraps. Derived when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_function: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct ModuleInfo {
    pub name: String,
    /// Keys of `[module]` this struct does not model, carried through to module.json.
    ///
    /// The manifest schema has 45 module fields and grows with each SDK, so the ones hvolt has
    /// no behaviour for are kept verbatim instead of being dropped on parse. `render` merges
    /// them under the same snake_case -> camelCase rule the modelled fields follow, and a
    /// modelled field always wins.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, toml::Value>,
    /// Page routes for main_pages.json.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<String>,
    /// `NavPathStack` routes this module registers.
    ///
    /// `page` and `build_function` may be omitted: they are then derived from the module's
    /// sources by matching the route name against each file's `@Builder export function`
    /// (case-insensitive, underscore-sensitive) and its file stem. Of clashbox's nineteen
    /// routes, thirteen omit both fields, `LogDetails` omits the builder, `EditArrayConfig`
    /// omits the page, and the remaining four (`route-address`, `compatible`,
    /// `access_control`, `online_app_search`) write both out because the comparison above
    /// does not match their builders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub router_map: Vec<RouterMapDef>,
    /// The module's `main` file, which is the name the device addresses it by
    /// (`Index.ets` → `Index`). Absent = the module's own entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// Widget definitions, emitted as `resources/base/profile/form_config.json`.
    ///
    /// That manifest is a carrier: nothing in the build reads it, only the device does. It is
    /// expressed here so a migrated project carries no json config of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forms: Vec<FormDef>,
    /// `resources/base/profile/backup_config.json`, emitted from this table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupConfig>,
    /// The module's supervisual root, carried for import fidelity: it is the `module.json5`
    /// `aceSuperVisualPath` key, and nothing in the build reads it. hvolt does not implement the
    /// reference's supervisual pass, so a page keeps compiling from its `.ets` file even when a
    /// `.visual` sibling exists.
    ///
    /// The reference has no option to set here either: hvigor derives
    /// `projectConfig.aceSuperVisualPath` unconditionally as `resolve(<module sourceRoot>,
    /// "supervisual")` (`hvigor-ohos-plugin/src/tasks/abstract/abstract-compile-node.js`), so
    /// every module has one and the only trigger is a `.visual` file existing. Then, per file,
    /// `process_visual.js` resolves the sibling (`findVisualFile`: same relative path under that
    /// root, extension swapped), turns it into ETS through the visual-model codegen
    /// (`codegen/codegen_ets.js::genETS`), and splices its `etsImport`/`etsVariable`/`etsFunction`
    /// /`build`/`aboutToAppear` into the entry component — whose `build()` must be empty, else:
    /// "when the corresponding visual file exists, the build function of the entry component must
    /// be empty."
    ///
    /// That pass is reachable in a plain full build, which is why this is recorded as an
    /// unimplemented pass rather than an unreachable one. Measured: hvigor `assembleHap` on a
    /// project holding `src/main/supervisual/pages/Index.visual` beside
    /// `src/main/ets/pages/Index.ets` reported "Visual file is damaged" and then the empty-`build()`
    /// error above. Implementing it means porting that codegen and splicing at the page transform,
    /// which `ets_checker.rs` and `process_component_build.rs` own — until then
    /// `fixtures/visual-probe` is a no-op fixture by construction: `scripts/oracle/emit-layout.py`
    /// does not copy the supervisual tree into the hvigor layout, so the reference never sees the
    /// `.visual` file and the golden is plain ETS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ace_super_visual_path: Option<String>,
    /// Entry ability file (e.g. "EntryAbility.ets"). Presence of entry implies entry module.
    #[serde(default = "default_entry_ets")]
    pub entry: String,
    /// The module's own entry file, which the device loads as the application entry point
    /// (`module.srcEntry`). Absent = the module declares none, and the runtime has to derive
    /// the entry from the main ability instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src_entry: Option<String>,
    /// Skills for the entry ability. Empty = default home skill added automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<Skill>,
    /// Module-level metadata, e.g. ohos.arkui.UIMaterial.state = enable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata: Vec<MetadataItem>,
    /// Module type: "hsp" / "shared" for non-entry modules. Entry modules omit this.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[serde(rename = "type")]
    pub module_type: String,
    /// Additional abilities (UIAbility or ExtensionAbility).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub abilities: Vec<AbilityConfig>,
    /// Supported device types (required).
    pub device_types: Vec<String>,
    /// Runtime permissions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<ModulePermission>,
    /// Enable code obfuscation.
    #[serde(default)]
    pub obfuscation: bool,
    /// Native compile flags forwarded to `externalNativeOptions.cppFlags`
    /// (DevEco stores them in the module build-profile).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cpp_flags: String,
    /// CMake `arguments` forwarded to `externalNativeOptions.arguments`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub native_arguments: String,
    /// Custom obfuscation rules, relative to the module directory.
    /// Defaults to a file named `obfuscation-rules.txt` beside `hvolt.toml` when it exists.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub obfuscation_rules: String,
    /// Entry ability icon (default: the app icon).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Entry ability start-window icon (default: `icon`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub start_window_icon: String,
    /// Entry ability orientation. Empty = omit the key (DevEco leaves it out too).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub orientation: String,
    /// Resource reference for the entry ability label. Empty = generated.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry_label: String,
    /// Resource reference for the entry ability description. Empty = generated.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry_description: String,
    /// Override `deliveryWithInstall` (default: derived from `bundle_type`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_with_install: Option<bool>,
    /// Override `installationFree` (default: derived from `bundle_type`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation_free: Option<bool>,
    /// ABIs compiled for native modules (default: ["arm64-v8a"]).
    #[serde(default = "default_abi_filters")]
    pub abi_filters: Vec<String>,
}

impl ModuleInfo {
    /// Whether the module is a shared package (HSP).
    ///
    /// DevEco spells the type `shared`; older hvolt projects spell it `hsp`, and the oracle
    /// layout emitter accepts both (`scripts/oracle/emit-layout.py`, `HSP_TYPES`). Either way
    /// hvigor builds the module with `hspTasks` and packages a `.hsp`.
    pub fn is_hsp(&self) -> bool {
        matches!(self.module_type.as_str(), "shared" | "hsp")
    }

    /// A HAR is a static library: built with `assembleHar`, shipped as `.har`, and left out of
    /// a consumer's `pkgContextInfo` unless that consumer depends on it.
    pub fn is_har(&self) -> bool {
        self.module_type.as_str() == "har"
    }

    /// The package entry as a shared package declares it: `./Index.ets` at the module root,
    /// i.e. relative to `src/main/` rather than to the source root (`src/main/ets/`).
    ///
    /// The reference's shared layout keeps its sources at `src/main/<rel>` (the oracle's
    /// `emit_shared`), so `module.json`'s `srcEntry` is `./<entry>` and `pkgContextInfo`'s
    /// `entryPath` is `src/main/<entry>` — not the `./ets/<entry>` an entry module writes.
    pub fn shared_entry_path(&self) -> String {
        format!("src/main/{}", self.entry.trim_start_matches("./"))
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct UriScheme {
    pub scheme: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "pathStartWith")]
    pub path_start_with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "pathRegex")]
    pub path_regex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "type")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "maxFileSupported")]
    pub max_file_supported: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "linkFeature")]
    pub link_feature: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct MetadataItem {
    pub name: String,
    /// `resource` and `value` are mutually exclusive in module.json5: `resource` points at a
    /// profile, `value` carries an inline string (e.g. ohos.arkui.UIMaterial.state = enable).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resource: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
}

/// Native module hvolt.toml (e.g. libxxx/hvolt.toml)
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct NativeModuleConfig {
    pub name: String,
    /// Always "native".
    #[serde(rename = "type")]
    pub module_type: String,
    /// Optional `[native]` target. Absent = the legacy root `CMakeLists.txt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeOptions>,
    /// Path to the Index.d.ts type declaration file, relative to native module directory.
    pub types: String,
    pub version: String,
    /// versionCode. 0 = derive from `version` (semver → NNNN); DevEco tracks it separately.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version_code: u32,
    /// app.json5 buildVersion. Empty = "1" (DevEco's default for new projects).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub build_version: String,
    #[serde(default = "default_native_description")]
    pub description: String,
}

fn default_native_description() -> String {
    "native module".to_string()
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone)]
pub struct ModulePermission {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default)]
    pub abilities: Vec<String>,
    #[serde(default = "default_permission_when")]
    pub when: String,
}

impl AppConfig {
    pub fn default_for(name: &str) -> Self {
        AppConfig {
            registries: BTreeMap::new(),
            app: AppFields {
                bundle: format!("com.example.{}", name.replace('-', "_")),
                name: name.to_string(),
                version: "1.0.0".to_string(),
                version_code: 0,
                build_version: String::new(),
                vendor: default_vendor(),
                icon: IconInput::default(),
                sdk_path: None,
                sdk_version: default_sdk_version(),
                compile_sdk_version: default_sdk_version(),
                target_sdk_version: String::new(),
                compatible_sdk_version: default_sdk_version(),
                signing: BTreeMap::new(),
                bundle_type: default_bundle_type(),
                products: default_products(),
                runtime_os: default_runtime_os(),
                members: vec!["src".into()],
                build_mode: "debug".into(),
                build: BuildFields::default(),
            },
            products: BTreeMap::new(),
            default_product: None,
            resolved: None,
            dependencies: BTreeMap::new(),
        }
    }

    /// Every product name this config can build: `[products.*]` keys, the `[app] products`
    /// list, and `default` (always addressable, so a project without variants still resolves).
    pub fn product_names(&self) -> Vec<String> {
        let mut names: std::collections::BTreeSet<String> =
            self.app.products.iter().cloned().collect();
        names.extend(self.products.keys().cloned());
        names.insert("default".to_string());
        names.into_iter().collect()
    }

    /// The product a build selects when none is named: `default_product`, else `default`.
    pub fn default_product_name(&self) -> &str {
        self.default_product
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("default")
    }

    /// Resolve one product over the root config: identity overrides, signing, resource dirs.
    ///
    /// This is the only place the inheritance rule lives. `from_file` keeps returning the file
    /// as written, so callers and tests can tell the declared config from the effective one.
    /// An unknown name is rejected with the names that would have worked.
    pub fn with_product(&self, name: &str) -> Result<AppConfig, String> {
        let name = name.trim();
        let names = self.product_names();
        if !names.iter().any(|known| known == name) {
            return Err(format!(
                "unknown product `{name}` — available products: {}",
                names.join(", ")
            ));
        }
        let product = self.products.get(name);
        let mut effective = self.clone();
        if let Some(product) = product {
            let overrides = &product.app;
            if let Some(bundle) = &overrides.bundle {
                effective.app.bundle = bundle.clone();
            }
            if let Some(display) = &overrides.name {
                effective.app.name = display.clone();
            }
            if let Some(version) = &overrides.version {
                effective.app.version = version.clone();
            }
            if let Some(code) = overrides.version_code {
                effective.app.version_code = code;
            }
            if let Some(vendor) = &overrides.vendor {
                effective.app.vendor = vendor.clone();
            }
            if let Some(icon) = &overrides.icon {
                effective.app.icon = icon.clone();
            }
        }
        let resource_directories = product
            .map(|product| product.resources.directories.clone())
            .unwrap_or_default();
        // The selected product's signing is the only entry an effective config carries:
        // `signing_for` then has exactly one answer instead of a fallback chain.
        let signing = self.resolve_signing(name, product.and_then(|p| p.signing.as_ref()))?;
        effective.app.signing = signing
            .map(|config| BTreeMap::from([(name.to_string(), config)]))
            .unwrap_or_default();
        effective.resolved = Some(ResolvedProduct {
            name: name.to_string(),
            resource_directories,
        });
        Ok(effective)
    }

    /// Merge a product's partial signing over its inherited base.
    ///
    /// Base order: `[app.signing.<product>]` (a migrated signingConfig keeps its own name),
    /// then `[app.signing.default]`. A product table that names no base and leaves required
    /// fields out is rejected here rather than at the keystore.
    fn resolve_signing(
        &self,
        product: &str,
        partial: Option<&ProductSigning>,
    ) -> Result<Option<SigningConfig>, String> {
        let base = self
            .app
            .signing
            .get(product)
            .or_else(|| self.app.signing.get("default"));
        let Some(partial) = partial else {
            return Ok(base.cloned());
        };
        let merged = partial.over(base.cloned().unwrap_or_else(SigningConfig::empty));
        let missing = merged.missing_materials();
        if !missing.is_empty() {
            return Err(format!(
                "product `{product}`: signing references no base to inherit from and leaves {} \
                 unset — write them under [products.{product}.signing] or add \
                 [app.signing.default]",
                missing.join(", ")
            ));
        }
        Ok(Some(merged))
    }

    /// Resolve the documented "empty compatible = same as sdk_version" rule to a real pin.
    ///
    /// The empty string is a toml spelling, not a version: leaving it in the field made
    /// `compatible_api("")` return `None`, `SdkFacts` warn about API level 0, and
    /// `module.json` carry `minAPIVersion: 0`. Resolve it once at the read boundary so every
    /// consumer sees the same non-empty value.
    fn resolve_compatible_sdk_version(&mut self) {
        if !self.app.compatible_sdk_version.trim().is_empty() {
            return;
        }
        self.app.compatible_sdk_version = if self.app.sdk_version.trim().is_empty() {
            default_sdk_version()
        } else {
            self.app.sdk_version.clone()
        };
    }

    pub fn from_file(path: &Path) -> Result<Self, String> {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) => {
                crate::build::diagnostics::record_config_read_error(path, &error);
                return Err(format!("read {}: {}", path.display(), error));
            }
        };
        match toml::from_str::<Self>(&content) {
            Ok(mut config) => {
                config.resolve_compatible_sdk_version();
                Ok(config)
            }
            Err(error) => {
                crate::build::diagnostics::record_toml_invalid(
                    path,
                    &content,
                    &error,
                    error.message().to_string(),
                );
                Err(format!("parse {}: {}", path.display(), error))
            }
        }
    }
}

/// SDK platform version written into generated projects (`compileSdkVersion` / `sdkVersion`).
///
/// The installed SDK declares it (`ets/oh-uni-package.json` `platformVersion`); the full build
/// id (e.g. 26.0.0.38) is the downloadable artifact, while the platform version is what
/// build-profile carries. Reading it from the SDK is what makes `hvolt init` and `hvolt migrate`
/// follow whichever SDK `hvolt sdk use` made the default; a literal here names an SDK the
/// machine may not carry. Empty = no SDK installed, which the commands that need one report.
/// `cli`'s `--version` stamp reads the same value (`installed_platform_version`).
pub(crate) fn default_sdk_version() -> String {
    crate::sdk::manage::installed_platform_version().unwrap_or_default()
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn default_vendor() -> String {
    "example".to_string()
}

fn default_icon() -> String {
    "$media:layered_image".to_string()
}

fn default_sign_alg() -> String {
    "SHA256withECDSA".to_string()
}

fn default_bundle_type() -> String {
    "app".to_string()
}

fn default_abi_filters() -> Vec<String> {
    vec!["arm64-v8a".to_string()]
}

fn default_products() -> Vec<String> {
    vec!["default".to_string()]
}

fn default_build_mode() -> String {
    "debug".to_string()
}

fn default_runtime_os() -> String {
    DEFAULT_RUNTIME_OS.to_string()
}

/// Official deviceTypes enums, MEASURED from the SDK's own validators
/// (DevEco 26.0.0.461, 2026-10-10):
///   sdk/default/openharmony/toolchains/modulecheck/module.json
///   sdk/default/hms/toolchains/modulecheck/module.json
/// They differ: OpenHarmony has NO "phone". Emitting "phone" for an
/// OpenHarmony build produces a module.json5 its validator rejects
/// (measured).
pub const DEVICE_TYPES_OPENHARMONY: &[&str] =
    &["default", "tablet", "tv", "wearable", "car", "2in1"];
pub const DEVICE_TYPES_HARMONYOS: &[&str] = &[
    "default", "phone", "tablet", "tv", "wearable", "car", "2in1",
];

/// True when this runtimeOS builds against the OpenHarmony SDK channel.
///
/// One predicate for the case-insensitive comparison; `doctor` and the enum tables both use it.
pub fn is_open_harmony(runtime_os: &str) -> bool {
    runtime_os.eq_ignore_ascii_case("OpenHarmony")
}

/// The enum that applies to a runtimeOS. Unknown/empty → HarmonyOS, which
/// matches the platform default (default_runtime_os).
pub fn device_types_for_runtime(runtime_os: &str) -> &'static [&'static str] {
    if is_open_harmony(runtime_os) {
        DEVICE_TYPES_OPENHARMONY
    } else {
        DEVICE_TYPES_HARMONYOS
    }
}

/// Declared entries the runtimeOS's official enum does not allow (empty = ok).
pub fn illegal_device_types(declared: &[String], runtime_os: &str) -> Vec<String> {
    let allowed = device_types_for_runtime(runtime_os);
    declared
        .iter()
        .filter(|d| !allowed.iter().any(|a| a.eq_ignore_ascii_case(d)))
        .cloned()
        .collect()
}

/// Why this (bundle_type, runtime_os) combination cannot be built, when it cannot.
///
/// Atomic services need the HarmonyOS SDK (`hms` components) with `runtime_os =
/// "HarmonyOS"`. This toolchain resolves only the OpenHarmony SDK, so the combination is
/// rejected here — with an explicit message — instead of failing later inside the build with
/// "Atomic service development is not supported for OpenHarmony stage model" or the
/// opaque "SDK component missing" (measured 2026-10-24 on the 26.0.0 toolchain).
pub fn unsupported_bundle_type(bundle_type: &str, runtime_os: &str) -> Option<String> {
    if !bundle_type.eq_ignore_ascii_case("atomicService") {
        return None;
    }
    Some(format!(
        "bundle_type = \"atomicService\" is not supported: atomic services require the HarmonyOS \
         SDK (hms components), and this toolchain ships only the OpenHarmony SDK, so the \
         project's runtime_os = \"{}\" cannot be satisfied. Build in an environment that provides \
         the HarmonyOS SDK, or set bundle_type = \"app\" in [app] — that changes the distribution \
         form (installation-free atomic service becomes a regular app)",
        runtime_os
    ))
}

/// The runtimeOS used when a project leaves `runtime_os` empty.
pub const DEFAULT_RUNTIME_OS: &str = "HarmonyOS";

/// The runtimeOS a project actually builds for: its declared value, or the default when empty.
///
/// Single source of truth. `translator` used to derive this inline, so a change to the default
/// would have silently drifted between the two copies.
pub fn effective_runtime_os(declared: &str) -> &str {
    if declared.is_empty() {
        DEFAULT_RUNTIME_OS
    } else {
        declared
    }
}

/// Combination checks that need both the app fields and the loaded module set.
///
/// Empty result means the combination is buildable. Kept pure so the rules can be tested
/// without a filesystem.
pub fn validate_combination(app: &AppFields, modules: &[(String, ModuleConfig)]) -> Vec<String> {
    let runtime_os = effective_runtime_os(&app.runtime_os);
    let mut errors = Vec::new();
    if let Some(reason) = unsupported_bundle_type(&app.bundle_type, runtime_os) {
        errors.push(reason);
    }
    for (name, cfg) in modules {
        let illegal = illegal_device_types(&cfg.module.device_types, runtime_os);
        if !illegal.is_empty() {
            errors.push(format!(
                "module '{}' declares device_types {:?} that runtime_os={} does not allow \
                 (official enum: [{}]) — edit {}/hvolt.toml",
                name,
                illegal,
                runtime_os,
                device_types_for_runtime(runtime_os).join(", "),
                name
            ));
        }
    }
    errors
}

fn default_permission_when() -> String {
    "inuse".to_string()
}

fn default_entry_ets() -> String {
    "EntryAbility.ets".to_string()
}

impl ModuleConfig {
    pub fn default_entry() -> Self {
        ModuleConfig {
            native: None,
            dependencies: BTreeMap::new(),
            module: ModuleInfo {
                extra: Default::default(),
                router_map: Vec::new(),
                main: None,
                forms: Vec::new(),
                backup: None,
                src_entry: None,
                // hvolt names a module after its source directory (`src`), not after hvigor
                // style `entry`. The record prefix follows the module name, so this reads
                // `&src.src.main.ets.pages.Index&` -- module, then its source root, then the
                // path. `main_pages.json` keys off the same name, so the two stay consistent.
                name: "src".to_string(),
                module_type: String::new(),
                metadata: Vec::new(),
                entry: "EntryAbility.ets".to_string(),
                routes: vec!["pages/Index.ets".to_string()],
                ace_super_visual_path: None,
                skills: vec![],
                abilities: vec![],
                device_types: vec!["phone".into(), "tablet".into(), "2in1".into(), "car".into()],
                permissions: vec![],
                obfuscation: false,
                cpp_flags: String::new(),
                native_arguments: String::new(),
                obfuscation_rules: String::new(),
                icon: String::new(),
                start_window_icon: String::new(),
                orientation: String::new(),
                entry_label: String::new(),
                entry_description: String::new(),
                delivery_with_install: None,
                installation_free: None,
                abi_filters: default_abi_filters(),
            },
        }
    }

    pub fn from_file(path: &Path) -> Result<Self, String> {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) => {
                crate::build::diagnostics::record_config_read_error(path, &error);
                return Err(format!("read {}: {}", path.display(), error));
            }
        };
        match toml::from_str(&content) {
            Ok(config) => Ok(config),
            Err(error) => {
                crate::build::diagnostics::record_toml_invalid(
                    path,
                    &content,
                    &error,
                    error.message().to_string(),
                );
                Err(format!("parse {}: {}", path.display(), error))
            }
        }
    }
}

#[cfg(test)]
mod device_type_tests {
    use super::*;

    /// Pins the two official enums (the constants above are the fix for
    /// "hvolt emits schema-illegal deviceTypes"). Re-measure if the SDK
    /// changes: sdk/default/{openharmony,hms}/toolchains/modulecheck/module.json
    #[test]
    fn official_enums_differ_by_runtime() {
        assert!(DEVICE_TYPES_OPENHARMONY.contains(&"tablet"));
        assert!(
            !DEVICE_TYPES_OPENHARMONY.contains(&"phone"),
            "OpenHarmony has no phone device type"
        );
        assert!(DEVICE_TYPES_HARMONYOS.contains(&"phone"));
        assert_eq!(device_types_for_runtime(""), DEVICE_TYPES_HARMONYOS);
        assert_eq!(
            device_types_for_runtime("OpenHarmony"),
            DEVICE_TYPES_OPENHARMONY
        );
        assert_eq!(
            device_types_for_runtime("openharmony"),
            DEVICE_TYPES_OPENHARMONY
        );
    }

    #[test]
    fn illegal_entries_are_reported() {
        let scaffold_default: Vec<String> = ["phone", "tablet", "2in1", "car"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        // legal for HarmonyOS (the scaffold's default runtime)...
        assert!(illegal_device_types(&scaffold_default, "HarmonyOS").is_empty());
        // ...illegal for OpenHarmony: phone is not in its enum
        assert_eq!(
            illegal_device_types(&scaffold_default, "OpenHarmony"),
            vec!["phone".to_string()]
        );
    }

    #[test]
    fn atomic_service_is_rejected_with_an_explicit_reason() {
        // The combination check must fire for an atomic service under either runtimeOS,
        // because this toolchain cannot resolve the HarmonyOS SDK.
        for runtime in ["OpenHarmony", "HarmonyOS"] {
            let reason = unsupported_bundle_type("atomicService", runtime)
                .expect("atomic service must be rejected");
            assert!(reason.contains("atomicService"));
            assert!(reason.contains("HarmonyOS SDK"));
            assert!(
                reason.contains(runtime),
                "reason names the declared runtimeOS"
            );
        }
    }

    #[test]
    fn plain_apps_pass_the_combination_check() {
        assert!(unsupported_bundle_type("app", "OpenHarmony").is_none());
        assert!(unsupported_bundle_type("app", "HarmonyOS").is_none());
        assert!(unsupported_bundle_type("", "OpenHarmony").is_none());
    }
}

#[cfg(test)]
mod signing_password_tests {
    use super::SigningConfig;

    fn cfg(store: &str, key: &str) -> SigningConfig {
        SigningConfig {
            store_file: "a.p12".into(),
            store_password: store.into(),
            key_alias: "k".into(),
            key_password: key.into(),
            certpath: "a.cer".into(),
            profile: "a.p7b".into(),
            sign_alg: "SHA256withECDSA".into(),
        }
    }

    /// DevEco writes long hex strings; those can never open the keystore.
    #[test]
    fn encoded_passwords_are_detected() {
        assert!(cfg(&"0".repeat(64), "plain").passwords_look_encoded());
        assert!(cfg("plain", &"a".repeat(48)).passwords_look_encoded());
    }

    /// A genuinely short/human password must not be mistaken for an encoded one.
    #[test]
    fn plain_passwords_pass_through() {
        assert!(!cfg("hunter2", "hunter2").passwords_look_encoded());
        assert!(!cfg("", "").passwords_look_encoded());
    }
}

#[cfg(test)]
mod version_code_tests {
    use super::AppConfig;

    fn app(version: &str, code: u32) -> AppConfig {
        let mut app = AppConfig::default_for("x");
        app.app.version = version.into();
        app.app.version_code = code;
        app
    }

    /// An explicit versionCode is authoritative: DevEco keeps it separate from versionName.
    #[test]
    fn explicit_code_wins_over_semver() {
        assert_eq!(app("1.2.3", 2005).app.version_code(), 2005);
    }

    /// Without one, the semver derivation still applies.
    #[test]
    fn semver_derivation_is_the_fallback() {
        assert_eq!(app("2.3.4", 0).app.version_code(), 2_003_004);
    }
}

#[cfg(test)]
mod combination_tests {
    use super::{
        effective_runtime_os, validate_combination, AppConfig, ModuleConfig, DEFAULT_RUNTIME_OS,
    };

    fn module(name: &str, device_types: &[&str]) -> (String, ModuleConfig) {
        let mut cfg = ModuleConfig::default_entry();
        cfg.module.name = name.to_string();
        cfg.module.device_types = device_types.iter().map(|d| d.to_string()).collect();
        (name.to_string(), cfg)
    }

    /// An empty runtime_os resolves to the documented default, in exactly one place.
    #[test]
    fn empty_runtime_os_resolves_to_the_default() {
        assert_eq!(effective_runtime_os(""), DEFAULT_RUNTIME_OS);
        assert_eq!(effective_runtime_os("OpenHarmony"), "OpenHarmony");
        assert_eq!(effective_runtime_os("HarmonyOS"), "HarmonyOS");
    }

    /// An atomic service cannot be built here, under either runtimeOS.
    #[test]
    fn atomic_service_fails_the_combination() {
        for runtime in ["", "OpenHarmony", "HarmonyOS"] {
            let mut app = AppConfig::default_for("x");
            app.app.bundle_type = "atomicService".to_string();
            app.app.runtime_os = runtime.to_string();
            let errors = validate_combination(&app.app, &[]);
            assert_eq!(errors.len(), 1, "runtime_os={runtime:?}");
            assert!(errors[0].contains("atomicService"));
            assert!(errors[0].contains("HarmonyOS SDK"));
        }
    }

    /// phone is legal for HarmonyOS and illegal for OpenHarmony: the enum follows runtimeOS.
    #[test]
    fn device_types_follow_the_runtime_os() {
        let modules = vec![module("entry", &["phone"])];

        let mut harmony = AppConfig::default_for("x");
        harmony.app.runtime_os = "HarmonyOS".to_string();
        assert!(validate_combination(&harmony.app, &modules).is_empty());

        let mut open_harmony = AppConfig::default_for("x");
        open_harmony.app.runtime_os = "OpenHarmony".to_string();
        let errors = validate_combination(&open_harmony.app, &modules);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("phone"));
        assert!(errors[0].contains("entry/hvolt.toml"));
    }

    /// A plain app with legal device types passes: the checker must not fire on healthy input.
    #[test]
    fn a_buildable_combination_has_no_errors() {
        let modules = vec![module("entry", &["default"])];
        let mut app = AppConfig::default_for("x");
        app.app.runtime_os = "OpenHarmony".to_string();
        assert!(validate_combination(&app.app, &modules).is_empty());
    }
}

#[cfg(test)]
mod runtime_predicate_tests {
    use super::{device_types_for_runtime, is_open_harmony};

    /// Both spellings of the shared-package type select the HSP build path, and a shared
    /// package's entry is declared relative to `src/main/` (`./Index.ets`), not to the source
    /// root an entry module uses (`./ets/Index.ets`).
    #[test]
    fn shared_type_is_recognized_in_both_spellings() {
        let mut info = super::ModuleConfig::default_entry().module;
        info.module_type = "shared".into();
        info.entry = "Index.ets".into();
        assert!(info.is_hsp());
        assert_eq!(info.shared_entry_path(), "src/main/Index.ets");
        info.module_type = "hsp".into();
        assert!(info.is_hsp());
        info.module_type = "har".into();
        assert!(!info.is_hsp());
        info.module_type = String::new();
        assert!(!info.is_hsp());
    }

    /// The comparison is case-insensitive, matching how DevEco writes the field.
    #[test]
    fn open_harmony_is_matched_case_insensitively() {
        assert!(is_open_harmony("OpenHarmony"));
        assert!(is_open_harmony("openharmony"));
        assert!(is_open_harmony("OPENHARMONY"));
        assert!(!is_open_harmony("HarmonyOS"));
        assert!(!is_open_harmony(""));
    }

    /// Unknown/empty values fall back to the HarmonyOS enum, as before.
    #[test]
    fn enum_follows_the_predicate() {
        assert_eq!(
            device_types_for_runtime("openharmony"),
            super::DEVICE_TYPES_OPENHARMONY
        );
        assert_eq!(device_types_for_runtime(""), super::DEVICE_TYPES_HARMONYOS);
        assert_eq!(
            device_types_for_runtime("HarmonyOS"),
            super::DEVICE_TYPES_HARMONYOS
        );
    }
}

#[cfg(test)]
mod product_tests {
    use super::AppConfig;

    /// A project with one variant: the release product overrides identity + signing + resources.
    const VARIANT_TOML: &str = r#"
default_product = "release"

[app]
bundle = "org.example.app"
name = "app"
version = "1.0.0"
version_code = 1000000
vendor = "example"
icon = "$media:base"
products = ["default", "release"]

[app.signing.default]
store_file = "signing/default.p12"
store_password = "plain"
key_alias = "debugKey"
key_password = "plain"
certpath = "signing/default.cer"
profile = "signing/default.p7b"

[products.release.app]
bundle = "org.example.app.release"
version_code = 2000000

[products.release.resources]
directories = ["res/base", "res/release"]

[products.release.signing]
store_file = "signing/release.p12"
"#;

    fn variant_config() -> AppConfig {
        toml::from_str(VARIANT_TOML).expect("parse variant hvolt.toml")
    }

    /// Fields the product leaves out keep the root value; only the six named fields vary.
    #[test]
    fn unwritten_fields_inherit_from_root() {
        let root = variant_config();
        let release = root.with_product("release").expect("release resolves");
        assert_eq!(release.app.bundle, "org.example.app.release");
        assert_eq!(release.app.version_code, 2000000);
        // Not overridden -> root values.
        assert_eq!(release.app.name, root.app.name);
        assert_eq!(release.app.version, root.app.version);
        assert_eq!(release.app.vendor, root.app.vendor);
        assert_eq!(release.app.icon, root.app.icon);
        // Project-level fields never vary by product.
        assert_eq!(release.app.sdk_version, root.app.sdk_version);
        assert_eq!(release.app.runtime_os, root.app.runtime_os);
        assert_eq!(release.app.members, root.app.members);
        assert_eq!(release.dependencies, root.dependencies);
    }

    /// The root config stays as written; resolving produces a new value.
    #[test]
    fn resolution_does_not_mutate_the_declared_config() {
        let root = variant_config();
        let _ = root.with_product("release").expect("release resolves");
        assert_eq!(root.app.bundle, "org.example.app");
        assert!(root.resolved.is_none());
    }

    /// A product signing table is partial: unwritten fields come from `[app.signing.default]`.
    #[test]
    fn signing_fields_inherit_from_the_default_config() {
        let release = variant_config()
            .with_product("release")
            .expect("release resolves");
        let signing = release
            .app
            .signing_for("release")
            .expect("release signing resolved");
        assert_eq!(signing.store_file, "signing/release.p12");
        assert_eq!(signing.store_password, "plain");
        assert_eq!(signing.certpath, "signing/default.cer");
        assert_eq!(signing.profile, "signing/default.p7b");
    }

    /// A product with no signing table of its own inherits the root default unchanged.
    #[test]
    fn product_without_signing_table_inherits_the_root_default() {
        let toml_text = r#"
[app]
bundle = "org.example.app"
name = "app"
version = "1.0.0"
products = ["default", "release"]

[app.signing.default]
store_file = "signing/default.p12"
store_password = "plain"
key_alias = "k"
key_password = "plain"
certpath = "signing/default.cer"
profile = "signing/default.p7b"

[products.release.app]
bundle = "org.example.app.release"
"#;
        let root: AppConfig = toml::from_str(toml_text).expect("parse");
        let release = root.with_product("release").expect("release resolves");
        let signing = release.app.signing_for("release").expect("signing");
        assert_eq!(signing.store_file, "signing/default.p12");
    }

    /// A partial product signing with nothing to inherit from fails by name, not at the keystore.
    #[test]
    fn incomplete_product_signing_without_a_base_is_rejected() {
        let toml_text = r#"
[app]
bundle = "org.example.app"
name = "app"
version = "1.0.0"
products = ["default", "release"]

[products.release.signing]
store_file = "signing/release.p12"
"#;
        let root: AppConfig = toml::from_str(toml_text).expect("parse");
        let error = root
            .with_product("release")
            .expect_err("incomplete signing must be rejected");
        assert!(error.contains("store_password"), "{error}");
        assert!(error.contains("products.release.signing"), "{error}");
    }

    /// The old shape — a bare name list in `[app] products` — still parses and resolves.
    #[test]
    fn legacy_name_list_still_parses() {
        let toml_text = r#"
[app]
bundle = "org.example.app"
name = "app"
version = "1.0.0"
products = ["default", "release"]
"#;
        let root: AppConfig = toml::from_str(toml_text).expect("parse the legacy list");
        assert!(root.products.is_empty());
        assert_eq!(root.product_names(), vec!["default", "release"]);
        let release = root.with_product("release").expect("release resolves");
        assert_eq!(release.app.bundle, root.app.bundle);
        assert_eq!(release.resolved.expect("resolved").name, "release");
    }

    /// A product the config never declares is rejected with the names it does declare.
    #[test]
    fn unknown_product_names_the_available_ones() {
        let error = variant_config()
            .with_product("typo")
            .expect_err("unknown product must not resolve");
        assert!(error.contains("typo"), "{error}");
        assert!(error.contains("available products"), "{error}");
        assert!(error.contains("default"), "{error}");
        assert!(error.contains("release"), "{error}");
    }

    /// `default_product` decides which product a build selects without `--product`.
    #[test]
    fn default_product_is_the_configured_one() {
        assert_eq!(variant_config().default_product_name(), "release");
        let mut plain = variant_config();
        plain.default_product = None;
        assert_eq!(plain.default_product_name(), "default");
        plain.default_product = Some("  ".into());
        assert_eq!(plain.default_product_name(), "default");
    }

    /// The overlay order is the declaration order; later directories win at staging time.
    #[test]
    fn resource_directories_keep_their_declaration_order() {
        let release = variant_config()
            .with_product("release")
            .expect("release resolves");
        let resolved = release.resolved.expect("resolved");
        assert_eq!(resolved.resource_directories, ["res/base", "res/release"]);
        // A product that declares none overlays nothing.
        let default = variant_config()
            .with_product("default")
            .expect("default resolves");
        assert!(default
            .resolved
            .expect("resolved")
            .resource_directories
            .is_empty());
    }

    /// A config survives a serializer round trip: the writer (`hvolt migrate`) and the reader
    /// agree, including the product tables and the root-level `default_product`.
    #[test]
    fn config_round_trips_through_toml() {
        let mut original = AppConfig::default_for("roundtrip");
        original.default_product = Some("release".into());
        original.products.insert(
            "release".into(),
            toml::from_str(
                r#"
[app]
bundle = "com.example.roundtrip.release"

[resources]
directories = ["res/release"]
"#,
            )
            .expect("parse product fixture"),
        );
        let text = toml::to_string(&original).expect("serialize hvolt.toml");
        assert!(text.contains("default_product"), "{text}");
        let parsed: AppConfig = toml::from_str(&text).expect("parse hvolt.toml");
        assert_eq!(parsed, original);
    }
}

#[cfg(test)]
mod init_defaults_tests {
    use super::*;

    /// `hvolt init` writes a real compatible pin, not an empty string that later reads as API 0.
    /// The pin is the installed SDK's platform version: the project it generates is compiled by
    /// the SDK on this machine, so the value follows `hvolt sdk use` rather than a literal.
    #[test]
    fn default_for_pins_compatible_to_sdk_version() {
        let Some(sdk) = crate::sdk::manage::installed_platform_version() else {
            println!("skip: no installed SDK");
            return;
        };
        let cfg = AppConfig::default_for("demo");
        assert_eq!(cfg.app.compatible_sdk_version, cfg.app.sdk_version);
        assert_eq!(cfg.app.compatible_sdk_version, sdk);
        let text = toml::to_string(&cfg).expect("serialize hvolt.toml");
        assert!(
            text.contains(&format!("compatible_sdk_version = \"{sdk}\"")),
            "{text}"
        );
        assert!(!text.contains("compatible_sdk_version = \"\""), "{text}");
    }

    /// The documented "empty = same as sdk_version" spelling still works at the read boundary.
    #[test]
    fn explicit_empty_compatible_resolves_to_sdk_version() {
        let root = std::env::temp_dir().join(format!("hvolt-compatible-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("hvolt.toml");
        std::fs::write(
            &path,
            r#"[app]
bundle = "com.example.empty"
name = "empty"
version = "1.0.0"
sdk_version = "26.0.0"
compatible_sdk_version = ""
"#,
        )
        .unwrap();
        let cfg = AppConfig::from_file(&path).expect("parse hvolt.toml");
        assert_eq!(cfg.app.compatible_sdk_version, "26.0.0");
        assert_eq!(cfg.app.compatible_api_level(), Some(26));
        let text = toml::to_string(&cfg).expect("serialize hvolt.toml");
        assert!(!text.contains("compatible_sdk_version = \"\""), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod compiler_api_version_tests {
    use super::*;

    fn app(compatible: &str, compile: &str) -> AppFields {
        toml::from_str(&format!(
            "bundle = \"x\"\nname = \"y\"\nversion = \"1.0.0\"\ncompatible_sdk_version = \"{compatible}\"\ncompile_sdk_version = \"{compile}\"\n"
        ))
        .expect("AppFields parses")
    }

    /// User ruling 2026-12-04: hvolt tracks API26+ only; the compiler targets the compile pin's
    /// plain level floored at 26 -- not the compatible pin, not the encoded manifest value.
    /// The fixture pins compatible `5.0.5(17)` / compile `26.0.0` / target `6.0.0(20)`: es2abc
    /// gets 26 (non-default instruction family, all three gates open, bc 24.0.0.0).
    #[test]
    fn compiler_target_is_the_compile_level_floored_at_26() {
        let mut a = app("5.0.5(17)", "26.0.0");
        a.target_sdk_version = "6.0.0(20)".into();
        assert_eq!(a.compiler_target_api_version(), 26);
        // The encoded manifest value stays separate (module.json targetAPIVersion).
        assert_eq!(a.target_api_version(), 60000020);
        // A compile pin below the supported floor keeps compatibility but compiles at 26.
        assert_eq!(
            app("5.0.5(17)", "6.0.0(20)").compiler_target_api_version(),
            26
        );
        // A bare compile pin names its level by the major.
        assert_eq!(app("", "26.0.0").compiler_target_api_version(), 26);
        // Fallback: no compile level -> 26.
        assert_eq!(app("", "").compiler_target_api_version(), 26);
        // A compile pin above the floor passes through.
        assert_eq!(app("", "27.0.0").compiler_target_api_version(), 27);
    }

    /// The readings below are the installed SDK's answers, printed by its own compiler
    /// (`es2abc --target-bc-version`, SDK 26.0.0.38 measured 2026-12-12): API17 [12,0,6,0],
    /// API26 [24,0,0,0], API12 sub-version-sensitive. They pin the reading path, not a table —
    /// an SDK that changes a level's answer changes them, and that is the intended behaviour.
    #[test]
    fn bc_version_reads_the_installed_sdk() {
        if crate::sdk::manage::installed_platform_version().is_none() {
            println!("skip: no installed SDK");
            return;
        }
        let bc = |api: u32, sub: &str| bc_version_for_api(api, sub).expect("the SDK answers");
        assert_eq!(bc(17, "beta1"), [12, 0, 6, 0]);
        assert_eq!(bc(26, "beta1"), [24, 0, 0, 0]);
        assert_eq!(bc(20, "beta1"), [13, 0, 1, 0]);
        assert_eq!(bc(24, "beta1"), [24, 0, 0, 0]);
        assert_eq!(bc(0, "beta1"), [24, 0, 0, 0]);
        assert_eq!(bc(11, "beta1"), [11, 0, 2, 0]);
        assert_eq!(bc(9, "beta1"), [9, 0, 0, 0]);
        // API12 is sub-version-sensitive: beta1/beta2 -> 12.0.2.0, release -> 12.0.6.0.
        assert_eq!(bc(12, "beta1"), [12, 0, 2, 0]);
        assert_eq!(bc(12, "beta2"), [12, 0, 2, 0]);
        assert_eq!(bc(12, "release"), [12, 0, 6, 0]);
    }

    #[test]
    fn compiler_bc_version_follows_the_compile_pin() {
        if crate::sdk::manage::installed_platform_version().is_none() {
            println!("skip: no installed SDK");
            return;
        }
        assert_eq!(
            app("5.0.5(17)", "26.0.0")
                .compiler_bc_version()
                .expect("the SDK answers"),
            [24, 0, 0, 0]
        );
        assert_eq!(
            app("26.0.0", "26.0.0")
                .compiler_bc_version()
                .expect("the SDK answers"),
            [24, 0, 0, 0]
        );
        // A pre-26 compile pin is floored to 26 -> bc 24.0.0.0 as well.
        assert_eq!(
            app("5.0.5(17)", "6.0.0(20)")
                .compiler_bc_version()
                .expect("the SDK answers"),
            [24, 0, 0, 0]
        );
    }
}

#[cfg(test)]
mod native_options_tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Doc {
        native: NativeOptions,
    }

    fn parse(toml_text: &str) -> NativeOptions {
        toml::from_str::<Doc>(toml_text)
            .expect("parse [native]")
            .native
    }

    #[test]
    fn minimal_direct_target_keeps_the_declared_fields() {
        let options = parse(
            r#"
[native]
sources = ["cpp/napi_init.cpp", "cpp/src"]
include_dirs = ["cpp", "cpp/include"]
libs = ["ace_napi.z", "hilog_ndk.z"]
cxx_std = "c++17"
flags = ["-fvisibility=hidden"]
cflags = ["-std=c11"]
cxxflags = ["-fno-exceptions"]
defines = ["FOO=1"]
abi = ["arm64-v8a"]
stl = "c++_shared"
strip = true
lib_dirs = ["prebuilt/lib"]
prebuilt = ["prebuilt/libfoo.a"]
"#,
        );
        assert_eq!(options.target_name("mylib"), "mylib");
        assert_eq!(options.sources, vec!["cpp/napi_init.cpp", "cpp/src"]);
        assert_eq!(options.include_dirs, vec!["cpp", "cpp/include"]);
        assert_eq!(options.libs.len(), 2);
        assert_eq!(options.cxx_std_or_default(), "c++17");
        assert_eq!(options.abis(), vec!["arm64-v8a"]);
        assert_eq!(options.stl_or_default(), "c++_shared");
        assert!(options.strip_or_default());
        assert!(options.uses_shared_stl());
        options.validate("mylib", "test").expect("valid");
    }

    #[test]
    fn omitted_fields_take_the_reference_defaults() {
        let options = parse(
            r#"
[native]
sources = ["napi_init.cpp"]
"#,
        );
        assert_eq!(options.target_name("entry"), "entry");
        assert_eq!(options.abis(), vec!["arm64-v8a"]);
        assert_eq!(options.cxx_std_or_default(), "c++17");
        assert_eq!(options.stl_or_default(), "c++_shared");
        assert!(options.strip_or_default());
        options.validate("entry", "test").expect("valid");
    }

    #[test]
    fn cmake_and_direct_fields_are_mutually_exclusive() {
        let options = parse(
            r#"
[native]
cmake = "CMakeLists.txt"
sources = ["napi_init.cpp"]
"#,
        );
        let err = options.validate("entry", "test").unwrap_err();
        assert!(err.contains("cannot be combined"), "{err}");
    }

    #[test]
    fn cmake_alone_is_valid_and_needs_no_sources() {
        let options = parse(
            r#"
[native]
cmake = "cpp/CMakeLists.txt"
"#,
        );
        assert!(options.is_cmake());
        options.validate("entry", "test").expect("valid");
    }

    #[test]
    fn direct_mode_requires_sources_or_cmake() {
        let options = parse(
            r#"
[native]
libs = ["z"]
"#,
        );
        let err = options.validate("entry", "test").unwrap_err();
        assert!(err.contains("needs `sources`"), "{err}");
    }

    #[test]
    fn target_name_must_not_carry_the_lib_prefix_or_a_path() {
        let options = parse(
            r#"
[native]
name = "libfoo"
sources = ["napi_init.cpp"]
"#,
        );
        let err = options.validate("foo", "test").unwrap_err();
        assert!(err.contains("bare name"), "{err}");

        let options = parse(
            r#"
[native]
name = "a/b"
sources = ["napi_init.cpp"]
"#,
        );
        assert!(options.validate("foo", "test").is_err());
    }

    #[test]
    fn stl_and_abi_values_are_checked() {
        let options = parse(
            r#"
[native]
sources = ["napi_init.cpp"]
stl = "shared"
"#,
        );
        let err = options.validate("entry", "test").unwrap_err();
        assert!(err.contains("c++_shared"), "{err}");

        let options = parse(
            r#"
[native]
sources = ["napi_init.cpp"]
abi = ["mips"]
"#,
        );
        let err = options.validate("entry", "test").unwrap_err();
        assert!(err.contains("unknown ABI"), "{err}");
    }
}
