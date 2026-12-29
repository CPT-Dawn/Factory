//! The options devlab's `run` and `acquire` take, read as devlab read them.

use std::time::Duration;

use super::devices::{Mode, PhonePick};

/// The longest a wait runs. Today's devlab waits a huge `--wait` out as good as forever; a
/// year keeps that meaning without overflowing a deadline.
pub const LONGEST_WAIT: Duration = Duration::from_secs(365 * 86400);

/// What a `--wait` that is no duration is refused with.
pub const WAIT_REFUSAL: &str =
    "--wait takes seconds, or a whole number and s, m or h such as 90s or 9m (0 = do not wait)";

/// Reads a `--wait`: seconds as devlab read them (see [`number_arg`]), or a whole number and
/// a unit as [`crate::duration::parse`] reads it, such as `90s` or `9m`. Refuses what is
/// neither, and a negative or endless number.
pub fn wait_arg(text: Option<&String>) -> Result<f64, String> {
    let refused = || WAIT_REFUSAL.to_owned();
    let sec = match text.map(|text| text.trim()) {
        Some(text) if text.ends_with(['s', 'm', 'h']) => crate::duration::parse(text)
            .map_err(|_| refused())?
            .as_secs_f64(),
        _ => number_arg(text),
    };
    if !sec.is_finite() || sec < 0.0 {
        return Err(refused());
    }
    Ok(sec)
}

/// A `--wait` as an option gives it: none for -1, the configured default, as it was for the old
/// devlab; any other negative is refused.
fn wait_option(text: Option<&String>) -> Result<Option<f64>, String> {
    if number_arg(text) == -1.0 {
        Ok(None)
    } else {
        wait_arg(text).map(Some)
    }
}

/// What `acquire` and `run` ask for.
#[derive(Debug, Clone, PartialEq)]
pub struct Opts {
    /// Devices to hold; 0 holds only a stack slot.
    pub want: u32,
    /// Which kind of device: `--phone` or `--emulator`.
    pub mode: Mode,
    /// The real phone it names, with `--serial` or `--model`.
    pub phone: Option<PhonePick>,
    /// The API level of the emulator it asks for, with `--api`.
    pub api: Option<u32>,
    /// Start the slot's stack too.
    pub stack: bool,
    /// How long to queue; none takes the machine's default.
    pub wait_sec: Option<f64>,
    /// A lease of its own (`--own`), whatever this worktree and owner hold.
    pub own: bool,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            want: 1,
            mode: Mode::Any,
            phone: None,
            api: None,
            stack: false,
            wait_sec: None,
            own: false,
        }
    }
}

/// The options read, before the command after them.
struct Read<'a> {
    opts: Opts,
    rest: &'a [String],
    /// The flags the caller reads itself.
    flags: Vec<String>,
    /// The options as given that each item's `run` takes too.
    passed: Vec<String>,
    jobs: Option<u32>,
}

/// Options for run and acquire, the command after them, and the other flags seen (`--quiet`);
/// any other `--flag` before the command or `--` is refused, naming it. A
/// `--wait -1` leaves `wait_sec` unset: the machine's default wait.
pub fn parse_opts(args: &[String]) -> Result<(Opts, &[String], Vec<String>), String> {
    let read = read(args, false)?;
    Ok((read.opts, read.rest, read.flags))
}

