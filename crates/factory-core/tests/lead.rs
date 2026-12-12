//! A lead's state, folded from what herdr says, its report and its waits.

use std::time::Duration;

use factory_core::exit::Exit;
use factory_core::lead::{
    AgentStatus, LEADS_SLICE, LeadFacts, LeadState, PROMPT_BUDGET, branch, brief, brief_of,
    claude_args, draft_of, is_final_report, lead_name, next_stamp, peak_mb, prompt, scope_command,
    scope_stamp, scope_unit, setup_command, setup_note, slug, spawn_longest, spec_ref,
};
use factory_core::wait::{Wait, WaitOn, Waits};

fn state(agent: Option<&str>, reported: bool, waiting_on: Option<&str>) -> LeadState {
    LeadState::of(LeadFacts {
        agent: agent.map(AgentStatus::parse),
        reported,
        waiting_on,
    })
}

#[test]
fn a_prompt_outranks_the_report_which_outranks_the_wait() {
    let b = Some("lead-b");
    let cases = [
        // agent, reported, waiting on, state
        (Some("working"), false, None, "working"),
        (Some("unknown"), false, None, "working"),
        (Some("thinking"), false, None, "working"),
        (Some("blocked"), false, None, "blocked"),
        (Some("idle"), false, None, "asking"),
        (Some("done"), false, None, "asking"),
        (Some("idle"), true, None, "finished"),
        (Some("done"), true, None, "finished"),
        (Some("blocked"), true, None, "blocked"),
        (Some("working"), true, None, "working"),
        (None, true, None, "finished"),
        (None, false, None, "dead"),
        (None, false, b, "dead"),
        (Some("working"), false, b, "waiting: lead-b"),
        (Some("idle"), false, b, "waiting: lead-b"),
        (Some("blocked"), false, b, "blocked"),
    ];
    for (agent, reported, waiting_on, expected) in cases {
        assert_eq!(
            state(agent, reported, waiting_on).to_string(),
            expected,
            "{agent:?} reported={reported} waiting_on={waiting_on:?}"
        );
    }
}

#[test]
fn a_wait_answers_ok_only_on_finished_and_never_while_the_lead_works() {
    let cases = [
        (LeadState::Working, None),
        (LeadState::Waiting("lead-b".to_owned()), None),
        (LeadState::Finished, Some(Exit::Ok)),
        (LeadState::Blocked, Some(Exit::NeedsAttention)),
        (LeadState::Asking, Some(Exit::NeedsAttention)),
        (LeadState::Dead, Some(Exit::NeedsAttention)),
    ];
    for (state, exit) in cases {
        assert_eq!(state.wait_exit(), exit, "{state:?}");
        assert_eq!(
            state.shows_screen(),
            matches!(state, LeadState::Blocked | LeadState::Asking),
            "{state:?}"
        );
    }
}

