// support: cross-cutting infrastructure — config model, platform, HTTP, CLI surface, embedded docs.

pub(crate) mod cli;
pub(crate) mod config;
pub(crate) mod http;
pub(crate) mod lsp;
pub(crate) mod platform;
// Public where the siblings are crate-visible: the result contract is consumed by later batches
// before any command emits it, and external reachability is what keeps the API free of
// `dead_code` suppression.
pub mod result;
// The command contract surface — output shapes, the registry that connects them, and the JSON
// Schema renderer over both — is public: later batches and the registry tests consume it
// before any CLI wiring. `skill` stays crate-visible like its other siblings; its machine
// payloads get their production callers at the wiring batch.
pub mod registry;
#[cfg(test)]
mod registry_contract_tests;
pub mod registry_schema;
pub mod shapes;
pub(crate) mod skill;

/// Exit the CLI. Inside the embedder (`ohos`) the process is shared with a host
/// application, so the same "fatal" becomes a panic the FFI boundary catches and
/// reports as `code != 0`.
pub fn cli_exit(code: i32) -> ! {
    #[cfg(feature = "ohos")]
    {
        panic!("hvolt command failed with exit code {code}");
    }
    #[cfg(not(feature = "ohos"))]
    {
        std::process::exit(code)
    }
}
