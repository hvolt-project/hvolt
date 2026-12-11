// sign: package signing — AGC chain, local test chain, and the in-process signer.

pub(crate) mod backend;
#[cfg_attr(not(feature = "agc-local"), allow(dead_code))]
pub(crate) mod config_patch;
pub(crate) mod elf_sign;
pub(crate) mod native_sign;
pub(crate) mod package;
pub(crate) mod sign_local;
#[cfg_attr(not(feature = "agc-local"), allow(dead_code))]
pub(crate) mod signing_materials;
