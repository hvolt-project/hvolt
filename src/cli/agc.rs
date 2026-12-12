// AGC: `hvolt agc` subcommands — login, certificates, devices, account.
use crate::support::cli::AgcAction;

pub(crate) fn agc(action: AgcAction) {
    match action {
        crate::support::cli::AgcAction::Login {
            print_url,
            callback,
            wait,
        } => {
            // --print-url answers with one line of JSON and nothing else: the caller parses
            // this output, so a trailing "✓ Login successful." would break it.
            if print_url {
                match crate::sign::backend::login_port_and_url() {
                    Ok((port, url)) => {
                        println!("{{\"port\":{},\"url\":\"{}\"}}", port, url);
                        return;
                    }
                    Err(e) => {
                        crate::support::cli::fail("AGC.BACKEND", format!("Login failed: {e}"))
                    }
                }
            }
            let result = if let Some(cb) = callback {
                crate::sign::backend::login_with_callback(&cb)
            } else if let Some(port) = wait {
                crate::sign::backend::login_on_port(port)
            } else {
                crate::sign::backend::login()
            };
            match result {
                Ok(()) => println!("✓ Login successful."),
                Err(e) => crate::support::cli::fail("AGC.BACKEND", format!("Login failed: {e}")),
            }
        }
        crate::support::cli::AgcAction::Certs { action: None } => {
            agc_failed(crate::sign::backend::list_certs())
        }
        crate::support::cli::AgcAction::Certs {
            action: Some(crate::support::cli::CertAction::Delete { id, yes }),
        } => {
            if !yes {
                crate::support::cli::fail(
                    "CLI.USAGE",
                    format!(
                        "refusing to delete certificate {id} without --yes (server-side, irreversible) — confirm with: hvolt agc certs delete {id} --yes"
                    ),
                );
            }
            agc_failed(crate::sign::backend::delete_cert(&id))
        }
        crate::support::cli::AgcAction::Devices => agc_failed(crate::sign::backend::list_devices()),
        crate::support::cli::AgcAction::Device { action } => match action {
            crate::support::cli::AgcDeviceAction::Add { udid, name } => {
                agc_failed(crate::sign::backend::add_device(&udid, name.as_deref()))
            }
            crate::support::cli::AgcDeviceAction::Delete { id } => {
                agc_failed(crate::sign::backend::delete_device(&id))
            }
        },
        crate::support::cli::AgcAction::Whoami => agc_failed(crate::sign::backend::whoami()),
    }
}

/// Report an AGC command that this build cannot serve.
///
/// The backend is a compile-time choice (`agc-local`), so its absence is a precondition of this
/// build, and the embedded skill documents — the only documentation shipped inside the binary —
/// are the repair path.
fn agc_failed(r: Result<(), String>) {
    if let Err(e) = r {
        let error =
            crate::support::result::Error::new(agc_code(), e)
                .hint(crate::support::result::Hint::suggestion(
                "this build has no AppGallery Connect backend; the docs shipped with the binary \
                 are `hvolt skill show harmony-device-flow` (and `hvolt skill list`)",
            ));
        crate::support::cli::report_and_exit(error);
    }
}

/// The one code every AGC failure answers with.
fn agc_code() -> crate::support::result::Code {
    crate::support::result::Code::new("AGC.BACKEND")
        .unwrap_or_else(|_| crate::support::result::Code::internal())
}
