// device: the hdc wire protocol, its transports, and the device-facing commands.

pub(crate) mod app_lifecycle;
pub(crate) mod appinfo;
pub(crate) mod capture;
pub(crate) mod devtools;
pub(crate) mod diag;
pub(crate) mod fault;
pub(crate) mod file;
pub(crate) mod file_dir;
pub(crate) mod hdc_proto;
pub(crate) mod info;
pub(crate) mod log;
pub(crate) mod media_ls;
pub(crate) mod perf;
pub(crate) mod perf_hlist;
pub(crate) mod perf_sp;
pub(crate) mod process;
pub(crate) mod registry;
pub(crate) mod shell;
pub(crate) mod stream;
pub(crate) mod target;
pub(crate) mod trace;
pub(crate) mod ui;
#[cfg(feature = "usb")]
pub(crate) mod usb;

#[cfg(test)]
mod app_lifecycle_tests;
#[cfg(test)]
mod appinfo_tests;
#[cfg(test)]
mod capture_tests;
#[cfg(test)]
mod diag_tests;
#[cfg(test)]
mod fake_daemon;
#[cfg(test)]
mod file_dir_tests;
#[cfg(test)]
mod info_sections_tests;
#[cfg(test)]
mod infoproc_tests;
#[cfg(test)]
mod logfault_tests;
#[cfg(test)]
mod media_ls_tests;
#[cfg(test)]
mod perf_hlist_tests;
#[cfg(test)]
mod perf_sp_tests;
#[cfg(test)]
mod perf_tests;
#[cfg(test)]
mod uitrace_tests;
#[cfg(test)]
mod wire_tests;
