//! The rules Claude Code's hooks apply (spec #1, "Hooks").
//!
//! Each rule is a pure function of the hook's input, so a table can drive it. The binary reads
//! stdin, asks the rule, and answers in Claude Code's hook protocol. A rule that needs the
//! outside world, such as the staged diff, hands back what it needs instead of fetching it.

mod guard;
mod harness;
mod js;
mod kill;
mod private;
mod scope;
pub(crate) mod shell;

pub use harness::{Places, expand_tilde, harness_write, unattended_op, worktree_ssh};
pub use js::given;
pub use kill::{Process, Processes, guarded_kill};
pub use private::{
    AddressList, Changes, Patch, Sent, Staged, Tag, address_list, mentions_private,
    private_address, pushed_address,
};

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use serde_json::{Map, Value};

use crate::name::old_variable;
use crate::trial::names_max;
use scope::{Scope, Values};
use shell::Part;

/// The variable that lets one call use a JavaScript package manager: set in the environment the
/// hook runs in, or in front of the command itself.
pub const ESCAPE: &str = "GANTRY_ALLOW_NPM";

/// The time a `git push` is given unless `[guard] push_timeout_ms` says: the pre-push hook runs
/// verify, which outlasts the Bash tool's cap on a busy host.
pub const DEFAULT_PUSH_TIMEOUT_MS: u64 = 900_000;

/// What the pre-tool hook decides about a tool call.
#[derive(Debug, PartialEq, Eq)]
pub enum PreTool {
    Allow,
    /// Refuse the call; the line says what to do instead.
    Block(String),
    /// The call commits or pushes: the caller checks what each adds, the staged diff of a commit
    /// with [`private_address`] and the commits a push sends with [`pushed_address`], and
    /// blocks the call if one leaks. The line beside it is context for the model when the call
    /// goes through.
    Check(Vec<GitAction>, Option<String>),
}

/// A commit or push in a command, and what to check for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitAction {
    /// The directory it runs in, relative to the call's working directory (`cd`, `pushd`,
    /// `env -C` and `git -C`).
    pub dir: Option<String>,
    /// The repository and working tree git was pointed at (`--git-dir`, `--work-tree`,
    /// `GIT_DIR`, `GIT_WORK_TREE`), relative to the call's working directory too.
    pub git_dir: Option<String>,
    pub work_tree: Option<String>,
    /// It takes every tracked change along: `commit -a` or an earlier `git add -u`.
    pub tracked: bool,
    /// An earlier `git add` in the command, or the commit's own pathspecs, take more along
    /// than is staged when the hook runs: the pathspecs named, or none named for all of them.
    pub added: Option<Vec<String>>,
    /// A push, which sends commits and takes nothing staged along: what it was told to send.
    pub push: Option<Push>,
    /// What else a commit's own words and the variables of the command say of it.
    pub commit: Commit,
}

/// What a commit is made of besides what it takes along.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    /// It commits the pathspecs it names and nothing else that is staged.
    pub only: bool,
    /// The pathspecs an earlier `git add -f` named, whose ignored files are staged too; none named
    /// for all of them.
    pub forced: Option<Vec<String>>,
    /// The words that end up in the commit: its message, trailers and named author.
    pub words: Vec<String>,
    /// The files it reads its message from.
    pub files: Vec<String>,
    /// The configuration `git -c` gives that says who commits.
    pub config: Vec<String>,
    /// The variables the command sets that say who commits.
    pub variables: Vec<(String, String)>,
    /// Whether it takes another author than git would name: `--author`, or the author of the
    /// commit it amends or reuses.
    pub author_set: bool,
}

impl GitAction {
    /// The directory, repository or working tree it names that the line cannot say before it
    /// runs: one behind a variable or a command substitution, `cd -`, or `~user`. Which
    /// repository such a call works in is unknown.
    pub fn unresolved(&self) -> Option<&str> {
        [&self.dir, &self.git_dir, &self.work_tree]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .find(|path| unknowable(path))
    }
}

/// Whether a path from the line is only known when it runs (see [`GitAction::unresolved`]).
fn unknowable(path: &str) -> bool {
    let first = path.split('/').next().unwrap_or_default();
    path.contains(['$', '`']) || first == "-" || (first.starts_with('~') && first != "~")
}

/// What a `git push` was told to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Push {
    /// The remote it sends to, as named; none for the default.
    pub remote: Option<String>,
    /// What it sends; nothing for a push that only deletes.
    pub refs: Vec<PushRef>,
    /// Whether the annotated tags of what it sends go too: `--follow-tags` or
    /// `--no-follow-tags`; none leaves it to the config.
    pub follow_tags: Option<bool>,
    /// Whether it turns the pre-push hook off: `--no-verify`, or a `core.hooksPath` from git's
    /// own `-c` or `--config-env`.
    pub unhooked: bool,
}

/// One thing a push sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushRef {
    /// The current branch, where the config sends it: a push that names no refspec.
    Current,
    /// `src[:dst]`: the commit `src` names, to the remote branch `dst`, or by default the
    /// one `src` names.
    Ref { src: String, dst: Option<String> },
    /// Every local branch: `--all`, `--branches`, `--mirror`, a pattern, or `:`, which sends those
    /// the remote has too.
    Branches,
    /// Every tag: `--tags`, `--mirror` or a pattern under `refs/tags/`.
    Tags,
    /// Every ref a pattern matches that could be neither, such as a note: `refs/notes/*`, or
    /// `refs/*`, which `--mirror` sends.
    Matching(String),
}

