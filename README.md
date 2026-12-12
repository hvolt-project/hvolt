# hvolt

**All-in-one HarmonyOS development in a modern flavor.**

hvolt is a HarmonyOS build tool written in Rust, with the whole toolchain inside one binary. It compiles ArkTS to .abc bytecode itself through its own AIM intermediate layer, separating source syntax from bytecode generation instead of wrapping DevEco Studio or hvigor. Projects are described and organized by plain-text hvolt.toml files, and build, sign, deploy and test the same way on any platform Rust runs on.

## Install

Through npm, which needs Node.js 18+ on the machine:

```bash
npm install -g @hvolt/cli
```

As a prebuilt binary — macOS arm64 and Linux x86-64 / aarch64:

```sh
curl -fsSL https://raw.githubusercontent.com/hvolt-project/hvolt/main/install.sh | sh
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/hvolt-project/hvolt/main/install.ps1 | iex
```

The scripts fetch the release archive for the current platform, verify it against the release's
`SHA256SUMS.txt`, and install `hvolt` into `~/.local/bin` (`%LOCALAPPDATA%\hvolt\bin` on
Windows); `HVOLT_PREFIX` / `-Prefix` changes the directory, `HVOLT_VERSION` / `-Version` pins a
version.

From source:

```bash
cargo install --path .      # Rust 1.85+
```

Archives are also published as release assets (`hvolt-<version>-<platform>.tar.gz|.zip`).

## Five minutes

```bash
hvolt init my-app
cd my-app

hvolt sdk download 26.0.0.38     # or: hvolt sdk set /path/to/an/existing/sdk
hvolt build                      # compile and pack; signed when [app.signing] is set
hvolt sign --local               # development boards and emulators
hvolt push                       # install; `hvolt run` builds, signs, installs and launches
```

`hvolt doctor` reports what it detects and what is missing.

## What it covers

**Project.** `init` writes a buildable project. `migrate` brings a project created in DevEco Studio
into this layout, carrying over the `hvolt.toml`, sources and resources it cannot derive. `dep` and
`deps` place registry packages that are already on disk into `deps/` and `vendor/`.

**Build and package.** `build` compiles, packs and signs in one pass; with `--json` it answers with
the artifact bytes, its sha256, and the record and unit counts. `pack` exposes the packing and
unpacking surface, `check` is the package-side gate (duplicate files, oversized files, per-suffix
totals, and C/C++ formatting with `--fmt`), and `clean` removes build output.

**Sign and identity.** `sign` generates signing materials and configures the project, or signs a
single package file with your own p12, certificate and profile. `agc` manages AppGallery Connect
certificates and device registration.

**Device.** `device` is the device surface: connection, system information, process table,
screenshot, performance series, media library, diagnostic archives, app lifecycle, monkey suites,
the UI tree, traces, shell, file transfer and logs. `push`, `run`, `start` and `uninstall` cover
installing and launching.

**Test and analysis.** `test` runs the suites declared under `[test]`: assertions, UI input and
monkey. `analyze` reads one artifact back — trace, perf, diagnostics, package, ABC or ELF — and
prints what it contains. `parse-report` lists the `.ets` files the component parser rejects.

**Environment.** `doctor` checks SDK, tools, device, auth and project consistency. `sdk` lists,
downloads, imports and switches SDK versions. `config` reads and writes the global keys. `skill`
prints the documents embedded in the binary: usage, clean-code and the device flow.

Every command accepts `--json`: a machine payload where it has one, the empty contract envelope
where it does not, and the same envelope on every failure.

## Project layout

```
my-app/
├── hvolt.toml              # application: bundle, version, members, dependencies
├── src/                    # a module
│   ├── hvolt.toml          # module: entry ability, routes, device types
│   ├── EntryAbility.ets
│   └── pages/Index.ets
├── resources/base/         # element/{string,color,float}.json and media/
└── mylib/                  # optional native module
    ├── hvolt.toml          # name, type = "native", types, version
    ├── CMakeLists.txt
    ├── napi_init.cpp
    └── Index.d.ts
```

