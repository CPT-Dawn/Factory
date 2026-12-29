//! Gantry's own environment variables.

use std::ffi::OsString;

use gantry_core::name::old_variable;

/// Gantry's variable `name` (`GANTRY_STATE`), else the one of its old name (`FACTORY_STATE`). An
/// empty one counts as unset.
pub fn var(name: &str) -> Option<OsString> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    set(name).or_else(|| set(&old_variable(name)?))
}