#[test]
fn a_lead_is_named_by_its_slug_or_its_agent_name() {
    assert_eq!(lead_name("cart"), Ok("lead-cart".to_owned()));
    assert_eq!(lead_name("lead-cart-2"), Ok("lead-cart-2".to_owned()));
    assert_eq!(slug("lead-cart"), "cart");
    for bad in [
        "",
        "lead-",
        "Cart",
        "2cart",
        "cart_x",
        "a/b",
        &"x".repeat(28),
    ] {
        assert!(lead_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_pane_waits_on_what_it_registered_until_the_wait_clears() {
    let mut waits = Waits::default();
    let first = waits.register(Wait {
        waiter: Some("w1:p1".to_owned()),
        on: WaitOn::Lead("lead-b".to_owned()),
    });
    let second = waits.register(Wait {
        waiter: Some("w1:p1".to_owned()),
        on: WaitOn::Lead("lead-c".to_owned()),
    });
    waits.register(Wait {
        waiter: None,
        on: WaitOn::Lead("lead-d".to_owned()),
    });

    assert_eq!(
        waits
            .waiting_on("w1:p1")
            .map(ToString::to_string)
            .as_deref(),
        Some("lead-b")
    );
    assert_eq!(waits.waiting_on("w2:p1"), None);
    waits.clear(first);
    assert_eq!(
        waits
            .waiting_on("w1:p1")
            .map(ToString::to_string)
            .as_deref(),
        Some("lead-c")
    );
    waits.clear(second);
    assert_eq!(waits.waiting_on("w1:p1"), None);
}

#[test]
fn a_pane_waiting_on_a_review_shows_it_by_its_label() {
    let mut waits = Waits::default();
    waits.register(Wait {
        waiter: Some("w1:p1".to_owned()),
        on: WaitOn::Review("t9-r1".to_owned()),
    });

    assert_eq!(
        waits
            .waiting_on("w1:p1")
            .map(ToString::to_string)
            .as_deref(),
        Some("review t9-r1")
    );
}

#[test]
fn a_leads_branch_is_factory_slash_its_slug() {
    assert_eq!(branch("cart"), "factory/cart");
}

#[test]
fn the_lead_brief_names_its_branches_and_its_report() {
    let text = brief("cart", "factory/cart", "$HOME/leads/Shop/cart.md", false);

    assert_eq!(
        text,
        "Integration branch: factory/cart, already checked out here. \
         Name each ticket's branch factory/cart-t<its issue number>, such as factory/cart-t12. \
         You run unattended: wherever a skill says to ask or confirm with the user, decide from \
         the spec and tickets yourself and list each such decision in your report. When everything \
         is finished, run devlab release (a finished lead must not hold a stack slot or a phone), \
         then write your final report to $HOME/leads/Shop/cart.md. Anything you write before then, \
         at a pause or a compaction, goes to $HOME/leads/Shop/cart.draft.md: a file at the report \
         path means finished."
    );
}

#[test]
fn an_attended_lead_brief_leaves_out_only_the_unattended_sentences() {
    let text = brief("cart", "factory/cart", "$HOME/leads/Shop/cart.md", true);

    assert_eq!(
        text,
        "Integration branch: factory/cart, already checked out here. \
         Name each ticket's branch factory/cart-t<its issue number>, such as factory/cart-t12. \
         When everything is finished, run devlab release (a finished lead must not hold a stack \
         slot or a phone), then write your final report to $HOME/leads/Shop/cart.md. Anything you \
         write before then, at a pause or a compaction, goes to $HOME/leads/Shop/cart.draft.md: a \
         file at the report path means finished."
    );
}

#[test]
fn the_typed_prompt_runs_the_skill_on_the_spec_and_points_at_the_brief() {
    assert_eq!(
        prompt("implement-spec", "#12", "$HOME/leads/Shop/cart.brief.md"),
        "/implement-spec #12. Read your brief before anything else: \
         $HOME/leads/Shop/cart.brief.md. It holds your branch, your report path and your limits."
    );
}

/// Claude Code takes typed input of about 800 characters or more as a paste, which runs no
/// slash command: the prompt stays well under that, however long the brief grows.
#[test]
fn the_typed_prompt_stays_under_the_paste_cutoff_with_a_long_brief_path() {
    let path = format!("$HOME/{}/cart.brief.md", "deep/".repeat(50));

    assert!(prompt("implement-spec", "#12", &path).len() < PROMPT_BUDGET);
    const { assert!(PROMPT_BUDGET <= 600) };
}

#[test]
fn a_leads_brief_sits_beside_its_report() {
    assert_eq!(
        brief_of("$HOME/leads/Shop/cart.md"),
        "$HOME/leads/Shop/cart.brief.md"
    );
}

#[test]
fn a_leads_draft_sits_beside_its_report() {
    assert_eq!(
        draft_of("$HOME/leads/Shop/cart.md"),
        "$HOME/leads/Shop/cart.draft.md"
    );
}

#[test]
fn a_report_whose_first_line_says_draft_is_no_final_report() {
    for draft in [
        "DRAFT\n",
        "# Draft: cart, halfway\n",
        "## draft — paused at t12\nmore",
        "  #DRAFT",
    ] {
        assert!(!is_final_report(draft), "{draft:?}");
    }
    for report in [
        "# Report\n",
        "# cart lead report\nDRAFT later",
        "# Drafted tickets\n",
        "",
    ] {
        assert!(is_final_report(report), "{report:?}");
    }
}

#[test]
fn claude_starts_on_the_model_and_effort_with_the_plugins_disabled() {
    let plugins = ["expo@market".to_owned(), "cloud@flare".to_owned()];

    let args = claude_args("opus", "medium", &plugins);

    assert_eq!(
        args,
        [
            "--model",
            "opus",
            "--effort",
            "medium",
            "--settings",
            r#"{"enabledPlugins":{"expo@market":false,"cloud@flare":false}}"#,
        ]
    );
}

#[test]
fn claude_gets_no_settings_when_no_plugin_is_disabled() {
    assert_eq!(
        claude_args("opus", "high", &[]),
        ["--model", "opus", "--effort", "high"]
    );
}

/// Every herdr call at its limit: the worktree, Claude's two minutes to come up, the trust
/// dialog's minute, the prompt's minute, then five stalled tries of the pause and a minute
/// each, a busy pane's 10 s of asking again, with its last refused call, and 10 s of connect and
/// answer on each of the 20 calls.
#[test]
fn a_spawns_longest_run_is_every_herdr_call_at_its_limit() {
    // 30 s of it put the pane's shell in the lead's scope: herdr's calls for the pane's pid and
    // for the line, then the wait for the scope.
    assert_eq!(
        spawn_longest(Duration::from_secs(2)),
        Duration::from_millis(1_370_300)
    );
}

#[test]
fn each_second_of_pause_adds_five_to_a_spawns_longest_run() {
    assert_eq!(
        spawn_longest(Duration::from_secs(30)) - spawn_longest(Duration::from_secs(2)),
        Duration::from_secs(5 * 28)
    );
}

#[test]
fn a_bare_issue_number_is_the_same_spec_as_its_hash_ref() {
    for (given, spec) in [
        ("83", "#83"),
        ("#83", "#83"),
        (
            "https://github.com/o/r/issues/83",
            "https://github.com/o/r/issues/83",
        ),
        ("o/r#83", "o/r#83"),
        ("docs/spec.md", "docs/spec.md"),
        ("", ""),
    ] {
        assert_eq!(spec_ref(given), spec, "{given}");
    }
}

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

#[test]
fn a_failed_setups_note_names_its_command_and_log() {
    let note = setup_note("bun install --frozen-lockfile", "/state/cart.setup.log");
    assert!(note.contains("`bun install --frozen-lockfile`"), "{note}");
    assert!(note.contains("/state/cart.setup.log"), "{note}");
    assert!(!note.contains('\n'), "one line: {note}");
}

#[test]
fn a_leads_scope_is_named_for_its_repo_slug_and_spawn() {
    assert_eq!(
        scope_unit("Factory", "cart", 1_765_000_000_123),
        "factory-lead-Factory-cart-1765000000123.scope"
    );
}

#[test]
fn a_repo_name_a_unit_name_cannot_hold_is_kept_to_the_characters_it_can() {
    assert_eq!(
        scope_unit("my repo/ü", "cart", 7),
        "factory-lead-my_repo__-cart-7.scope"
    );
}

#[test]
fn a_fresh_pane_execs_its_shell_into_the_leads_scope_under_the_leads_slice() {
    // No --collect: a scope that failed, as one systemd-oomd killed does, stays loaded, so its
    // result can still be read once its last process is gone (#227).
    assert_eq!(
        scope_command(
            "factory-lead-Factory-cart-7.scope",
            "/run/factory/holds/factory-lead-Factory-cart-7.scope"
        ),
        " command -v systemd-run >/dev/null && exec systemd-run --user --scope --quiet \
         --slice=factory-leads.slice --unit=factory-lead-Factory-cart-7.scope -- /bin/sh -c \
         'setsid -f timeout -s KILL 604800 /bin/sh -c \"[ -e \\\"\\$0\\\" ] && : > \\\"\\$0.up\\\"; \
         while [ -e \\\"\\$0\\\" ]; do sleep 1; done\" \"$0\" \
         </dev/null >/dev/null 2>&1; exec \"$1\"' \
         '/run/factory/holds/factory-lead-Factory-cart-7.scope' \"$SHELL\""
    );
    assert_eq!(LEADS_SLICE, "factory-leads.slice");
}

#[test]
fn a_hold_file_with_a_quote_in_its_path_is_quoted_for_the_shell() {
    let line = scope_command(
        "factory-lead-r-c-7.scope",
        "/run/it's/factory-lead-r-c-7.scope",
    );
    assert!(
        line.ends_with(" '/run/it'\\''s/factory-lead-r-c-7.scope' \"$SHELL\""),
        "{line}"
    );
}

#[test]
fn a_memory_peak_reads_in_whole_mb_rounded_up() {
    assert_eq!(peak_mb("1073741824\n"), Some(1024));
    assert_eq!(peak_mb("1073741825\n"), Some(1025));
    assert_eq!(peak_mb("1"), Some(1));
    assert_eq!(peak_mb("0"), Some(0));
    assert_eq!(peak_mb(""), None);
    assert_eq!(peak_mb("max"), None);
}

#[test]
fn each_scope_stamp_follows_the_clock_but_never_repeats_or_goes_back() {
    assert_eq!(next_stamp(5, 10), Some(10));
    // Two spawns in one millisecond, whatever their repos and slugs.
    assert_eq!(next_stamp(10, 10), Some(11));
    // A clock set back.
    assert_eq!(next_stamp(12, 10), Some(13));
    assert_eq!(next_stamp(0, 0), Some(1));
}

#[test]
fn no_stamp_follows_the_last_one_there_is() {
    assert_eq!(next_stamp(u64::MAX, 10), None);
    assert_eq!(next_stamp(u64::MAX - 1, 10), Some(u64::MAX));
}

#[test]
fn a_scope_units_stamp_reads_back_from_its_name() {
    assert_eq!(scope_stamp("factory-lead-a-b-c-17.scope"), Some(17));
    assert_eq!(scope_stamp(&scope_unit("my repo", "cart", 7)), Some(7));
    assert_eq!(scope_stamp("factory-lead-a-b.scope"), None);
    assert_eq!(scope_stamp("other-7.service"), None);
}