/// The pre-tool rules over Claude Code's hook input. `escape` says the escape variable is set
/// in the hook's own environment. `push_timeout` gives the time a `git push` needs (see
/// [`DEFAULT_PUSH_TIMEOUT_MS`]); it is asked only of a call that pushes.
pub fn pre_tool(input: &Value, escape: bool, push_timeout: impl FnOnce() -> u64) -> PreTool {
    let tool = input.get("tool_name").and_then(Value::as_str);
    let params = input.get("tool_input");
    let text = |key: &str| params?.get(key)?.as_str();
    match tool {
        // Monitor runs a shell command too.
        Some(tool @ ("Bash" | "Monitor")) => {
            let Some(command) = text("command") else {
                return PreTool::Allow;
            };
            let reason = package_manager(command, escape)
                .or_else(|| machine_wide_kill(command))
                .or_else(|| guard::shell_trap(command));
            if let Some(reason) = reason {
                return PreTool::Block(reason);
            }
            let timeout = params
                .and_then(|p| p.get("timeout"))
                .and_then(Value::as_u64);
            let background = params
                .and_then(|p| p.get("run_in_background"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match git_actions(command) {
                actions if actions.is_empty() => PreTool::Allow,
                actions => {
                    if let Some(reason) = guard::unhooked_push(&actions) {
                        return PreTool::Block(reason);
                    }
                    let hint = match tool {
                        // The hint is about a time limit Monitor doesn't have.
                        "Monitor" => None,
                        // Nothing in the background has a timeout to outlast.
                        _ if background => None,
                        _ if made_by_script(input) => {
                            guard::script_hint(&actions, timeout, push_timeout)
                        }
                        _ => guard::bash_hint(&actions, timeout, push_timeout),
                    };
                    PreTool::Check(actions, hint)
                }
            }
        }
        Some("REPL") => {
            let Some(code) = text("code") else {
                return PreTool::Allow;
            };
            if let Some(reason) = repl_misuse(code).or_else(|| guard::repl_trap(code, escape)) {
                return PreTool::Block(reason);
            }
            match script_actions(code, &|_| None) {
                actions if actions.is_empty() => PreTool::Allow,
                // Each call the script makes comes here too, with the timeout it really has.
                actions => PreTool::Check(actions, None),
            }
        }
        // A call a script makes comes here as this one does.
        Some("Agent") if names_max(None, text("effort")) => PreTool::Block(MAX_EFFORT.to_owned()),
        _ => PreTool::Allow,
    }
}

/// Why the pre-tool hook refuses an `Agent` call that asks for max effort.
const MAX_EFFORT: &str =
    "No agent runs at max effort: pass this Agent call effort low, medium, high or xhigh.";

/// The ids Claude Code gives the calls a REPL script makes, in a terminal session and in a headless
/// one. The model's own calls have `toolu_01…`.
const SCRIPT_CALL_IDS: &[&str] = &["repl_", "toolu_cc_"];

/// Whether a REPL script made the call, not the model.
fn made_by_script(input: &Value) -> bool {
    input["tool_use_id"]
        .as_str()
        .is_some_and(|id| SCRIPT_CALL_IDS.iter().any(|prefix| id.starts_with(prefix)))
}

/// The context for a call that asks GitHub for the jobs of many workflow runs, one call a run.
pub const RUN_JOBS: &str = "one GitHub call per run can use up the hour's API limit for every agent; gantry stats jobs --repo <repo> --since <date> lists the CI jobs the daemon already has (180 days: run, branch, name, runner, times, conclusion) and asks GitHub nothing.";

/// Whether a call [`RUN_JOBS`] is for.
pub fn run_jobs_loop(input: &Value) -> bool {
    let (key, repl) = match input["tool_name"].as_str() {
        Some("Bash" | "Monitor") => ("command", false),
        Some("REPL") => ("code", true),
        _ => return false,
    };
    input["tool_input"][key]
        .as_str()
        .is_some_and(|text| guard::run_jobs_loop(text, repl))
}

/// What the JavaScript REPL lacks, with the fix for each.
const REPL_LACKS: &[(&str, &str)] = &[
    (
        "process",
        "read the environment with $`printenv NAME`, run commands with $`cmd`, and finish by returning a value",
    ),
    (
        "require",
        "there is no require or import; use the globals $, file, edit, write and tools.*, or run a script with $`bun x.ts`",
    ),
    (
        "BASH_REMATCH",
        "that is bash; match in JavaScript with const m = text.match(/(re)/)",
    ),
];

/// The refusal for a REPL script that uses a bash or Node idiom the REPL doesn't have.
pub fn repl_misuse(code: &str) -> Option<String> {
    let names: Vec<&'static str> = REPL_LACKS.iter().map(|(name, _)| *name).collect();
    let found = js::first_use(code, &names)?;
    let fix = REPL_LACKS.iter().find(|(name, _)| *name == found.name)?.1;
    Some(format!(
        "REPL line {}: {} does not exist here; {fix}.",
        found.line, found.name
    ))
}

/// Why the permission-request hook denies a command, and how to write it so that no dialog opens.
pub const UNCHECKED: &str = "Claude Code could not check what this command removes or runs, and nobody answers its approval dialog: name the target as a literal absolute path, or fix the quoting, then run it again.";

/// The most characters of a command a `dialog` event keeps.
const DIALOG_COMMAND_CHARS: usize = 120;

/// An approval dialog the permission-request hook answers, as its `dialog` event tells it. A
/// field the input lacks is empty.
#[derive(Debug, PartialEq, Eq)]
pub struct Dialog {
    pub session: String,
    pub agent_type: String,
    /// The start of the command.
    pub command: String,
}

/// The permission-request rule over Claude Code's hook input: the dialog a shell command would
/// open, which the hook denies with [`UNCHECKED`]. None for any other tool, such as
/// AskUserQuestion: its dialog is for the owner.
pub fn dialog(input: &Value) -> Option<Dialog> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or("").to_owned();
    if !matches!(input.get("tool_name")?.as_str()?, "Bash" | "Monitor") {
        return None;
    }
    let command = text(input.get("tool_input").and_then(|i| i.get("command")));
    Some(Dialog {
        session: text(input.get("session_id")),
        agent_type: text(input.get("agent_type")),
        command: command.chars().take(DIALOG_COMMAND_CHARS).collect(),
    })
}

/// The most characters of a tool result the post-tool hook lets pass without a word. The REPL
/// itself cuts each part of its result at 30k, so a limit near that only speaks to the large ones.
pub const RESULT_LIMIT: usize = 20_000;

/// The post-tool rule over Claude Code's hook input: one line for a result with over
/// [`RESULT_LIMIT`] characters of text the model read, worded as a fact about it (Claude Code hands it to the model
/// beside the result, and advises facts over orders).
pub fn post_tool(input: &Value) -> Option<String> {
    // A write tool's response can hold the whole file, none of which the model is shown.
    let tool = input.get("tool_name").and_then(Value::as_str);
    if tool.is_some_and(|tool| harness::WRITE_TOOLS.contains(&tool)) {
        return None;
    }
    let chars = text_chars(input.get("tool_response")?);
    (chars > RESULT_LIMIT).then(|| {
        format!(
            "That result was {chars} characters; results this size read cheaper in slices: locate with rg -n and read the line range, or keep it in a REPL variable and return a slice."
        )
    })
}

/// The characters of every string of text in a tool's response, whatever its shape.
fn text_chars(response: &Value) -> usize {
    match response {
        Value::String(text) => text.chars().count(),
        Value::Array(items) => items.iter().map(text_chars).sum(),
        Value::Object(fields) if !holds_media(fields) => fields.values().map(text_chars).sum(),
        _ => 0,
    }
}

/// Whether an object of a response is an image's or a PDF's data: `type` says so, or `isImage`
/// on a `Bash` result.
fn holds_media(fields: &Map<String, Value>) -> bool {
    matches!(
        fields.get("type").and_then(Value::as_str),
        Some("image" | "pdf")
    ) || fields.get("isImage") == Some(&Value::Bool(true))
}

/// How long a subagent's final report may be. A field left out sets no limit on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Template {
    pub max_lines: Option<usize>,
    pub max_chars: Option<usize>,
}