/// Reads the options before a command; `each` takes its own beside them.
fn read(args: &[String], each: bool) -> Result<Read<'_>, String> {
    let mut want = 1.0;
    let mut opts = Opts::default();
    let mut flags = Vec::new();
    let mut passed = Vec::new();
    let mut jobs = None;
    let mut i = 0;
    while let Some(a) = args.get(i) {
        let from = i;
        match a.as_str() {
            "--" => {
                i += 1;
                break;
            }
            "--devices" => {
                i += 1;
                want = number_arg(args.get(i));
            }
            "--pair" => want = 2.0,
            "--no-device" => want = 0.0,
            "--phone" => opts.mode = Mode::Phone,
            "--emulator" => opts.mode = Mode::Emulator,
            "--serial" | "--model" => {
                i += 1;
                let named = args
                    .get(i)
                    .map(|text| text.trim())
                    .filter(|text| !text.is_empty() && !text.starts_with('-'))
                    .ok_or_else(|| {
                        format!(
                            "{a} takes the {} of a phone; devlab check lists them",
                            &a[2..]
                        )
                    })?
                    .to_owned();
                let pick = if a == "--serial" {
                    PhonePick::Serial(named)
                } else {
                    PhonePick::Model(named)
                };
                if opts.phone.replace(pick).is_some() {
                    return Err("give one --serial or one --model".to_owned());
                }
            }
            "--api" => {
                i += 1;
                let level = args.get(i).and_then(|text| text.trim().parse().ok());
                opts.api = Some(level.ok_or("--api takes an Android API level, such as 34")?);
            }
            "--stack" => opts.stack = true,
            "--wait" => {
                i += 1;
                opts.wait_sec = wait_option(args.get(i))?;
            }
            "--own" => opts.own = true,
            "--jobs" if each => {
                i += 1;
                let n = args.get(i).and_then(|text| text.trim().parse().ok());
                jobs = Some(
                    n.filter(|n| *n > 0)
                        .ok_or("--jobs takes how many items run at once, 1 or more")?,
                );
            }
            "--json" if each => flags.push("--json".to_owned()),
            // Flags the caller reads itself: --keep is run's (#53).
            flag @ ("--quiet" | "--keep") => flags.push(flag.to_owned()),
            flag if flag.len() > 1 && flag.starts_with('-') => {
                return Err(format!("unknown option {flag}; devlab help"));
            }
            _ => break,
        }
        i += 1;
        if !["--own", "--jobs", "--json", "--wait", "--keep"].contains(&a.as_str()) {
            passed.extend(args.get(from..i).unwrap_or_default().iter().cloned());
        }
    }
    if want.fract() != 0.0 || !want.is_finite() || want < 0.0 {
        return Err("--devices takes a whole number".to_owned());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        opts.want = want as u32;
    }
    check_picks(&mut opts)?;
    Ok(Read {
        opts,
        rest: args.get(i..).unwrap_or_default(),
        flags,
        passed,
        jobs,
    })
}

/// What `devlab each` runs: one command, once per item.
#[derive(Debug, Clone, PartialEq)]
pub struct Each {
    pub opts: Opts,
    /// The options as given that each item's `run` takes: all but `each`'s own and `--wait`.
    pub passed: Vec<String>,
    /// `--jobs`: how many items run at once.
    pub jobs: Option<u32>,
    pub json: bool,
    pub command: Vec<String>,
    pub items: Vec<String>,
}

/// What stands between `each`'s command and its items.
const ITEMS: &str = ":::";

/// Reads `devlab each [options] -- <cmd...> ::: <item>...`.
pub fn parse_each(args: &[String]) -> Result<Each, String> {
    let read = read(args, true)?;
    let given = |flag: &str| read.flags.iter().any(|f| f == flag);
    if given("--keep") {
        return Err("--keep is run's only: each gives every lease back".to_owned());
    }
    let mut parts = read.rest.split(|word| word == ITEMS);
    let (command, items) = (parts.next().unwrap_or_default(), parts.next());
    let items = items.filter(|items| !items.is_empty());
    let (Some(items), false) = (items, command.is_empty()) else {
        return Err("devlab each [opts] [--jobs N] -- <cmd...> ::: <item>...".to_owned());
    };
    if parts.next().is_some() {
        return Err("devlab each takes one :::, before its items".to_owned());
    }
    Ok(Each {
        json: given("--json"),
        command: command.to_vec(),
        items: items.to_vec(),
        opts: read.opts,
        passed: read.passed,
        jobs: read.jobs,
    })
}

/// What `devlab job` runs: one command, on memory booked under a name.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub name: String,
    /// `--wait`: seconds; none for the machine's default wait.
    pub wait_sec: Option<f64>,
    pub command: Vec<String>,
}

/// Reads `devlab job <name> [--wait SEC] -- <cmd...>`.
pub fn parse_job(args: &[String]) -> Result<Job, String> {
    let usage = || "devlab job <name> [--wait SEC] -- <cmd...>".to_owned();
    let (name, args) = args
        .split_first()
        .filter(|(name, _)| !name.trim().is_empty() && !name.starts_with('-'))
        .ok_or_else(usage)?;
    if name.chars().any(char::is_control) {
        return Err("devlab job takes a name of one line".to_owned());
    }
    let dashes = args.iter().position(|a| a == "--").ok_or_else(usage)?;
    let (options, command) = (&args[..dashes], &args[dashes + 1..]);
    if command.is_empty() {
        return Err(usage());
    }
    let wait_sec = match options {
        [] => None,
        [flag, wait @ ..] if flag == "--wait" && wait.len() <= 1 => wait_option(wait.first())?,
        [flag, ..] if flag != "--wait" => {
            return Err(format!("unknown option {flag}; devlab help"));
        }
        _ => return Err(usage()),
    };
    Ok(Job {
        name: name.clone(),
        wait_sec,
        command: command.to_vec(),
    })
}

