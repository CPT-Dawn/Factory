//! The names of before #387, when Gantry was called Factory: what a machine, a repo or an old log
//! may still hold is read under them.

/// The command's name.
pub const COMMAND: &str = "gantry";
/// The command's old name, which stays an alias of the binary while something calls it.
pub const OLD_COMMAND: &str = "factory";
/// What the names of Gantry's own environment variables start with.
const PREFIX: &str = "GANTRY_";
const OLD_PREFIX: &str = "FACTORY_";

/// Whether `program` is Gantry, by its name or its old one.
pub fn is_command(program: &str) -> bool {
    [COMMAND, OLD_COMMAND].contains(&program)
}

/// The old name of Gantry's variable `name`: `FACTORY_STATE` of `GANTRY_STATE`.
pub fn old_variable(name: &str) -> Option<String> {
    Some(format!("{OLD_PREFIX}{}", name.strip_prefix(PREFIX)?))
}