/// The report templates: one for every agent, and one for an agent type, which takes over
/// each field it sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Templates {
    pub default: Template,
    pub agents: BTreeMap<String, Template>,
}

impl Templates {
    fn for_agent(&self, agent: &str) -> Template {
        let own = self.agents.get(agent).copied().unwrap_or_default();
        Template {
            max_lines: own.max_lines.or(self.default.max_lines),
            max_chars: own.max_chars.or(self.default.max_chars),
        }
    }
}

/// The subagent-stop rule over Claude Code's hook input: the line that sends a report longer
/// than its template back to the subagent. `sent_back` says this hook sent the agent back
/// before: when that is why it is still going (`stop_hook_active`), it is let go, so a
/// template it can't meet never loops. One kept going by another hook still meets the template.
pub fn subagent_stop(input: &Value, templates: &Templates, sent_back: bool) -> Option<String> {
    let continued = input.get("stop_hook_active").and_then(Value::as_bool) == Some(true);
    if continued && sent_back {
        return None;
    }
    let report = input.get("last_assistant_message")?.as_str()?.trim();
    let agent = input
        .get("agent_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let template = templates.for_agent(agent);
    let lines = report.lines().count();
    let chars = report.chars().count();
    let (what, was, limit) = match (template.max_lines, template.max_chars) {
        (Some(limit), _) if lines > limit => ("lines", lines, limit),
        (_, Some(limit)) if chars > limit => ("characters", chars, limit),
        _ => return None,
    };
    Some(format!(
        "Your report is {was} {what}; its template allows {limit}. Send it again within the template: keep every change you made and anything that failed, that you assumed or that you did not check, and leave out routine steps."
    ))
}

/// Where the shell that runs a command line is, as far as the line says: its directory (none
/// for the call's own) and its `pushd` stack.
#[derive(Clone, Default)]
struct Place {
    cwd: Option<String>,
    pushed: Vec<Option<String>>,
}

/// Follows the directory each command of a command line runs in.
#[derive(Default)]
struct Directories {
    here: Place,
    /// Where the current and-or list started: `&` sends the whole list to a child.
    list: Place,
    /// Where each child that is still running started, and its and-or list.
    outer: Vec<(Place, Place)>,
    /// Where the shell was before the last command, when that moved it: a `|` after it puts it
    /// in a child, so it moved nothing.
    before_move: Option<Place>,
    /// The command after a `|` runs in a child too.
    piped: bool,
}

impl Directories {
    /// Takes in a piece of the line that is no command.
    fn part(&mut self, part: &Part) {
        match part {
            Part::Command(_) => return,
            Part::Enter => {
                self.outer.push((self.here.clone(), self.list.clone()));
                self.list = self.here.clone();
            }
            Part::Leave => {
                if let Some((here, list)) = self.outer.pop() {
                    (self.here, self.list) = (here, list);
                }
            }
            Part::Pipe => {
                if let Some(before) = self.before_move.take() {
                    self.here = before;
                }
                self.piped = true;
                return;
            }
            Part::Background => {
                self.here = self.list.clone();
            }
            Part::Sequence => self.list = self.here.clone(),
        }
        (self.before_move, self.piped) = (None, false);
    }

    /// Takes in a command, none for one that runs no program: true when it was `cd`, `pushd`
    /// or `popd`.
    fn command(&mut self, call: Option<&shell::Invocation>) -> bool {
        let in_child = std::mem::take(&mut self.piped);
        self.before_move = None;
        let Some(call) = call else {
            return false;
        };
        let before = self.here.clone();
        let target = call
            .args
            .iter()
            .find(|arg| !arg.starts_with(['-', '+']))
            .map(|target| join(before.cwd.as_deref(), target));
        let here = &mut self.here;
        match call.program {
            // A bare `cd` goes home; `cd -` somewhere the line doesn't say.
            "cd" if call.args.is_empty() => here.cwd = Some("~".to_owned()),
            "cd" if call.args.iter().any(|arg| arg == "-") => here.cwd = Some("-".to_owned()),
            "cd" => here.cwd = target,
            "pushd" => match target {
                Some(target) => here.pushed.push(here.cwd.replace(target)),
                // A bare `pushd` swaps the top two.
                None => {
                    if let Some(top) = here.pushed.pop() {
                        here.pushed.push(std::mem::replace(&mut here.cwd, top));
                    }
                }
            },
            "popd" => {
                if let Some(top) = here.pushed.pop() {
                    here.cwd = top;
                }
            }
            _ => return false,
        }
        if in_child {
            self.here = before;
        } else {
            self.before_move = Some(before);
        }
        true
    }
}

/// The commits and pushes a command runs, each once.
pub fn git_actions(command: &str) -> Vec<GitAction> {
    actions_of(command, all_parts(&shell::line(command)))
}

/// The commits and pushes the `$` calls of a REPL script run, each once. `earlier` gives the text
/// that a variable the script does not set holds, when it is known.
pub fn script_actions(code: &str, earlier: &dyn Fn(&str) -> Option<String>) -> Vec<GitAction> {
    let mut text = String::new();
    let mut parts = Vec::new();
    for (cwd, command) in js::filled_calls(code, earlier) {
        // Each call has a shell of its own.
        parts.push(Part::Enter);
        if let Some(cwd) = cwd {
            parts.extend([Part::Command(vec!["cd".to_owned(), cwd]), Part::Sequence]);
        }
        parts.extend(all_parts(&shell::line(&command)));
        parts.push(Part::Leave);
        text.push_str(&command);
        text.push('\n');
    }
    actions_of(&text, parts)
}

/// The commits and pushes in `parts`, the pieces of `command`, each once.
fn actions_of(command: &str, parts: Vec<Part>) -> Vec<GitAction> {
    /// What the command has staged so far in one repository.
    #[derive(Default)]
    struct Staged {
        tracked: bool,
        added: Option<Vec<String>>,
        forced: Option<Vec<String>>,
    }
    let mut dirs = Directories::default();
    let mut scope = Scope::new(Values::default());
    let mut staged: BTreeMap<[Option<String>; 3], Staged> = BTreeMap::new();
    let mut actions: Vec<GitAction> = Vec::new();
    for part in parts {
        let Part::Command(words) = &part else {
            dirs.part(&part);
            scope.part(&part);
            continue;
        };
        let call = shell::invocation(words);
        scope.enter(words);
        let seen = call
            .as_ref()
            .filter(|call| call.program == "git")
            .map(|call| scope.now.seen_by(call))
            .unwrap_or_default();
        scope.leave(words);
        if dirs.command(call.as_ref()) {
            continue;
        }
        let Some(call) = call.filter(|call| call.program == "git") else {
            continue;
        };
        let mut dir = dirs.here.cwd.clone();
        for next in &call.chdir {
            dir = Some(join(dir.as_deref(), next));
        }
        let git = GitGlobals::of(call.args, &seen, dir);
        let Some((sub, args)) = git.rest.split_first() else {
            continue;
        };
        let here = staged
            .entry([git.dir.clone(), git.git_dir.clone(), git.work_tree.clone()])
            .or_default();
        match sub.as_str() {
            "add" | "stage" => {
                let AddArgs {
                    all,
                    update,
                    force,
                    paths,
                } = add_args(args);
                // Pathspecs narrow `-u` and `-A` to themselves.
                if update && !all && paths.is_empty() {
                    here.tracked = true;
                } else {
                    if force {
                        stage_more(&mut here.forced, paths.clone());
                    }
                    stage_more(&mut here.added, paths);
                }
            }
            "commit" | "push" => {
                let mut added = here.added.clone();
                let mut tracked = here.tracked;
                let mut push = None;
                let mut commit = Commit::default();
                if sub == "commit" {
                    let own = commit_args(args);
                    tracked |= own.all;
                    let only = own.paths.as_ref().is_some_and(|paths| !paths.is_empty())
                        && !own.all
                        && !own.include;
                    if only {
                        (tracked, added) = (false, None);
                    }
                    if let Some(paths) = own.paths {
                        stage_more(&mut added, paths);
                    }
                    commit = Commit {
                        only,
                        forced: here.forced.clone(),
                        words: own.words,
                        files: own.files,
                        config: git.config,
                        variables: identity_variables(&seen),
                        author_set: own.author_set,
                    };
                    // `-F -` reads the message from the line itself, or from what feeds it.
                    if commit
                        .files
                        .iter()
                        .any(|file| file == "-" || file == "/dev/stdin")
                    {
                        commit.words.push(command.to_owned());
                    }
                } else {
                    (tracked, added) = (false, None);
                    let mut sent = push_args(args);
                    sent.unhooked |= git.hooks_path;
                    push = Some(sent);
                }
                let action = GitAction {
                    dir: git.dir,
                    git_dir: git.git_dir,
                    work_tree: git.work_tree,
                    tracked,
                    added,
                    push,
                    commit,
                };
                if !actions.contains(&action) {
                    actions.push(action);
                }
            }
            _ => {}
        }
    }
    actions
}

/// The long option of `lists` that git takes `name` for, as any start of one stands for it; `name`
/// itself when it starts none or several.
fn in_full<'a>(name: &'a str, lists: &[&[&'a str]]) -> &'a str {
    let starts = || {
        lists
            .iter()
            .copied()
            .flatten()
            .filter(|long| long.starts_with(name))
    };
    match starts().count() {
        1 => starts().next().unwrap_or(&name),
        _ => name,
    }
}

/// Adds `paths` to what is staged, where no paths are all of them, and so is an empty list.
fn stage_more(added: &mut Option<Vec<String>>, paths: Vec<String>) {
    match added {
        Some(have) if have.is_empty() => {}
        _ if paths.is_empty() => *added = Some(Vec::new()),
        _ => added.get_or_insert_with(Vec::new).extend(paths),
    }
}

/// What `git add` was told: whether `-A`, `-u` and `-f`, and the pathspecs.
struct AddArgs {
    all: bool,
    update: bool,
    force: bool,
    paths: Vec<String>,
}

/// The long options of `git add` that say what it stages.
const ADD_LONG: &[&str] = &["--all", "--update", "--force", "--pathspec-from-file"];

fn add_args(args: &[String]) -> AddArgs {
    let (mut all, mut update, mut force) = (false, false, false);
    let mut paths = Vec::new();
    let mut from_file = false;
    let mut value_next = false;
    let mut options_end = false;
    for arg in args {
        if std::mem::take(&mut value_next) {
            continue;
        }
        if options_end || !arg.starts_with('-') {
            paths.push(arg.clone());
        } else if arg == "--" {
            options_end = true;
        } else {
            let (name, value) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(n, v)| (n, Some(v)));
            let name = in_full(name, &[ADD_LONG]);
            all |= name == "--all" || is_short_flag(arg, 'A');
            update |= name == "--update" || is_short_flag(arg, 'u');
            force |= name == "--force" || is_short_flag(arg, 'f');
            from_file |= name == "--pathspec-from-file";
            value_next = name == "--pathspec-from-file" && value.is_none();
        }
    }
    if from_file {
        // The file could name any.
        paths.clear();
    }
    AddArgs {
        all,
        update,
        force,
        paths,
    }
}

/// What `git commit` was told that changes what it takes along or what it says.
#[derive(Default)]
struct CommitArgs {
    /// `-a`: every tracked change.
    all: bool,
    /// `-i`: what is staged goes along with the pathspecs.
    include: bool,
    /// The working tree of these pathspecs; none listed for `--pathspec-from-file`, which could
    /// name any.
    paths: Option<Vec<String>>,
    /// The values of `-m`, `--message`, `--trailer` and `--author`.
    words: Vec<String>,
    /// The values of `-F` and `--file`.
    files: Vec<String>,
    /// `--author`, or the author of another commit: `--amend`, `-C` or `-c`.
    author_set: bool,
}

/// The short options of `git commit` that take a value, attached or as the next word.
const COMMIT_SHORT_VALUES: &[char] = &['m', 'F', 'C', 'c', 't'];
/// Its short options whose value, if any, is attached.
const COMMIT_SHORT_OPTIONAL: &[char] = &['S', 'u'];
/// Its long options that take the next word as their value when no `=` gives it.
const COMMIT_LONG_VALUES: &[&str] = &[
    "message",
    "file",
    "reuse-message",
    "reedit-message",
    "author",
    "date",
    "template",
    "fixup",
    "squash",
    "cleanup",
    "trailer",
    "pathspec-from-file",
];

/// Its other long options that say what it takes along.
const COMMIT_LONG: &[&str] = &["all", "include", "amend", "reset-author"];

impl CommitArgs {
    /// Takes the value of the option `name`, the long one or the short one's long name.
    fn value(&mut self, name: &str, value: &str) {
        match name {
            "message" | "trailer" => self.words.push(value.to_owned()),
            "author" => {
                self.words.push(value.to_owned());
                self.author_set = true;
            }
            "file" => self.files.push(value.to_owned()),
            "reuse-message" | "reedit-message" => self.author_set = true,
            _ => {}
        }
    }
}

fn commit_args(args: &[String]) -> CommitArgs {
    let mut said = CommitArgs::default();
    let mut paths: Vec<String> = Vec::new();
    let mut from_file = false;
    let (mut amend, mut reset_author) = (false, false);
    // The option whose value is the next word.
    let mut value_of: Option<&str> = None;
    let mut options_end = false;
    for arg in args {
        if let Some(name) = value_of.take() {
            said.value(name, arg);
        } else if options_end || !arg.starts_with('-') || arg == "-" {
            paths.push(arg.clone());
        } else if arg == "--" {
            options_end = true;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = long
                .split_once('=')
                .map_or((long, None), |(n, v)| (n, Some(v)));
            let name = in_full(name, &[COMMIT_LONG, COMMIT_LONG_VALUES]);
            said.all |= name == "all";
            said.include |= name == "include";
            amend |= name == "amend";
            reset_author |= name == "reset-author";
            from_file |= name == "pathspec-from-file";
            match value {
                Some(value) => said.value(name, value),
                None => {
                    value_of = COMMIT_LONG_VALUES
                        .iter()
                        .copied()
                        .find(|long| *long == name)
                }
            }
        } else {
            for (at, flag) in arg.char_indices().skip(1) {
                said.all |= flag == 'a';
                said.include |= flag == 'i';
                if COMMIT_SHORT_VALUES.contains(&flag) {
                    let name = match flag {
                        'm' => "message",
                        'F' => "file",
                        'C' => "reuse-message",
                        'c' => "reedit-message",
                        _ => "template",
                    };
                    // The rest of the word is the value, or else the next word is.
                    match &arg[at + flag.len_utf8()..] {
                        "" => value_of = Some(name),
                        value => said.value(name, value),
                    }
                    break;
                }
                if COMMIT_SHORT_OPTIONAL.contains(&flag) {
                    break;
                }
            }
        }
    }
    said.author_set |= amend && !reset_author;
    said.paths = if from_file {
        Some(Vec::new())
    } else {
        (!paths.is_empty()).then_some(paths)
    };
    said
}

/// The variables a git command sees that say who commits, by themselves or as configuration
/// (`GIT_CONFIG_COUNT`, `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_GLOBAL`).
fn identity_variables(seen: &Values) -> Vec<(String, String)> {
    let kinds = ["GIT_AUTHOR_", "GIT_COMMITTER_", "GIT_CONFIG_"];
    seen.said()
        .filter(|(name, _)| *name == "EMAIL" || kinds.iter().any(|kind| name.starts_with(kind)))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// The long options of `git push` that take the next word as their value when no `=` gives it.
const PUSH_LONG_VALUES: &[&str] = &["repo", "push-option", "receive-pack", "exec"];
/// Its other long options that say what it sends, or that its hook does not run.
const PUSH_LONG: &[&str] = &[
    "all",
    "branches",
    "tags",
    "follow-tags",
    "no-follow-tags",
    "mirror",
    "delete",
    "no-verify",
];

/// What `git push` was told to send: its remote, then its refspecs, and the options that send
/// more, delete or skip the hook.
fn push_args(args: &[String]) -> Push {
    let mut remote = None;
    let mut specs: Vec<&str> = Vec::new();
    let (mut branches, mut tags, mut delete) = (false, false, false);
    let mut follow_tags = None;
    let mut unhooked = false;
    let mut skip_next = false;
    let mut options_end = false;
    for (at, arg) in args.iter().enumerate() {
        if std::mem::take(&mut skip_next) {
            continue;
        }
        if options_end || !arg.starts_with('-') {
            if remote.is_none() {
                remote = Some(arg.clone());
            } else {
                specs.push(arg);
            }
        } else if arg == "--" {
            options_end = true;
        } else if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = long
                .split_once('=')
                .map_or((long, None), |(n, v)| (n, Some(v)));
            let name = in_full(name, &[PUSH_LONG, PUSH_LONG_VALUES]);
            match name {
                "all" | "branches" => branches = true,
                "tags" => tags = true,
                "follow-tags" => follow_tags = Some(true),
                "no-follow-tags" => follow_tags = Some(false),
                "mirror" => specs.push("refs/*"),
                "delete" => delete = true,
                "no-verify" => unhooked = true,
                "repo" => {
                    let given = value
                        .map(str::to_owned)
                        .or_else(|| args.get(at + 1).cloned());
                    remote = remote.or(given);
                }
                _ => {}
            }
            skip_next = value.is_none() && PUSH_LONG_VALUES.contains(&name);
        } else {
            for (at, flag) in arg.char_indices().skip(1) {
                delete |= flag == 'd';
                if flag == 'o' {
                    // The rest of the word is the value, or else the next word is.
                    skip_next = at + flag.len_utf8() == arg.len();
                    break;
                }
            }
        }
    }
    let mut refs = Vec::new();
    let mut more = |sent: PushRef| {
        if !refs.contains(&sent) {
            refs.push(sent);
        }
    };
    if !delete {
        for spec in &specs {
            let spec = spec.strip_prefix('+').unwrap_or(spec);
            let (src, dst) = spec
                .split_once(':')
                .map_or((spec, None), |(s, d)| (s, Some(d)));
            if spec == ":" {
                more(PushRef::Branches);
            } else if src.is_empty() {
                // `:dst` deletes dst.
            } else if unknowable(src) {
                // What it names is only known when the push runs: it could be any branch or tag.
                more(PushRef::Branches);
                more(PushRef::Tags);
            } else if src.contains('*') {
                // `refs/*` takes both.
                if !src.starts_with("refs/tags/") {
                    more(PushRef::Branches);
                }
                if !src.starts_with("refs/heads/") {
                    more(PushRef::Tags);
                }
                if !src.starts_with("refs/heads/") && !src.starts_with("refs/tags/") {
                    more(PushRef::Matching(src.to_owned()));
                }
            } else {
                more(PushRef::Ref {
                    src: src.to_owned(),
                    dst: dst.map(str::to_owned),
                });
            }
        }
        if branches {
            more(PushRef::Branches);
        }
        if tags {
            more(PushRef::Tags);
        }
        if specs.is_empty() && !branches && !tags {
            more(PushRef::Current);
        }
    }
    Push {
        remote,
        refs,
        follow_tags,
        unhooked,
    }
}

/// `next` as seen from `base`: an absolute path stands alone, and so does one from the home
/// directory, which `$HOME` names as well as `~` does.
fn join(base: Option<&str>, next: &str) -> String {
    let next = ["$HOME", "${HOME}"]
        .iter()
        .find_map(|home| next.strip_prefix(home))
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .map_or(Cow::Borrowed(next), |rest| Cow::Owned(format!("~{rest}")));
    match base {
        Some(base) if !next.starts_with('~') => {
            Path::new(base).join(&*next).to_string_lossy().into_owned()
        }
        _ => next.into_owned(),
    }
}

fn is_short_flag(word: &str, flag: char) -> bool {
    word.starts_with('-') && !word.starts_with("--") && word.contains(flag)
}

/// Where a git invocation works, from git's own options (`-C dir`, `--git-dir`, `-c k=v`,
/// `--no-pager`) and its variables, and the subcommand with its arguments after them.
struct GitGlobals<'a> {
    dir: Option<String>,
    git_dir: Option<String>,
    work_tree: Option<String>,
    /// The `-c` configuration that says who commits.
    config: Vec<String>,
    /// Whether `-c` or `--config-env` gives a `core.hooksPath`.
    hooks_path: bool,
    rest: &'a [String],
}

impl<'a> GitGlobals<'a> {
    /// `args` are git's, `seen` the variables it sees, and `dir` is where the shell runs it.
    fn of(args: &'a [String], seen: &Values, mut dir: Option<String>) -> GitGlobals<'a> {
        let (mut git_dir, mut work_tree) = (None, None);
        for (name, value) in seen.said() {
            match name {
                "GIT_DIR" => git_dir = Some(value.to_owned()),
                "GIT_WORK_TREE" => work_tree = Some(value.to_owned()),
                _ => {}
            }
        }
        let mut config = Vec::new();
        let mut hooks_path = false;
        let mut at = 0;
        while let Some(arg) = args.get(at) {
            let value = args.get(at + 1).cloned();
            let setting = match arg.as_str() {
                "-c" | "--config-env" => value.as_deref(),
                _ => arg.strip_prefix("--config-env="),
            };
            hooks_path |= setting
                .and_then(|setting| setting.split('=').next())
                .is_some_and(|key| key.eq_ignore_ascii_case("core.hooksPath"));
            match arg.split_once('=') {
                _ if arg == "-C" => {
                    if let Some(next) = &value {
                        dir = Some(join(dir.as_deref(), next));
                    }
                }
                _ if arg == "--git-dir" => git_dir = value,
                _ if arg == "--work-tree" => work_tree = value,
                _ if arg == "-c" => config.extend(value.filter(|given| {
                    let key = given.to_ascii_lowercase();
                    ["user.", "author.", "committer."]
                        .iter()
                        .any(|section| key.starts_with(section))
                })),
                _ if matches!(arg.as_str(), "--namespace" | "--config-env") => {}
                Some(("--git-dir", given)) => {
                    git_dir = Some(given.to_owned());
                    at += 1;
                    continue;
                }
                Some(("--work-tree", given)) => {
                    work_tree = Some(given.to_owned());
                    at += 1;
                    continue;
                }
                _ if arg.starts_with('-') => {
                    at += 1;
                    continue;
                }
                _ => break,
            }
            at += 2;
        }
        // git changes to `-C` first, so the others are seen from there.
        let from_dir = |path: Option<String>| path.map(|p| join(dir.as_deref(), &p));
        GitGlobals {
            git_dir: from_dir(git_dir),
            work_tree: from_dir(work_tree),
            dir,
            config,
            hooks_path,
            rest: args.get(at..).unwrap_or_default(),
        }
    }
}

/// Every piece of a command line, those of its quoted command substitutions and of the scripts it
/// gives a shell included, each of these as a child of its own.
fn all_parts(line: &shell::Line) -> Vec<Part> {
    let mut all = Vec::new();
    let child = |all: &mut Vec<Part>, script: &shell::Line| {
        all.push(Part::Enter);
        all.extend(all_parts(script));
        all.push(Part::Leave);
    };
    for (at, part) in line.parts.iter().enumerate() {
        for script in line.scripts(at) {
            child(&mut all, script);
        }
        match line.script_text(at) {
            Some(script) => child(&mut all, &shell::line(script)),
            None => all.push(part.clone()),
        }
    }
    all
}

/// The JavaScript package managers bun replaces.
const PACKAGE_MANAGERS: &[&str] = &["npm", "npx", "yarn", "pnpm"];

/// The refusal for a command that runs npm, npx, yarn or pnpm without the escape.
pub fn package_manager(command: &str, escape: bool) -> Option<String> {
    if escape {
        return None;
    }
    let found = commands(command)
        .iter()
        .find_map(|words| manager_in(words))?;
    let fix = if found == "npx" {
        "bunx".to_owned()
    } else {
        "bun install, bun run or bunx".to_owned()
    };
    Some(format!(
        "{found} is not used here: run it with {fix}, or put {ESCAPE}=1 in front of the command to use {found} this once."
    ))
}

/// The refusal for a command that kills processes by pattern: `pkill -f` and `killall` match
/// every agent's processes on the machine, and the pattern can match the caller's own shell. No
/// escape: the damage lands on other agents, not on the one that asks.
pub fn machine_wide_kill(command: &str) -> Option<String> {
    commands(command)
        .iter()
        .any(|words| {
            shell::invocation(words).is_some_and(|call| match call.program {
                "killall" => true,
                "pkill" => matches_full_command_line(call.args),
                _ => false,
            })
        })
        .then(|| {
            "pkill -f and killall reach every agent's processes on this machine; kill the PID you started (note $! when you start it, or list candidates with pgrep -af <pattern> and kill only yours)."
                .to_owned()
        })
}

/// pkill's short options that take a value: the rest of the group, or else the next word.
const PKILL_VALUE_SHORT: &str = "FGPUgOqrstu";

/// pkill's long options that take a value, which getopt matches by any unambiguous prefix.
const PKILL_VALUE_LONG: &[&str] = &[
    "cgroup",
    "euid",
    "group",
    "ns",
    "nslist",
    "older",
    "parent",
    "pgroup",
    "pidfile",
    "queue",
    "runstates",
    "session",
    "signal",
    "terminal",
    "uid",
];

/// Whether pkill's arguments include `-f` (alone or inside a group such as `-9f`) or `--full`
/// (or a prefix of it), reading the value of each option that takes one (`-u -f` names a user)
/// and stopping at a `--` that is not such a value.
fn matches_full_command_line(args: &[String]) -> bool {
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        if arg == "--" {
            return false;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, has_value) = match long.split_once('=') {
                Some((name, _)) => (name, true),
                None => (long, false),
            };
            if !name.is_empty() && "full".starts_with(name) {
                return true;
            }
            let takes = !name.is_empty()
                && PKILL_VALUE_LONG
                    .iter()
                    .any(|option| option.starts_with(name));
            if takes && !has_value {
                words.next();
            }
        } else if let Some(group) = arg.strip_prefix('-') {
            for (at, flag) in group.char_indices() {
                if flag == 'f' {
                    return true;
                }
                if PKILL_VALUE_SHORT.contains(flag) {
                    if at + flag.len_utf8() == group.len() {
                        words.next();
                    }
                    break;
                }
            }
        }
    }
    false
}

thread_local! {
    /// The last line [`commands`] read, with its commands: the rules one hook call asks each read
    /// the same line.
    static LAST_READ: RefCell<(String, Rc<[shell::Words]>)> =
        RefCell::new((String::new(), Rc::new([])));
}

/// The words of every simple command a command line runs, those inside `bash -c '…'`, a quoted
/// `"$(…)"` and a here-document a shell runs included.
fn commands(command: &str) -> Rc<[shell::Words]> {
    LAST_READ.with_borrow_mut(|(line, read)| {
        if line != command {
            let mut all = Vec::new();
            shell::line(command).commands(&mut all);
            (*line, *read) = (command.to_owned(), all.into());
        }
        Rc::clone(read)
    })
}

fn manager_in(words: &[String]) -> Option<&'static str> {
    let call = shell::invocation(words)?;
    let found = PACKAGE_MANAGERS.iter().find(|m| **m == call.program)?;
    let old = old_variable(ESCAPE);
    let escaped = call.assignments.iter().any(|a| {
        a.split_once('=').is_some_and(|(name, value)| {
            (name == ESCAPE || Some(name) == old.as_deref()) && !value.is_empty() && value != "0"
        })
    });
    (!escaped).then_some(found)
}
