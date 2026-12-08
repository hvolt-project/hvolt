// lib: the hvolt crate as a library, so an embedder (the on-device IDE) can call
// the same command surface the CLI exposes without spawning a process.
//
// The binary in `main.rs` is a thin shim over [`main_entry`]; every module keeps
// its `crate::` paths because they now resolve inside this crate.
pub mod aim;
pub mod build;
pub mod cli;
pub mod device;
pub mod ffi;
pub mod project;
pub mod sdk;
pub mod sign;
pub mod support;
// hvolt's own grammar-driven parser front end. **Required**, not optional (2026-12-06 user
// ruling): rowan is the only reader left, so a build without `syntax` has no front end at all.
// `usb` and `typed-checker` both carry the feature; a configuration that still disables it is
// refused here with one message instead of 55 unresolved references across the build.
#[cfg(not(feature = "syntax"))]
compile_error!("the `syntax` feature is required: rowan is the only front end (2026-12-06 ruling)");
#[cfg(feature = "syntax")]
pub mod syntax;
pub mod translator;

/// The CLI entry point: signal conventions plus one dispatch call.
pub fn main_entry() {
    #[cfg(unix)]
    support::platform::reset_sigpipe();
    #[cfg(windows)]
    support::platform::install_pipe_quiet_exit();

    let args = support::cli::parse();
    if let Err(error) = cli::dispatch(args.command) {
        // The terminal render for the families that answer with the contract's `Error`: the
        // embedder receives the same verdict inside the envelope, so the process status and
        // the JSON can never disagree.
        eprintln!("✗ {error}");
        support::cli_exit(error.exit_code());
    }
}
