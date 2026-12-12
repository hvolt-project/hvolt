// device: the hdc wire protocol, its transports, and the device-facing commands.

pub(crate) mod app_bm;
pub(crate) mod app_install;
pub(crate) mod app_lifecycle;
pub(crate) mod appinfo;
pub(crate) mod bugreport;
pub(crate) mod capture;
pub(crate) mod devicedebug;
pub(crate) mod devtools;
pub(crate) mod diag;
pub(crate) mod doc_tools;
pub(crate) mod fault;
pub(crate) mod file;
pub(crate) mod file_dir;
pub(crate) mod hdc_proto;
pub(crate) mod info;
pub(crate) mod jdwp;
pub(crate) mod keygen;
pub(crate) mod log;
pub(crate) mod lz4;
pub(crate) mod media_ls;
pub(crate) mod media_ops;
pub(crate) mod perf;
pub(crate) mod perf_hiperf;
pub(crate) mod perf_hlist;
pub(crate) mod perf_sp;
pub(crate) mod power;
pub(crate) mod process;
pub(crate) mod registry;
pub(crate) mod shell;
pub(crate) mod stream;
pub(crate) mod subserver;
pub(crate) mod target;
pub(crate) mod tcp;
pub(crate) mod trace;
pub(crate) mod ui;
pub(crate) mod ui_assert;
pub(crate) mod uinput;
#[cfg(feature = "usb")]
pub(crate) mod usb;
pub(crate) mod wukong;

#[cfg(test)]
mod app_aa_tests;
#[cfg(test)]
mod app_bm_tests;
#[cfg(test)]
mod app_install_tests;
#[cfg(test)]
mod app_lifecycle_tests;
#[cfg(test)]
mod appinfo_tests;
#[cfg(test)]
mod bugreport_tests;
#[cfg(test)]
mod capture_tests;
#[cfg(test)]
mod cem_tests;
#[cfg(test)]
mod devicedebug_tests;
#[cfg(test)]
mod diag_tests;
#[cfg(test)]
mod doc_tools_tests;
#[cfg(test)]
mod fake_daemon;
#[cfg(test)]
mod file_dir_tests;
#[cfg(test)]
mod info_sections_tests;
#[cfg(test)]
mod infoproc_tests;
#[cfg(test)]
mod jdwp_tests;
#[cfg(test)]
mod keygen_tests;
#[cfg(test)]
mod logfault_tests;
#[cfg(test)]
mod media_ls_tests;
#[cfg(test)]
mod media_ops_tests;
#[cfg(test)]
mod perf_hiperf_tests;
#[cfg(test)]
mod perf_hlist_tests;
#[cfg(test)]
mod perf_sp_tests;
#[cfg(test)]
mod perf_tests;
#[cfg(test)]
mod ui_assert_tests;
#[cfg(test)]
mod uinput_tests;
#[cfg(test)]
mod uitrace_tests;
#[cfg(test)]
mod wire_tests;
#[cfg(test)]
mod wukong_tests;