/// Refuses a named phone or an API level beside options that rule it out; one named alone asks for
/// a phone, and a level alone for an emulator.
fn check_picks(opts: &mut Opts) -> Result<(), String> {
    if opts.api.is_some() {
        if opts.mode == Mode::Phone || opts.phone.is_some() {
            return Err("--api picks an emulator: leave out the phone options".to_owned());
        }
        if opts.want == 0 {
            return Err("--api picks an emulator: leave out --no-device".to_owned());
        }
        opts.mode = Mode::Emulator;
        return Ok(());
    }
    let Some(pick) = &opts.phone else {
        return Ok(());
    };
    if opts.mode == Mode::Emulator {
        return Err("--serial and --model name a real phone: leave out --emulator".to_owned());
    }
    if opts.want == 0 {
        return Err("--serial and --model name a phone: leave out --no-device".to_owned());
    }
    if opts.want > 1 && matches!(pick, PhonePick::Serial(_)) {
        return Err("--serial names one phone: leave out --pair and --devices".to_owned());
    }
    opts.mode = Mode::Phone;
    Ok(())
}

impl Opts {
    /// Whether it asks for a stack and says nothing of devices: it then gets the one device a
    /// request gets by default.
    pub fn only_names_a_stack(&self) -> bool {
        self.stack
            && *self
                == Opts {
                    stack: true,
                    wait_sec: self.wait_sec,
                    ..Opts::default()
                }
    }
}

/// How long a wait of `sec` seconds (finite and not negative, as [`parse_opts`] and the config
/// leave it) runs: its seconds, up to [`LONGEST_WAIT`].
pub fn wait_span(sec: f64) -> Duration {
    Duration::try_from_secs_f64(sec).map_or(LONGEST_WAIT, |wait| wait.min(LONGEST_WAIT))
}

