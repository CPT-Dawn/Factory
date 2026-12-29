//! `gantry doctor`'s checks, as pure functions over what was read: a healthy machine is all ok,
//! and each test breaks one thing. The binary's tests (`doctor.rs` in the gantry crate) hold
//! each check on a temp home; these hold the shapes a check must tell apart.

#[cfg(test)]
mod doctor {
    use gantry_core::doctor::{
        Avd, Avds, Branch, Callers, Cli, Daemon, Doc, Done, Facts, Files, Level, OldCalls,
        PrivateList, Replies, Repo, Run, Skill, Used, Worktree, diagnose, is_due, newly_failed,
        quoted_paths,
    };
    use gantry_core::timestamp::Timestamp;
    use gantry_core::usage::{UsageWindow, WindowKind};

    const HOUR: i64 = 3_600_000;
    const DAY: i64 = 24 * HOUR;

    fn at(text: &str) -> i64 {
        Timestamp::parse(text).unwrap().unix_millis()
    }

    fn now() -> i64 {
        at("2026-12-22T06:00:00Z")
    }

    /// Every program and file is there, but those whose name says `gone`.
    struct Disk;

    impl Files for Disk {
        fn program(&self, name: &str) -> bool {
            !name.contains("gone")
        }
        fn exists(&self, path: &str) -> bool {
            !path.contains("gone")
        }
    }

    /// Makes one fact unreadable, for the reason it is given.
    type Break = fn(&mut Facts, String);

    fn cli(name: &str, commands: Vec<Cli>) -> Cli {
        Cli {
            name: name.to_owned(),
            commands,
        }
    }

    fn doc(name: &str, text: &str) -> Doc {
        Doc {
            name: name.to_owned(),
            text: text.to_owned(),
        }
    }

    fn skill(name: &str, text: &str) -> Skill {
        Skill {
            name: name.to_owned(),
            main: doc(&format!("skills/{name}/SKILL.md"), text),
            others: Vec::new(),
        }
    }

