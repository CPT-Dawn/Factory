//! What agy's own log says about its terminal sandbox (#29).

use gantry_core::agy::{self, Group, Sandbox};

/// What agy 1.5 logged at the start of a real `agy -p --sandbox` run.
const STARTED: &str =
    "I1123 09:37:00.811680 1 session.go:87] Print mode: enabling terminal sandbox for this session";

#[test]
fn a_log_that_says_the_sandbox_started_is_started() {
    for log in [
        format!("I1123 printmode.go:209] Print mode: starting\n{STARTED}\n"),
        "I1123 x.go:1] --sandbox: enabling terminal sandbox for this session".to_owned(),
    ] {
        assert_eq!(agy::sandbox(&log), Sandbox::Started, "{log}");
    }
}

#[test]
fn a_log_that_says_the_sandbox_is_unavailable_is_unavailable_whatever_else_it_says() {
    let cases = [
        (
            "W1123 sandbox.go:40] Terminal sandbox unavailable: unprivileged user namespaces are disabled (kernel.unprivileged_userns_clone = 0)",
            "unprivileged user namespaces are disabled (kernel.unprivileged_userns_clone = 0)",
        ),
        (
            "W1123 printmode.go:90] Print mode: --mode plan is unavailable (terminal sandbox unavailable), continuing in the default mode",
            "Print mode: --mode plan is unavailable (terminal sandbox unavailable), continuing in the default mode",
        ),
        (
            "warning: --mode plan is not available because the terminal sandbox is not available on this host; continuing in the default mode.",
            "warning: --mode plan is not available because the terminal sandbox is not available on this host; continuing in the default mode.",
        ),
    ];
    for (line, why) in cases {
        let log = format!("{STARTED}\n{line}\n");
        assert_eq!(
            agy::sandbox(&log),
            Sandbox::Unavailable(why.to_owned()),
            "{line}"
        );
    }
}

#[test]
fn a_log_with_no_sign_of_the_sandbox_is_unknown() {
    for log in [
        "",
        "I1123 printmode.go:209] Print mode: starting\n",
        "terminal sandbox",
    ] {
        assert_eq!(agy::sandbox(log), Sandbox::Unknown, "{log:?}");
    }
}

#[test]
fn a_gemini_flash_model_takes_no_effort_as_its_level_is_in_its_name() {
    for model in [
        "gemini-3.8-flash-high",
        "gemini-3.8-flash-low",
        "Gemini 3.8 Flash (High)",
    ] {
        assert!(!agy::takes_effort(model), "{model}");
    }
}

#[test]
fn neon_argon_and_agys_claude_take_an_effort() {
    for model in [
        "gemini-4-neon-high",
        "gemini-4-argon",
        "claude-opus-5-5-high",
        "Claude Sonnet 5.5 (Thinking)",
    ] {
        assert!(agy::takes_effort(model), "{model}");
    }
}

/// `agy models` as agy 1.5 printed it on 2026-12-04: a line of progress, then one tab-separated
/// row per model, its ID and its label.
const LISTING: &str = "Fetching available models...\n\
gemini-4-neon-high\tGemini 4 Neon (High)\n\
gemini-4-neon-low\tGemini 4 Neon (Low)\n\
gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
gemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n\
claude-sonnet-5-5-high\tClaude Sonnet 5.5 (High)\n";

#[test]
fn the_listing_is_each_rows_id_and_label_and_nothing_else() {
    let listed = agy::listed(LISTING);
    let ids: Vec<&str> = listed.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "gemini-4-neon-high",
            "gemini-4-neon-low",
            "gemini-4-hydrogen-high",
            "gemini-4-hydrogen-low",
            "claude-sonnet-5-5-high",
        ]
    );
    assert_eq!(listed[2].label, "Gemini 4 Hydrogen (High)");
    assert!(
        agy::listed("{\"status\": \"ERROR\"}\n").is_empty(),
        "no rows, no models"
    );
}

#[test]
fn agy_knows_a_model_it_lists_by_id_label_or_family() {
    let listed = agy::listed(LISTING);
    for model in [
        "gemini-4-neon-high",
        "Gemini 4 Hydrogen (Low)",
        "gemini-4-neon",
        "CLAUDE-SONNET-5-5-HIGH",
    ] {
        assert!(agy::knows(&listed, model), "{model}");
    }
    for model in [
        "gemini-3.8-flash-high",
        "gemini-4-ne",
        "gemini-4",
        "gemini",
        "gemini-4-argon-high",
        "",
    ] {
        assert!(!agy::knows(&listed, model), "{model}");
    }
}

#[test]
fn the_light_model_is_flash_if_listed_else_hydrogen_else_the_first_gemini_at_its_highest_level() {
    assert_eq!(light_of(LISTING).as_deref(), Some("gemini-4-hydrogen-high"));

    let with_flash = format!("{LISTING}gemini-3.8-flash-high\tGemini 3.8 Flash (High)\n");
    assert_eq!(
        light_of(&with_flash).as_deref(),
        Some("gemini-3.8-flash-high")
    );

    let only_low = "gemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n";
    assert_eq!(light_of(only_low).as_deref(), Some("gemini-4-hydrogen-low"));

    let carbon_only = "gemini-pro-orchestrator\tOrchestrator (Carbon)\n\
        gemini-4-carbon-low\tGemini 4 Carbon (Low)\n\
        gemini-4-carbon-high\tGemini 4 Carbon (High)\n";
    assert_eq!(
        light_of(carbon_only).as_deref(),
        Some("gemini-4-carbon-high"),
        "with no light family, the first Gemini model family agy lists"
    );

    let no_gemini = "claude-opus-5-5-high\tClaude Opus 5.5 (High)\n";
    assert_eq!(light_of(no_gemini), None);
}

/// The ID of the light model agy's `listing` gives a trivial review.
fn light_of(listing: &str) -> Option<String> {
    agy::light(&agy::listed(listing)).map(|model| model.id.clone())
}

#[test]
fn a_name_is_of_the_group_its_first_word_says() {
    for name in [
        "gemini-4-neon-high",
        "Gemini 4 Neon (High)",
        "gemini-3.8-flash",
        "Gemini Models",
        "  GEMINI 4 Argon",
    ] {
        assert_eq!(Group::of(name), Some(Group::Gemini), "{name}");
    }
    for name in [
        "claude-opus-5-5-high",
        "Claude Opus 5.5 (Thinking)",
        "Claude and GPT models",
    ] {
        assert_eq!(Group::of(name), Some(Group::Claude), "{name}");
    }
    for name in [
        "gpt-oss-120b-medium",
        "GPT-OSS 120B (Medium)",
        "geminix-1",
        "not-gemini-4-neon",
        "",
    ] {
        assert_eq!(Group::of(name), None, "{name}");
    }
}
