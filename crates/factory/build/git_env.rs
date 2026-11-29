//! The git variables that say where a repository is, which a git hook (the pre-push verify) hands
//! to every process it starts. The build script and the tests that check its build id share it.

use std::process::Command;

/// The variables that point git at a repository, a work tree or their parts: inherited from a
/// hook, they would make git take the crate's directory for the top of the work tree. The
/// configuration ones (`GIT_CONFIG_COUNT` and its keys, `GIT_CONFIG_PARAMETERS`) are not among
/// them, since a checkout may need their `safe.directory` to be read at all, nor are those that
/// change how git reads the objects it finds (`GIT_NO_REPLACE_OBJECTS`, `GIT_REPLACE_REF_BASE`).
pub const REPO_LOCATION: [&str; 10] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_GRAFT_FILE",
    "GIT_SHALLOW_FILE",
    "GIT_PREFIX",
];

/// `command` with none of the repository-location variables, so git finds the repository
/// from its working directory.
pub fn found_from_dir(command: &mut Command) -> &mut Command {
    for name in REPO_LOCATION {
        command.env_remove(name);
    }
    command
}