`build/` is generated output.

### Application config (`hvolt.toml`)

```toml
[app]
bundle = "com.example.app"
name = "my-app"
version = "1.0.0"
vendor = "example"
icon = "$media:layered_image"
sdk_version = "26.0.0"
compile_sdk_version = "26.0.0"
members = ["src"]                  # module directories

[app.signing]                      # optional
store_file = "signing/debug/debug.p12"
store_password = "..."
key_alias = "debugKey"
key_password = "..."
certpath = "signing/debug/debug.cer"
profile = "signing/debug/debug.p7b"
sign_alg = "SHA256withECDSA"

[dependencies]
# libhello = { path = "mylib", version = "1.0.0" }   # type = "native" → C++/NAPI module
```

### Module config (`src/hvolt.toml`)

```toml
[module]
name = "src"
routes = ["pages/Index.ets"]
entry = "EntryAbility.ets"
device_types = ["phone", "tablet", "2in1", "car"]
```

### Native modules

A native module is a directory with its own `hvolt.toml` (`type = "native"`), a `CMakeLists.txt`,
C++ sources and an `Index.d.ts`. It is declared in `[dependencies]`, and its `name` fixes the
artifact: `name = "hello"` produces `libhello.so`.

The runtime strips the first three characters of an imported `.so` name, assuming a `lib` prefix:
`import 'libhello.so'` resolves to `hello`, and `import 'hello.so'` would resolve to `lo`. The
ArkTS `import` therefore says `lib<name>.so`, the CMake target says `<name>`, and `nm_modname`
says `<name>`.

## Requirements

| Dependency | Version | Notes |
|---|---|---|
| Rust | 1.85+ | for `cargo install` |
| HarmonyOS SDK | 26.x recommended | `hvolt sdk download <version>`; versions below 26 are flagged as deprecated |
| Node.js | 18+ | for the npm package; the release archives run without it |

## Signing

`hvolt sign --local` signs with OpenHarmony's public test certificate chain, fetched from the
OpenHarmony repository (Apache-2.0) and pinned by SHA-256. Development boards, emulators and
source-built ROMs trust that identity; a retail device needs a certificate and provisioning profile
issued to a Huawei developer account.

Remote signing through AppGallery Connect — `hvolt sign` without `--local`, and `hvolt agc` —
runs against a backend that settles the terms of the Huawei developer services it authenticates
against, so its source stays outside this repository. Release binaries carry it, built from an
overlay that reaches the release runner as a repository secret; a build from a clone reports the
backend as absent instead of failing silently.

## Development

```bash
git clone https://github.com/hvolt-project/hvolt.git
cd hvolt
cargo build
cargo test
```

Three checks gate every change:

```bash
cargo fmt --all --check                      # empty output
cargo clippy --all-targets -- -D warnings    # "Finished"
cargo test                                   # all passing
```

[CONTRIBUTING.md](CONTRIBUTING.md) covers what a pull request must pass and what cannot be merged;
`hvolt skill show clean-code` holds the full style rules.

## Project status

`26.0.0-10` — usable end to end for building, signing, deploying, device tooling and artifact
analysis, and still pre-1.0: the CLI surface can change between minor versions. hvolt is an
independent community project, not affiliated with or endorsed by Huawei; "HarmonyOS" and "Huawei"
are trademarks of Huawei Technologies, used here to describe compatibility.

## Contributing

Bug reports and pull requests are welcome. Report vulnerabilities privately as described in
[SECURITY.md](SECURITY.md); release notes live in [CHANGELOG.md](CHANGELOG.md) and the release
procedure in [RELEASING.md](RELEASING.md). By participating you agree to the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Acknowledgements

Built in pair-programming sessions with the **deepseek-flash** model (DeepSeek): a claim about how
something behaves comes with the measurement behind it, and a wrong assumption gets settled by
running the code.

## License

GPL-3.0-or-later — see [LICENSE](LICENSE). Third-party components and the origin of fetched
artifacts are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).