/// An argument read as JavaScript's `Number(text)` reads it, near enough: blank is 0, junk (or
/// nothing) is NaN.
pub fn number_arg(text: Option<&String>) -> f64 {
    let Some(text) = text else { return f64::NAN };
    let text = text.trim();
    if text.is_empty() {
        return 0.0;
    }
    if text
        .chars()
        .any(|c| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E'))
    {
        return if text.trim_start_matches(['+', '-']) == "Infinity" {
            text.parse().unwrap_or(f64::NAN)
        } else {
            f64::NAN
        };
    }
    text.parse().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(args: &[&str]) -> Result<(Opts, Vec<String>, Vec<String>), String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        parse_opts(&args).map(|(o, rest, flags)| (o, rest.to_vec(), flags))
    }

    #[test]
    fn options_stop_at_the_command_and_keep_quiet() {
        let (o, rest, flags) = opts(&[
            "--no-device",
            "--stack",
            "--quiet",
            "--keep",
            "--",
            "echo",
            "--x",
        ])
        .unwrap();
        assert_eq!(
            (o.want, o.stack, rest, flags),
            (
                0,
                true,
                vec!["echo".into(), "--x".into()],
                vec!["--quiet".to_owned(), "--keep".to_owned()]
            )
        );
        let (o, rest, _) = opts(&["--pair", "--wait", "2.5", "true"]).unwrap();
        assert_eq!(o.mode, Mode::Any);
        assert_eq!(opts(&["--phone"]).unwrap().0.mode, Mode::Phone);
        assert_eq!(opts(&["--emulator"]).unwrap().0.mode, Mode::Emulator);
        assert_eq!(
            (o.want, o.wait_sec, rest),
            (2, Some(2.5), vec!["true".to_owned()])
        );
    }

    #[test]
    fn an_unknown_flag_is_refused_by_name_and_dashes_still_end_the_options() {
        assert_eq!(
            opts(&["--abi", "x86"]).unwrap_err(),
            "unknown option --abi; devlab help"
        );
        assert_eq!(
            opts(&["--stack", "--phoen", "--", "true"]).unwrap_err(),
            "unknown option --phoen; devlab help"
        );
        assert_eq!(
            opts(&["-x", "--", "true"]).unwrap_err(),
            "unknown option -x; devlab help"
        );
        // After `--` or the command's first word, `--x` belongs to the command.
        let (_, rest, flags) = opts(&["--stack", "--", "--abi", "x86"]).unwrap();
        assert_eq!(
            (rest, flags),
            (vec!["--abi".to_owned(), "x86".to_owned()], vec![])
        );
        let (_, rest, _) = opts(&["true", "--abi"]).unwrap();
        assert_eq!(rest, vec!["true".to_owned(), "--abi".to_owned()]);
    }

    fn each(args: &[&str]) -> Result<Each, String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        parse_each(&args)
    }

    #[test]
    fn each_reads_its_command_and_items_and_hands_runs_options_on() {
        let given = each(&[
            "--own", "--model", "m346", "--jobs", "2", "--wait", "9m", "--json", "--stack", "--",
            "sh", "-c", "{}", ":::", "a b", "--jobs",
        ])
        .unwrap();
        assert_eq!(given.jobs, Some(2));
        assert!(given.json && given.opts.stack);
        assert_eq!(given.opts.mode, Mode::Phone);
        assert_eq!(given.opts.wait_sec, Some(540.0));
        assert_eq!(given.passed, ["--model", "m346", "--stack"]);
        assert_eq!(given.command, ["sh", "-c", "{}"]);
        assert_eq!(given.items, ["a b", "--jobs"]);
    }

    fn job(args: &[&str]) -> Result<Job, String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        parse_job(&args)
    }

    #[test]
    fn a_job_is_a_name_its_wait_and_the_command_after_the_dashes() {
        let given = job(&["build", "--wait", "9m", "--", "gradle", "--wait", "--"]).unwrap();
        assert_eq!(
            (given.name.as_str(), given.wait_sec),
            ("build", Some(540.0))
        );
        assert_eq!(given.command, ["gradle", "--wait", "--"]);
        assert_eq!(job(&["build", "--", "true"]).unwrap().wait_sec, None);
        assert_eq!(
            job(&["build", "--wait", "-1", "--", "true"])
                .unwrap()
                .wait_sec,
            None
        );
    }

    #[test]
    fn a_job_refuses_what_it_cannot_run() {
        for args in [
            &[][..],
            &["--", "true"],
            &["--wait", "1", "--", "true"],
            &["", "--", "true"],
            &["build"],
            &["build", "true"],
            &["build", "--"],
            &["build", "--wait", "1", "2", "--", "true"],
        ] {
            assert_eq!(
                job(args).unwrap_err(),
                "devlab job <name> [--wait SEC] -- <cmd...>",
                "{args:?}"
            );
        }
        assert_eq!(
            job(&["build", "--stack", "--", "true"]).unwrap_err(),
            "unknown option --stack; devlab help"
        );
        assert_eq!(
            job(&["build", "--wait", "soon", "--", "true"]).unwrap_err(),
            WAIT_REFUSAL
        );
        assert!(job(&["a\nb", "--", "true"]).is_err());
    }

    #[test]
    fn each_refuses_what_it_cannot_run_and_run_knows_none_of_its_options() {
        for args in [
            &["--", "true"][..],
            &["--", "true", ":::"],
            &[":::", "a"],
            &["--keep", "--", "true", ":::", "a"],
            &["--jobs", "0", "--", "true", ":::", "a"],
            &["--jobs", "--", "true", ":::", "a"],
            &["--", "true", ":::", "a", ":::", "b"],
        ] {
            assert!(each(args).is_err(), "{args:?}");
        }
        for flag in ["--jobs", "--json"] {
            assert_eq!(
                opts(&[flag, "--", "true"]).unwrap_err(),
                format!("unknown option {flag}; devlab help")
            );
        }
        assert!(opts(&["--own", "--", "true"]).unwrap().0.own);
    }

    #[test]
    fn a_named_phone_asks_for_a_phone_and_refuses_what_rules_it_out() {
        let (o, rest, _) = opts(&["--serial", "R1", "--", "true"]).unwrap();
        assert_eq!(
            (o.mode, o.want, o.phone, rest),
            (
                Mode::Phone,
                1,
                Some(PhonePick::Serial("R1".to_owned())),
                vec!["true".to_owned()]
            )
        );
        let (o, _, _) = opts(&["--phone", "--pair", "--model", "sm-m346b"]).unwrap();
        assert_eq!(
            (o.mode, o.want, o.phone),
            (
                Mode::Phone,
                2,
                Some(PhonePick::Model("sm-m346b".to_owned()))
            )
        );
        assert_eq!(
            opts(&["--serial", "--", "true"]).unwrap_err(),
            "--serial takes the serial of a phone; devlab check lists them"
        );
        for bad in [
            &["--model"][..],
            &["--serial", "R1", "--model", "x"],
            &["--serial", "R1", "--emulator"],
            &["--no-device", "--model", "x"],
            &["--serial", "R1", "--pair"],
        ] {
            assert!(opts(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_api_level_asks_for_an_emulator() {
        for args in [&["--api", "34"][..], &["--emulator", "--api", "34"]] {
            let (o, _, _) = opts(args).unwrap();
            assert_eq!((o.mode, o.api), (Mode::Emulator, Some(34)), "{args:?}");
        }
        for bad in [
            &["--api"][..],
            &["--api", "android-34"],
            &["--api", "34", "--phone"],
            &["--api", "34", "--serial", "R1"],
            &["--api", "34", "--no-device"],
        ] {
            assert!(opts(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_bad_count_or_wait_is_refused() {
        assert_eq!(
            opts(&["--devices", "two"]).unwrap_err(),
            "--devices takes a whole number"
        );
        assert_eq!(
            opts(&["--devices", "1.5"]).unwrap_err(),
            "--devices takes a whole number"
        );
        assert_eq!(
            opts(&["--devices"]).unwrap_err(),
            "--devices takes a whole number"
        );
        for bad in [
            "soon", "-2", "-0.5", "-1.5", "-1s", "-1m", "nan", "Infinity", "1e999",
        ] {
            assert!(opts(&["--wait", bad]).unwrap_err() == WAIT_REFUSAL, "{bad}");
        }
        assert_eq!(opts(&["--wait", " 7 "]).unwrap().0.wait_sec, Some(7.0));
    }

    #[test]
    fn a_wait_of_minus_one_asks_for_the_configured_default() {
        for text in ["-1", " -1 ", "-1.0", "-1e0"] {
            let (o, rest, _) = opts(&["--wait", text, "--no-device", "true"]).unwrap();
            assert_eq!(
                (o.wait_sec, rest),
                (None, vec!["true".to_owned()]),
                "{text:?}"
            );
        }
        // A later --wait still wins, and an earlier -1 does not stick.
        assert_eq!(
            opts(&["--wait", "-1", "--wait", "5"]).unwrap().0.wait_sec,
            Some(5.0)
        );
        assert_eq!(
            opts(&["--wait", "5", "--wait", "-1"]).unwrap().0.wait_sec,
            None
        );
    }

    #[test]
    fn a_wait_takes_the_duration_grammar_and_bare_numbers_as_devlab_read_them() {
        for (text, sec) in [
            ("9m", 540.0),
            ("90s", 90.0),
            ("1h", 3600.0),
            ("0s", 0.0),
            ("2.5", 2.5),
            (" 7 ", 7.0),
            ("1e3", 1000.0),
            ("", 0.0),
        ] {
            assert_eq!(
                opts(&["--wait", text]).unwrap().0.wait_sec,
                Some(sec),
                "{text:?}"
            );
        }
        for bad in ["9x", "1.5m", "m", "-1m", "9 m"] {
            assert_eq!(opts(&["--wait", bad]).unwrap_err(), WAIT_REFUSAL, "{bad:?}");
        }
    }

    #[test]
    fn a_wait_runs_its_seconds_up_to_a_year() {
        assert_eq!(wait_span(0.0), Duration::ZERO);
        assert_eq!(wait_span(2.5), Duration::from_millis(2500));
        assert_eq!(wait_span(31_536_000.0), Duration::from_secs(31_536_000));
        assert_eq!(wait_span(31_536_001.0), Duration::from_secs(31_536_000));
        assert_eq!(wait_span(1e19), Duration::from_secs(31_536_000));
    }
}
