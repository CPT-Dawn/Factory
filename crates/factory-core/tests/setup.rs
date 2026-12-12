use factory_core::setup::setup_command;

#[test]
fn a_worktree_with_a_bun_lock_installs_frozen_when_its_repo_names_no_setup() {
    assert_eq!(
        setup_command(None, true).as_deref(),
        Some("bun install --frozen-lockfile")
    );
}

#[test]
fn a_worktree_without_a_bun_lock_or_a_configured_setup_has_none() {
    assert_eq!(setup_command(None, false), None);
}

#[test]
fn a_repos_configured_setup_wins_over_bun() {
    for bun_lock in [true, false] {
        assert_eq!(
            setup_command(Some("make deps"), bun_lock).as_deref(),
            Some("make deps")
        );
    }
}

#[test]
fn an_empty_configured_setup_turns_setup_off() {
    assert_eq!(setup_command(Some(""), true), None);
    assert_eq!(setup_command(Some("  "), true), None);
}