    const SETTINGS: &str = r#"{
        "modelSettings": {"claude-opus-5-6": {"effortLevel": "medium"}},
        "skillOverrides": {"built-in": "off"},
        "hooks": {
            "PreToolUse": [{"matcher": "Bash|Monitor|REPL|Edit|Write|NotebookEdit|Agent", "hooks": [
                {"type": "command", "command": "gantry hook pre-tool", "onFailure": "block"}]}],
            "PermissionRequest": [{"hooks": [{"type": "command", "command": "gantry hook permission-request"}]}],
            "PostToolUse": [{"hooks": [{"type": "command", "command": "gantry hook post-tool"}]}],
            "SubagentStop": [{"hooks": [{"type": "command", "command": "gantry hook subagent-stop"}]}],
            "StopFailure": [{"hooks": [{"type": "command", "command": "gantry hook stop-failure"}]}],
            "SessionStart": [
                {"hooks": [{"type": "command", "command": "bash '/h/state.sh' session"}]},
                {"matcher": "compact", "hooks": [{"type": "command", "command": "gantry hook after-compact"}]}]
        }
    }"#;

    const CATALOG: &str = r#"{"catalog": {"config": {"models": [
        {"id": "claude-opus-5-6", "section": "main"},
        {"id": "claude-opus-5-5", "section": "overflow"},
        {"id": "claude-sonnet-4-6", "section": "deprecated"}]}}}"#;

    fn healthy() -> Facts<'static> {
        let hook = [
            "pre-tool",
            "permission-request",
            "post-tool",
            "subagent-stop",
            "stop-failure",
            "after-compact",
        ];
        let hook = hook.map(|name| cli(name, Vec::new())).into();
        Facts {
            now: now(),
            files: &Disk,
            clis: vec![
                cli(
                    "gantry",
                    vec![
                        cli("hook", hook),
                        cli("status", Vec::new()),
                        cli("wait", vec![cli("ci", Vec::new())]),
                    ],
                ),
                cli("devlab", vec![cli("run", Vec::new())]),
            ],
            settings: Ok(SETTINGS.to_owned()),
            catalog: Ok(vec![CATALOG.to_owned()]),
            review_models: Ok(vec![(
                "the hard review chain".to_owned(),
                "opus".to_owned(),
            )]),
            trial_models: Ok(Vec::new()),
            instructions: Ok(doc("CLAUDE.md", "Run `gantry status`.")),
            agents: Ok(vec![doc(
                "agents/builder.md",
                "---\nname: builder\nmodel: sonnet\nskills:\n  - tdd\n---\nWork.\n",
            )]),
            skills: Ok(vec![skill("tdd", "---\nname: tdd\n---\nTest first.\n")]),
            broken_links: Ok(Vec::new()),
            daemon: Daemon {
                running: Ok(Some("1.0.0 (abc)".to_owned())),
                installed: Ok("1.0.0 (abc)".to_owned()),
                last_prune: Ok(Some(now() - 47 * HOUR)),
                scorecard: Ok(("2026-W51".to_owned(), true)),
            },
            repos: Ok(vec![repo()]),
            harness_changes: Ok(vec![("a.md".to_owned(), now() - 23 * HOUR)]),
            ci_read: Ok(vec![("App".to_owned(), Some(now() - 2 * HOUR))]),
            main_runs: Ok(vec![run("check", "b", Some("success"), 1)]),
            disk_percent: Ok(84.9),
            state_bytes: Ok(14_900_000_000),
            state_gb: Ok(15.0),
            avds: Ok(Avds {
                max_emulators: 2,
                slots: vec![0, 1],
                made: vec![
                    avd("devlab-1", 1, false, 90),
                    avd("devlab-0-api34", 0, true, 30),
                ],
            }),
            weekly: Ok(Some(weekly(89.0, now() + DAY))),
            experiments: Ok(
                "# Experiments\n\n## E9: a try  (open)\n- Change: abc, 2026-12-02.\n".to_owned(),
            ),
            settled: Ok(vec![
                "## E8: old  (kept)\n- Result 2026-12-13: fine.\n".to_owned(),
            ]),
            retro_folders: Ok(Vec::new()),
            models_used: Ok(vec![
                used("claude-opus-5-6", 1),
                used("claude-sonnet-5-6", 24 * 7 + 1),
            ]),
            dialogs: Ok(5),
            fallbacks: Ok(Vec::new()),
            private_list: Ok(Some(PrivateList {
                path: "/data/private-addresses".to_owned(),
                addresses: 2,
                odd_lines: Vec::new(),
                open_mode: None,
            })),
            hook_config: Ok(()),
            old_callers: Ok(vec![callers("App", &[])]),
        }
    }

    fn callers(place: &str, files: &[&str]) -> Callers {
        Callers {
            place: place.to_owned(),
            files: files.iter().map(|&file| file.to_owned()).collect(),
        }
    }

    /// AVD `name` of `slot`, last used `days` ago.
    fn avd(name: &str, slot: u32, of_level: bool, days: i64) -> Avd {
        Avd {
            name: name.to_owned(),
            slot,
            of_level,
            used: now() - days * DAY,
            bytes: 8_800_000_000,
            running: false,
            delete: format!("avdmanager delete avd -n {name}"),
        }
    }

    fn repo() -> Repo {
        Repo {
            name: "App".to_owned(),
            dead_paths: Ok(Vec::new()),
            githooks: true,
            hooks_path: Ok(Some(".githooks".to_owned())),
            worktrees: Ok(vec![worktree(None), worktree(Some(now() - 23 * HOUR))]),
            branches: Ok(vec![branch("t1", Some(now() - 23 * HOUR))]),
        }
    }

    /// A local branch outside main whose pull request ended at `pull_ended`.
    fn branch(name: &str, pull_ended: Option<i64>) -> Branch {
        Branch {
            name: name.to_owned(),
            on_origin: false,
            pruned: false,
            checked_out: false,
            pull_open: false,
            pull_ended,
        }
    }

    fn worktree(merged: Option<i64>) -> Worktree {
        Worktree {
            path: "/w/t1".to_owned(),
            done: Ok(merged.map(|at| Done::Merged {
                branch: "t1".to_owned(),
                at,
            })),
        }
    }

    fn run(workflow: &str, sha: &str, conclusion: Option<&str>, hours_ago: i64) -> Run {
        Run {
            repo: "App".to_owned(),
            workflow: workflow.to_owned(),
            sha: sha.to_owned(),
            conclusion: conclusion.map(str::to_owned),
            at: now() - hours_ago * HOUR,
        }
    }

    fn used(model: &str, hours_ago: i64) -> Used {
        Used {
            model: model.to_owned(),
            ended: now() - hours_ago * HOUR,
        }
    }

    fn weekly(used_percent: f64, resets: i64) -> UsageWindow {
        UsageWindow {
            kind: WindowKind::Weekly,
            used_percent,
            resets: Timestamp::from_unix_millis(resets),
            seen: Timestamp::from_unix_millis(now()),
        }
    }

    /// What the checks that are not ok found, after `break_it`: each check, level and finding.
    fn found(break_it: impl FnOnce(&mut Facts)) -> Vec<(&'static str, Level, String)> {
        let mut facts = healthy();
        break_it(&mut facts);
        diagnose(&facts)
            .0
            .into_iter()
            .flat_map(|o| {
                let check = o.check;
                o.findings
                    .into_iter()
                    .map(move |f| (check, f.level, f.what))
            })
            .collect()
    }

    /// Asserts that `break_it` makes `check` alone find one thing, at `level`, that says `words`.
    #[track_caller]
    fn one(check: &str, level: Level, words: &str, break_it: impl FnOnce(&mut Facts)) {
        let found = found(break_it);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].0, found[0].1), (check, level), "{found:?}");
        assert!(found[0].2.contains(words), "{found:?}");
    }

    fn edit(facts: &mut Facts, from: &str, to: &str) {
        let text = facts.settings.clone().unwrap();
        assert!(text.contains(from), "{from}");
        facts.settings = Ok(text.replacen(from, to, 1));
    }

    #[test]
    fn a_healthy_machine_is_ok_on_every_check() {
        assert_eq!(found(|_| {}), []);
        let tally = diagnose(&healthy()).tally(now());
        assert_eq!(tally.counts(), "doctor: 17 ok, 0 warnings, 0 failures");
    }

    #[test]
    fn a_fact_that_cannot_be_read_warns_and_is_never_ok() {
        let gone = || "no such file".to_owned();
        let breaks: [(&str, Break); 30] = [
            ("hooks", |f, e| f.settings = Err(e)),
            ("models", |f, e| f.catalog = Err(e)),
            ("models", |f, e| f.review_models = Err(e)),
            ("models", |f, e| f.trial_models = Err(e)),
            ("commands", |f, e| f.instructions = Err(e)),
            ("skills", |f, e| f.agents = Err(e)),
            ("skills", |f, e| f.skills = Err(e)),
            ("skills", |f, e| f.broken_links = Err(e)),
            ("daemon", |f, e| f.daemon.running = Err(e)),
            ("daemon", |f, e| f.daemon.installed = Err(e)),
            ("daemon", |f, e| f.daemon.last_prune = Err(e)),
            ("daemon", |f, e| f.daemon.scorecard = Err(e)),
            ("paths", |f, e| f.repos = Err(e)),
            ("repos", |f, e| f.harness_changes = Err(e)),
            ("repos", |f, e| {
                f.repos = Ok(vec![Repo {
                    branches: Err(e),
                    ..repo()
                }]);
            }),
            ("main", |f, e| f.main_runs = Err(e)),
            ("main", |f, e| f.ci_read = Err(e)),
            ("room", |f, e| f.disk_percent = Err(e)),
            ("room", |f, e| f.state_bytes = Err(e)),
            ("room", |f, e| f.state_gb = Err(e)),
            ("room", |f, e| f.weekly = Err(e)),
            ("emulators", |f, e| f.avds = Err(e)),
            ("experiments", |f, e| f.experiments = Err(e)),
            ("retro", |f, e| f.settled = Err(e)),
            ("retro", |f, e| f.retro_folders = Err(e)),
            ("baselines", |f, e| f.models_used = Err(e)),
            ("dialogs", |f, e| f.dialogs = Err(e)),
            ("dialogs", |f, e| f.settings = Err(e)),
            ("fallbacks", |f, e| f.fallbacks = Err(e)),
            ("private-addresses", |f, e| f.private_list = Err(e)),
        ];
        for (check, break_it) in breaks {
            let found = found(|f| break_it(f, gone()));
            assert!(
                found.iter().any(|(at, level, what)| *at == check
                    && *level == Level::Warning
                    && what.contains("can't tell: no such file")),
                "{check}: {found:?}"
            );
            assert!(found.iter().all(|f| f.1 == Level::Warning), "{found:?}");
        }
    }

    #[test]
    fn an_avd_no_slot_boots_any_more_is_named_with_its_size_and_delete_command() {
        let add = |avd: Avd| move |f: &mut Facts| f.avds.as_mut().unwrap().made.push(avd);
        one(
            "emulators",
            Level::Warning,
            "no slot boots AVD devlab-2 (8.8 GB): maxEmulators is 2",
            add(avd("devlab-2", 2, false, 1)),
        );
        one(
            "emulators",
            Level::Warning,
            "no slot boots AVD devlab-2-api34 (8.8 GB): maxEmulators is 2",
            add(avd("devlab-2-api34", 2, true, 1)),
        );
        one(
            "emulators",
            Level::Warning,
            "AVD devlab-1-api29 (8.8 GB) was last used 31 days ago",
            add(avd("devlab-1-api29", 1, true, 31)),
        );
        // One that runs is not to be deleted under its emulator.
        let running = Avd {
            running: true,
            ..avd("devlab-2", 2, false, 1)
        };
        assert_eq!(found(add(running)), []);

        let mut facts = healthy();
        add(avd("devlab-2", 2, false, 1))(&mut facts);
        let diagnosis = diagnose(&facts);
        let report = diagnosis.report(&diagnosis.tally(now()), "2026-12-22 11:30");
        assert!(
            report.contains("Fix: delete it with `avdmanager delete avd -n devlab-2`"),
            "{report}"
        );
    }

    #[test]
    fn each_event_needs_its_own_gantry_hook() {
        for (event, name) in [
            ("PreToolUse", "pre-tool"),
            ("PermissionRequest", "permission-request"),
            ("PostToolUse", "post-tool"),
            ("SubagentStop", "subagent-stop"),
            ("StopFailure", "stop-failure"),
            ("SessionStart", "after-compact"),
        ] {
            let call = format!("gantry hook {name}");
            let found = found(|f| edit(f, &call, "gantry status"));
            assert_eq!((found[0].0, found[0].1), ("hooks", Level::Failure));
            assert!(found[0].2.contains(event), "{found:?}");
            // Without the hook that logs them, no dialog says nothing.
            let rest: Vec<_> = found[1..].iter().map(|f| (f.0, f.1)).collect();
            let untold = [("dialogs", Level::Warning)];
            assert_eq!(rest, untold[..usize::from(event == "PermissionRequest")]);
        }
        one("hooks", Level::Failure, "matcher `compact`", |f| {
            edit(f, r#""matcher": "compact""#, r#""matcher": "resume""#);
        });
        assert_eq!(
            found(|f| edit(
                f,
                r#""matcher": "compact""#,
                r#""matcher": "resume|compact""#
            )),
            []
        );
    }

    #[test]
    fn the_pre_tool_matcher_must_let_every_guarded_tool_through() {
        const LIST: &str = "Bash|Monitor|REPL|Edit|Write|NotebookEdit|Agent";
        for left_out in LIST.split('|') {
            let rest: Vec<_> = LIST.split('|').filter(|tool| *tool != left_out).collect();
            one(
                "hooks",
                Level::Failure,
                &format!("leaves out {left_out}"),
                |f| {
                    edit(f, LIST, &rest.join("|"));
                },
            );
        }
        // Claude Code reads a list with commas, "*", none and a pattern too.
        for passes in [
            "Bash, Monitor, REPL, Edit, Write, NotebookEdit, Agent",
            "*",
            "",
            ".*",
            "^(Bash|Monitor|REPL|Edit|Write|NotebookEdit|Agent)$",
        ] {
            assert_eq!(found(|f| edit(f, LIST, passes)), [], "{passes}");
        }
        one(
            "hooks",
            Level::Failure,
            "leaves out Monitor, NotebookEdit",
            |f| {
                edit(f, LIST, "^(Bash|REPL|Edit|Write|Agent)$");
            },
        );
        // Two groups that share the tools between them leave none out.
        assert_eq!(
            found(|f| edit(
                f,
                r#""PreToolUse": [{"#,
                r#""PreToolUse": [{"matcher": "Monitor", "hooks": [
                    {"type": "command", "command": "gantry hook pre-tool", "onFailure": "block"}]}, {"#
            )),
            []
        );
    }

    #[test]
    fn a_hook_must_run_and_the_pre_tool_one_must_block_when_it_cannot() {
        one("hooks", Level::Failure, "lets a call through", |f| {
            edit(f, r#", "onFailure": "block""#, "");
        });
        // Beside a group that blocks, one that doesn't lets its tools' calls through.
        one("hooks", Level::Failure, "lets a call through", |f| {
            edit(
                f,
                r#""PreToolUse": [{"#,
                r#""PreToolUse": [{"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "gantry hook pre-tool", "onFailure": "block"}]},
                    {"matcher": "Monitor", "hooks": [
                    {"type": "command", "command": "gantry hook pre-tool"}]}, {"#,
            );
        });
        one("hooks", Level::Failure, "/h/gone.sh", |f| {
            edit(f, "/h/state.sh", "/h/gone.sh")
        });
        one("hooks", Level::Failure, "/h/gone", |f| {
            edit(f, "bash '/h/state.sh' session", "/h/gone session");
        });
        // The second command of a line counts too, and a builtin is no missing program.
        one("hooks", Level::Failure, "gone-tool", |f| {
            edit(f, "bash '/h/state.sh' session", "cd /tmp && gone-tool x");
        });
        one("hooks", Level::Failure, "gantry hook retired", |f| {
            edit(f, "bash '/h/state.sh' session", "gantry hook retired");
        });
        let broken = found(|f| f.settings = Ok("{".to_owned()));
        assert!(
            broken
                .iter()
                .any(|f| f.0 == "hooks" && f.1 == Level::Failure),
            "{broken:?}"
        );
    }

    #[test]
    fn a_model_is_an_alias_or_one_the_catalog_lists_in_its_main_section() {
        let name = |model: &str| {
            let model = model.to_owned();
            move |f: &mut Facts| f.review_models = Ok(vec![("a chain".to_owned(), model)])
        };
        for fine in [
            "opus",
            "opus[1m]",
            "inherit",
            "claude-opus-5-6",
            "claude-opus-5-6[1m]",
        ] {
            assert_eq!(found(name(fine)), [], "{fine}");
        }
        one(
            "models",
            Level::Warning,
            "overflow",
            name("claude-opus-5-5"),
        );
        one(
            "models",
            Level::Warning,
            "deprecated",
            name("claude-sonnet-4-6"),
        );
        one(
            "models",
            Level::Failure,
            "a chain names `claude-opus-9`",
            name("claude-opus-9"),
        );
        one("models", Level::Failure, "modelSettings", |f| {
            edit(f, "claude-opus-5-6", "claude-opus-1");
        });
        one("models", Level::Failure, "agents/builder.md", |f| {
            f.agents = Ok(vec![doc(
                "agents/builder.md",
                "---\nmodel: claude-x-1\n---\n",
            )]);
        });
        // Aliases alone need no catalog.
        assert_eq!(
            found(|f| {
                edit(f, "claude-opus-5-6", "opus");
                f.catalog = Err("gone".to_owned());
            }),
            []
        );
    }

    #[test]
    fn a_link_a_preload_and_a_called_skill_must_exist() {
        one("skills", Level::Failure, "skills/old", |f| {
            f.broken_links = Ok(vec!["~/.claude/skills/old".to_owned()]);
        });
        for list in [
            "skills:\n  - gone",
            "skills: tdd, gone",
            "skills: [tdd, \"gone\"]",
        ] {
            one(
                "skills",
                Level::Failure,
                "agents/a.md preloads the skill `gone`",
                |f| {
                    f.agents = Ok(vec![doc("agents/a.md", &format!("---\n{list}\n---\n"))]);
                },
            );
        }
        let says = |text: &str| {
            let text = text.to_owned();
            move |f: &mut Facts| f.skills = Ok(vec![skill("tdd", &text)])
        };
        for text in [
            "Call the Skill tool with \"gone\" first.",
            "Call the Skill tool twice, for \"tdd\" and \"gone\".",
            "Call the Skill tool with `gone`, then go on.",
            "A spec runs `gone` through the Skill tool.",
            "The `/gone` skill makes them.",
        ] {
            one(
                "skills",
                Level::Failure,
                "calls the skill `gone`",
                says(text),
            );
        }
        for text in [
            "Call the Skill tool with \"tdd\" on `origin/main`, then say `gone`.",
            "Call the Skill tool with \"built-in\".",
            "Call the Skill tool with \"some-plugin:gone\".",
        ] {
            assert_eq!(found(says(text)), [], "{text}");
        }
    }

    #[test]
    fn a_quoted_command_must_be_one_the_cli_has() {
        let says = |text: &str| {
            let text = text.to_owned();
            move |f: &mut Facts| f.instructions = Ok(doc("CLAUDE.md", &text))
        };
        for (text, command) in [
            ("Run `gantry gone`.", "`gantry gone`"),
            (
                "Run `gantry wait gone <pr> > <dir>/x 2>&1`.",
                "`gantry wait gone`",
            ),
            ("Run `cd x && A=1 devlab gone -- y`.", "`devlab gone`"),
            (
                "```bash\ngantry status\ngantry gone --json\n```",
                "`gantry gone`",
            ),
        ] {
            one("commands", Level::Failure, command, says(text));
        }
        for text in [
            "Run `gantry --json status`, `gantry wait ci <pr>` or `gantry hook <event>`.",
            "The `gantry …` commands, `gantry ...`, `gantry` and `devlab [opts]`.",
            "Gantry gone is prose, and `git log gantry gone` is git's.",
        ] {
            assert_eq!(found(says(text)), [], "{text}");
        }
        one("commands", Level::Failure, "skills/tdd/notes.md", |f| {
            let mut tdd = skill("tdd", "");
            tdd.others = vec![doc("skills/tdd/notes.md", "`gantry gone`")];
            f.skills = Ok(vec![tdd]);
        });
    }

    #[test]
    fn a_repo_path_is_told_from_the_other_code_a_doc_quotes() {
        let top = |name: &str| ["crates", "docs"].contains(&name);
        let quoted = |text: &str| quoted_paths(text, top);
        assert_eq!(
            quoted(
                "`docs/adr/`, `crates/core`, `gone/`, `gone/x.md`, `GLOSSARY.md`, `./docs/a.ts:12`, \
                 `.githooks`, `docs/adr/` again"
            ),
            [
                "docs/adr",
                "crates/core",
                "gone",
                "gone/x.md",
                "GLOSSARY.md",
                "docs/a.ts",
                ".githooks"
            ]
        );
        assert_eq!(
            quoted(
                "`origin/main`, `owner/name`, `crates/<name>`, `packages/*.txt`, `~/.config`, `/etc`, \
                 `bun run docs/x`, `$HOME`, `../other/x.md`, `gate:app`, `--json`, `1.2`, docs/prose.md, \
                 `docs/.../x.md`, `.well-known`, `.well-known/x.json`"
            ),
            Vec::<String>::new()
        );
        // A sentence that says a file may not be there yet; the next one names its own.
        assert_eq!(
            quoted(
                "`A.md` and `docs/adr/` at the root, created when the first term is resolved. See `B.md`.\n\
                 Words live in `C.md` (when it exists).\nRead `D.md` if it exists.\n`E.md`"
            ),
            ["B.md", "E.md"]
        );
    }

    #[test]
    fn a_dot_and_one_word_is_a_path_only_when_it_is_a_known_dotfile() {
        let quoted = |text: &str| quoted_paths(text, |_| false);
        assert_eq!(
            quoted(
                "`.stage` holds words and `.over` holds buttons; `./.panel`, `.glass:12`, `.3gp`, \
                 `.txt`, `.ytSpecButtonShapeWithLabelLabel`"
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            quoted(
                "`.env`, `.github`, `.op`, `.githooks`, `./.gitignore:3`, `.claude`, `.stage/`, \
                 `.gone/x`, `.env.example`"
            ),
            [
                ".env",
                ".github",
                ".op",
                ".githooks",
                ".gitignore",
                ".claude",
                ".stage",
                ".gone/x",
                ".env.example"
            ]
        );
    }

    #[test]
    fn a_dead_path_fails() {
        one(
            "paths",
            Level::Failure,
            "App: AGENTS.md names `docs/gone.md`",
            |f| {
                let dead = vec![("AGENTS.md".to_owned(), "docs/gone.md".to_owned())];
                f.repos = Ok(vec![Repo {
                    dead_paths: Ok(dead),
                    ..repo()
                }]);
            },
        );
    }

    #[test]
    fn the_daemon_runs_the_installed_version_and_keeps_its_rounds() {
        one("daemon", Level::Failure, "does not run", |f| {
            f.daemon.running = Ok(None)
        });
        one("daemon", Level::Failure, "runs 0.9 (x)", |f| {
            f.daemon.running = Ok(Some("0.9 (x)".to_owned()));
        });
        one("daemon", Level::Failure, "2 days ago", |f| {
            f.daemon.last_prune = Ok(Some(now() - 48 * HOUR));
        });
        one("daemon", Level::Failure, "no prune has run", |f| {
            f.daemon.last_prune = Ok(None)
        });
        one("daemon", Level::Failure, "2026-W51", |f| {
            f.daemon.scorecard = Ok(("2026-W51".to_owned(), false));
        });
    }

    #[test]
    fn a_branch_whose_pull_request_ended_is_named_with_the_command_that_deletes_it() {
        let old = |name: &str| branch(name, Some(now() - 2 * DAY));
        let on_origin = |name: &str| Branch {
            on_origin: true,
            ..old(name)
        };
        let mut facts = healthy();
        facts.repos = Ok(vec![Repo {
            branches: Ok(vec![
                old("t1"),
                old("a;b"),
                on_origin("t1"),
                on_origin("dependabot/x"),
                // None of these is left over.
                old("main"),
                on_origin("main"),
                branch("no-pull", None),
                Branch {
                    pruned: true,
                    ..old("the-prunes")
                },
                Branch {
                    pull_open: true,
                    ..old("open")
                },
                Branch {
                    pull_open: true,
                    ..on_origin("open")
                },
                Branch {
                    checked_out: true,
                    ..old("held")
                },
                on_origin("held"),
            ]),
            ..repo()
        }]);
        let seen = diagnose(&facts);
        let found: Vec<_> = seen.0.iter().flat_map(|c| &c.findings).collect();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].what,
            "App: 4 branches are left over, the pull request merged or closed over a day ago: \
             t1, a;b, origin/t1, 1 more"
        );
        assert_eq!(
            found[0].fix,
            "run `git branch -D t1 'a;b' && git push origin --delete t1 dependabot/x` in the repo"
        );
    }

    #[test]
    fn a_repo_uses_its_hooks_and_keeps_nothing_left_over() {
        let with = |change: fn(&mut Repo)| {
            move |f: &mut Facts| {
                let mut repo = repo();
                change(&mut repo);
                f.repos = Ok(vec![repo]);
            }
        };
        one(
            "repos",
            Level::Failure,
            ".githooks",
            with(|r| r.hooks_path = Ok(None)),
        );
        assert_eq!(
            found(with(|r| {
                r.githooks = false;
                r.hooks_path = Ok(None);
            })),
            []
        );
        one(
            "repos",
            Level::Failure,
            "/w/t1 is left over; its branch t1 was merged 25 hours ago",
            with(|r| r.worktrees = Ok(vec![worktree(Some(now() - 25 * HOUR))])),
        );
        one(
            "repos",
            Level::Failure,
            "App: 1 branch is left over, the pull request merged or closed over a day ago: t1",
            with(|r| r.branches = Ok(vec![branch("t1", Some(now() - 25 * HOUR))])),
        );
        one(
            "repos",
            Level::Failure,
            "b.md (and 1 more) uncommitted for 3 days",
            |f| {
                f.harness_changes = Ok(vec![
                    ("a.md".to_owned(), now() - 25 * HOUR),
                    ("b.md".to_owned(), now() - 3 * DAY),
                    ("c.md".to_owned(), now()),
                ]);
            },
        );
    }

    #[test]
    fn room_runs_out_on_the_disk_the_state_folder_and_the_plan() {
        one("room", Level::Failure, "disk is 85% full", |f| {
            f.disk_percent = Ok(85.0)
        });
        one("room", Level::Failure, "28.0 GB, over its 15 GB", |f| {
            f.state_bytes = Ok(28_000_000_000);
        });
        one(
            "room",
            Level::Failure,
            "90% used until 2026-12-23T06:00:00.000Z",
            |f| {
                f.weekly = Ok(Some(weekly(90.0, now() + DAY)));
            },
        );
        // A window past its reset has room again.
        assert_eq!(
            found(|f| f.weekly = Ok(Some(weekly(99.0, now() - HOUR)))),
            []
        );
        one("room", Level::Warning, "no reading", |f| {
            f.weekly = Ok(None)
        });
    }

    #[test]
    fn main_is_red_while_a_workflow_of_the_newest_push_last_failed() {
        let with = |runs: Vec<Run>| move |f: &mut Facts| f.main_runs = Ok(runs);
        // Red since the first failure of the streak, whatever ran after it.
        one(
            "main",
            Level::Failure,
            "App: main is red: check has failed for 20 hours",
            with(vec![
                run("check", "c", None, 1),
                run("check", "b", Some("cancelled"), 2),
                run("check", "b", Some("failure"), 10),
                run("check", "a", Some("failure"), 20),
                run("check", "z", Some("success"), 30),
                run("check", "y", Some("failure"), 40),
            ]),
        );
        for fine in [
            vec![run("check", "b", Some("failure"), 11)],
            vec![
                run("check", "b", Some("success"), 1),
                run("check", "a", Some("failure"), 20),
            ],
            // A workflow the newest push did not run is gone or renamed.
            vec![
                run("check", "b", Some("success"), 1),
                run("old", "a", Some("failure"), 90),
            ],
        ] {
            assert_eq!(found(with(fine)), []);
        }
    }

    #[test]
    fn a_repo_whose_ci_was_not_read_lately_is_no_green_main() {
        let red = || Ok(vec![run("check", "a", Some("failure"), 20)]);
        for old in [None, Some(now() - 3 * HOUR)] {
            // What was read before says nothing of now, red or green.
            one("main", Level::Warning, "App, Site", |f| {
                f.main_runs = red();
                f.ci_read = Ok(vec![("App".to_owned(), old), ("Site".to_owned(), old)]);
            });
        }
        one("main", Level::Warning, "of A, B, C, 2 more were not", |f| {
            let repos = ["A", "B", "C", "D", "E"].map(|repo| (repo.to_owned(), None));
            f.ci_read = Ok(repos.to_vec());
        });
        // One that is not watched is not judged.
        assert_eq!(
            found(|f| {
                f.main_runs = red();
                f.ci_read = Ok(Vec::new());
            }),
            []
        );
    }

    #[test]
    fn an_experiment_is_open_for_at_most_21_days() {
        let with = |text: &str| {
            let text = format!("# Experiments\n\n{text}");
            move |f: &mut Facts| f.experiments = Ok(text)
        };
        one(
            "experiments",
            Level::Failure,
            "experiment E7 has been open for 22 days",
            with("## E7: late  (open)\n- Change: abc, 2026-11-30.\n- Note 2026-12-20: more.\n"),
        );
        one(
            "experiments",
            Level::Warning,
            "E7",
            with("## E7: undated  (open)\n- Change: abc.\n"),
        );
        for fine in [
            "## E7: done  (kept)\n- Change: abc, 2026-10-01.\n",
            "## Format\n\n```\n## E<n>: <name>  (open)\n- Change: <commit>, <date>\n```\n",
        ] {
            assert_eq!(found(with(fine)), [], "{fine}");
        }
    }

    #[test]
    fn a_retro_is_due_after_10_days_without_a_verdict_or_a_folder() {
        let old = || Ok(vec!["- Result 2026-12-01: kept.\n".to_owned()]);
        one(
            "retro",
            Level::Warning,
            "the last retro was 21 days ago",
            |f| f.settled = old(),
        );
        assert_eq!(
            found(|f| {
                f.settled = old();
                f.retro_folders = Ok(vec![now() - 9 * DAY]);
            }),
            []
        );
    }

    #[test]
    fn a_newer_model_than_a_week_ago_asks_for_new_baselines() {
        let with = |used: Vec<Used>| move |f: &mut Facts| f.models_used = Ok(used);
        one(
            "baselines",
            Level::Warning,
            "claude-opus-5-6; a week ago the newest was claude-opus-5-5",
            with(vec![
                used("claude-opus-5-6", 2),
                used("claude-haiku-5-5", 1),
                used("claude-opus-5-5", 24 * 7 + 3),
            ]),
        );
        // A machine that was off a week ago compares with the last day before that.
        one(
            "baselines",
            Level::Warning,
            "claude-opus-5",
            with(vec![
                used("claude-opus-5-6", 2),
                used("claude-opus-5", 24 * 12),
            ]),
        );
        for fine in [
            vec![
                used("claude-sonnet-5-6", 2),
                used("claude-opus-5-6", 24 * 8),
            ],
            vec![
                used("claude-haiku-4-5-20251001", 2),
                used("claude-opus-5-6", 24 * 8),
            ],
            // The change was over a week ago.
            vec![
                used("claude-opus-5-6", 2),
                used("claude-opus-5-6", 24 * 8),
                used("claude-opus-5-5", 24 * 10),
            ],
            vec![used("claude-opus-5-6", 2)],
        ] {
            assert_eq!(found(with(fine)), []);
        }
    }

    #[test]
    fn a_day_has_at_most_5_dialogs_and_no_fallback() {
        one("dialogs", Level::Failure, "6 approval dialogs", |f| {
            f.dialogs = Ok(6)
        });
        one(
            "fallbacks",
            Level::Warning,
            "2 sessions or subagents",
            |f| {
                f.fallbacks = Ok(vec![
                    "claude-opus-5-5".to_owned(),
                    "claude-opus-5-5".to_owned(),
                ]);
            },
        );
    }

    #[test]
    fn a_reply_from_an_older_model_is_a_fallback_unless_the_person_chose_it() {
        let reply = |model: &str, time: &str| {
            format!(
                r#"{{"message":{{"model":"{model}","role":"assistant","content":[]}},"type":"assistant","timestamp":"{time}"}}"#
            )
        };
        let late = "2026-12-22T05:00:00.000Z";
        let older = |lines: &[String]| {
            let mut replies = Replies::new(now() - DAY);
            for line in lines {
                replies.feed(line);
            }
            replies.older()
        };
        let (new, old) = ("claude-opus-5-6", "claude-opus-5-5");
        assert_eq!(
            older(&[reply(new, late), reply(old, late)]).as_deref(),
            Some(old)
        );
        assert_eq!(older(&[reply(old, late), reply(new, late)]), None);
        assert_eq!(older(&[reply(new, late), reply("<synthetic>", late)]), None);
        // Before the last 24 hours.
        assert_eq!(
            older(&[reply(new, late), reply(old, "2026-12-20T05:00:00.000Z")]),
            None
        );
        let chose =
            r#"{"type":"user","message":{"content":"<command-name>/model</command-name>"}}"#;
        assert_eq!(
            older(&[reply(new, late), chose.to_owned(), reply(old, late)]),
            None
        );
        // A request names a model too, and is no reply.
        let request = format!(r#"{{"type":"api-request","params":{{"model":"{old}"}}}}"#);
        assert_eq!(older(&[reply(new, late), request]), None);
    }

    #[test]
    fn the_daily_run_is_due_once_after_9_local_time() {
        let ist = 19_800;
        let due = |last: Option<&str>, now: &str| is_due(last.map(at), at(now), ist);
        // 09:00 in India is 03:30 UTC.
        assert!(!due(None, "2026-12-22T03:29:59Z"));
        assert!(due(None, "2026-12-22T03:30:00Z"));
        assert!(due(Some("2026-12-21T12:00:00Z"), "2026-12-22T03:30:00Z"));
        assert!(!due(Some("2026-12-22T03:30:00Z"), "2026-12-22T17:00:00Z"));
        // The local day turned, and 09:00 has not come.
        assert!(!due(Some("2026-12-22T03:30:00Z"), "2026-12-22T20:00:00Z"));
    }

    #[test]
    fn a_check_is_newly_failed_when_the_run_before_passed_it() {
        let names = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let before = names(&["room"]);
        assert_eq!(
            newly_failed(Some(&before), &names(&["hooks", "room"])),
            ["hooks"]
        );
        assert_eq!(newly_failed(None, &names(&["hooks"])), Vec::<String>::new());
    }

    #[test]
    fn what_calls_gantry_by_its_old_name_is_named() {
        let found = found(|facts| {
            facts.settings =
                Ok(SETTINGS.replace("gantry hook post-tool", "factory hook post-tool"));
            facts.old_callers = Ok(vec![
                callers("App", &["scripts/a.sh", "AGENTS.md"]),
                callers("Lib", &[]),
            ]);
        });
        let alias = |what: &str| ("alias", Level::Warning, what.to_owned());
        assert_eq!(
            found,
            [
                alias("the PostToolUse hook still calls `factory hook post-tool`"),
                alias("App still calls `factory`: scripts/a.sh, AGENTS.md"),
            ]
        );
    }

    #[test]
    fn a_file_calls_the_old_name_by_a_command_and_not_by_the_word() {
        let calls = OldCalls::of(&healthy().clis[0]);
        for (path, text) in [
            ("a.sh", "out=$(factory wait ci 3)"),
            ("a.sh", "factory --json status"),
            ("a.sh", "timeout 5 \"$HOME/.local/bin/factory\" x"),
            ("a.sh", "command -v factory >/dev/null || exit"),
            ("a.service", "ExecStart=%h/.local/bin/factory daemon"),
            ("a.ts", "Bun.spawn(['factory', 'hook', 'statusline'])"),
            ("feed.rs", "Command::new(\"factory\")"),
            ("settings.json", r#"{"command": "factory hook pre-tool"}"#),
            ("AGENTS.md", "Run `factory wait ci <pr>`."),
            (
                "agent-skills/claude/afk/SKILL.md",
                "```bash\nfactory status\n```",
            ),
            ("claude/agents/builder.md", "Read `factory status --json`."),
        ] {
            assert!(calls.in_file(path, text), "{path}: {text}");
        }
        for (path, text) in [
            ("a.sh", "# the factory daemon reads this"),
            ("a.sh", "ls ~/.local/state/factory/scratch"),
            (
                "a.ts",
                "const factory = makeFactory(); return factory(status)",
            ),
            (
                "a.sh",
                "gantry status; my-factory status; factory-stats wait",
            ),
            (
                "AGENTS.md",
                "The factory wait is over; see `~/.config/factory`.",
            ),
            ("docs/notes.md", "We ran `factory status`."),
            ("CHANGELOG.md", "- `factory wait ci` is new."),
        ] {
            assert!(!calls.in_file(path, text), "{path}: {text}");
        }
    }

    #[test]
    fn the_report_gives_each_finding_its_fix() {
        let mut facts = healthy();
        facts.dialogs = Ok(6);
        facts.weekly = Ok(None);
        let diagnosis = diagnose(&facts);
        let tally = diagnosis.tally(now());
        assert_eq!(tally.counts(), "doctor: 15 ok, 1 warning, 1 failure");
        assert_eq!(diagnosis.failed(), ["dialogs"]);
        let report = diagnosis.report(&tally, "2026-12-22 11:30");
        assert!(
            report.starts_with("# Gantry doctor, 2026-12-22 11:30\n"),
            "{report}"
        );
        assert!(report.contains("\n## hooks: ok\n"), "{report}");
        assert!(
            report.contains("\n## dialogs: failure\n\n- failure: 6 approval dialogs"),
            "{report}"
        );
        assert_eq!(report.matches("\n  Fix: ").count(), 2, "{report}");
    }
}
