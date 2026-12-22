use factory_core::git_env::REPO_LOCATION;

/// A hook's repository location goes; its command-line config (`git -c`, as GIT_CONFIG_COUNT
/// and its keys) stays, since a checkout may need its `safe.directory`; so do the variables
/// that change how git reads the objects it finds.
#[test]
fn a_hooks_repo_location_goes_and_its_config_stays() {
    for (name, goes) in [
        ("GIT_DIR", true),
        ("GIT_WORK_TREE", true),
        ("GIT_INDEX_FILE", true),
        ("GIT_COMMON_DIR", true),
        ("GIT_OBJECT_DIRECTORY", true),
        ("GIT_PREFIX", true),
        ("GIT_CONFIG_COUNT", false),
        ("GIT_CONFIG_KEY_0", false),
        ("GIT_CONFIG_VALUE_0", false),
        ("GIT_CONFIG_PARAMETERS", false),
        ("GIT_NO_REPLACE_OBJECTS", false),
        ("GIT_REPLACE_REF_BASE", false),
        ("PATH", false),
    ] {
        assert_eq!(REPO_LOCATION.contains(&name), goes, "{name}");
    }
}
