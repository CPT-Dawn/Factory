//! The watched repos: their docs' paths, their hooks and worktrees, and their main.

use super::{DAY_MS, Facts, Finding, HOUR_MS, Read, age, failure, read, unread, warning};

/// A watched repo's checkout.
pub struct Repo {
    pub name: String,
    /// The paths its AGENTS.md and CLAUDE.md quote that it doesn't have, each with the file.
    pub dead_paths: Read<Vec<(String, String)>>,
    /// Whether it has a `.githooks` folder.
    pub githooks: bool,
    /// Its `core.hooksPath`.
    pub hooks_path: Read<Option<String>>,
    /// Its worktrees, its main checkout left out.
    pub worktrees: Read<Vec<Worktree>>,
    /// Its branches that had a pull request, local ones and its origin's.
    pub branches: Read<Vec<Branch>>,
}

pub struct Branch {
    pub name: String,
    /// Whether it is origin's, not a local one.
    pub on_origin: bool,
    /// Whether the daily prune deletes it by itself, once nobody used it for a day.
    pub pruned: bool,
    /// Whether a worktree has it checked out.
    pub checked_out: bool,
    /// Whether it has an open pull request.
    pub pull_open: bool,
    /// When its last pull request was merged or closed, in milliseconds since the epoch; none when
    /// it has commits that one never had.
    pub pull_ended: Option<i64>,
}

pub struct Worktree {
    pub path: String,
    /// None while it is needed.
    pub done: Read<Option<Done>>,
}

/// Why nobody needs a worktree any more, and since when, in milliseconds since the epoch.
pub enum Done {
    /// The branch it has checked out was merged.
    Merged { branch: String, at: i64 },
    /// Its HEAD is detached at a commit main has, and nobody used it since.
    Unused { since: i64 },
}

/// A CI run of a push to a repo's main.
pub struct Run {
    pub repo: String,
    pub workflow: String,
    pub sha: String,
    /// None while it runs.
    pub conclusion: Option<String>,
    /// When it was made, in milliseconds since the epoch.
    pub at: i64,
}

pub(super) fn paths(facts: &Facts) -> Vec<Finding> {
    each_repo(facts, |repo| {
        read(&repo.dead_paths, |dead| {
            dead.iter()
                .map(|(doc, path)| {
                    failure(
                        format!("{}: {doc} names `{path}`, which does not exist", repo.name),
                        "change it to where the file is now, or take it out",
                    )
                })
                .collect()
        })
    })
}

fn each_repo(facts: &Facts, look: impl Fn(&Repo) -> Vec<Finding>) -> Vec<Finding> {
    read(&facts.repos, |repos| repos.iter().flat_map(look).collect())
}

/// How long an uncommitted change, a worktree whose branch was merged or that nobody uses, or a
/// branch whose pull request ended may stay.
const LEFT_OVER_MS: i64 = DAY_MS;

pub(super) fn upkeep(facts: &Facts) -> Vec<Finding> {
    let now = facts.now;
    let mut found = each_repo(facts, |repo| {
        let mut found = Vec::new();
        match &repo.hooks_path {
            Ok(None) if repo.githooks => found.push(failure(
                format!("{} has a .githooks folder that git does not use", repo.name),
                "run `git config core.hooksPath .githooks` in it",
            )),
            Err(why) if repo.githooks => found.push(unread(why)),
            _ => {}
        }
        found.extend(read(&repo.worktrees, |worktrees| {
            worktrees
                .iter()
                .filter_map(|worktree| {
                    let (at, why) = match worktree.done.as_ref() {
                        Err(why) => return Some(unread(why)),
                        Ok(None) => return None,
                        Ok(Some(Done::Merged { branch, at })) => {
                            (*at, format!("its branch {branch} was merged"))
                        }
                        Ok(Some(Done::Unused { since })) => (
                            *since,
                            "main has its commit, and it was last used".to_owned(),
                        ),
                    };
                    (now - at > LEFT_OVER_MS).then(|| {
                        failure(
                            format!(
                                "{}: the worktree {} is left over; {why} {} ago",
                                repo.name,
                                worktree.path,
                                age(now, at)
                            ),
                            format!("run `git worktree remove {}` in the repo", worktree.path),
                        )
                    })
                })
                .collect()
        }));
        found.extend(read(&repo.branches, |branches| {
            left_over(&repo.name, branches, now).into_iter().collect()
        }));
        found
    });
    found.extend(read(&facts.harness_changes, |changes| {
        let old = changes.iter().filter(|(_, at)| now - at > LEFT_OVER_MS);
        let Some((oldest, at)) = old.clone().min_by_key(|(_, at)| *at) else {
            return Vec::new();
        };
        let more = match old.count() {
            1 => String::new(),
            n => format!(" (and {} more)", n - 1),
        };
        vec![failure(
            format!(
                "the harness checkout has {oldest}{more} uncommitted for {}",
                age(now, *at)
            ),
            "commit the change, or undo it",
        )]
    }));
    found
}

/// The branches of `repo` whose pull request was merged or closed over a day ago, in one finding.
/// One the prune deletes by itself is left out.
fn left_over(repo: &str, branches: &[Branch], now: i64) -> Option<Finding> {
    let in_use = |name: &str| {
        branches
            .iter()
            .any(|branch| branch.name == name && branch.checked_out)
    };
    let left: Vec<&Branch> = branches
        .iter()
        .filter(|branch| {
            branch.name != "main"
                && !branch.pull_open
                && branch.pull_ended.is_some_and(|at| now - at > LEFT_OVER_MS)
                && !branch.pruned
                && !in_use(&branch.name)
        })
        .collect();
    if left.is_empty() {
        return None;
    }
    let mut names: Vec<String> = left
        .iter()
        .take(3)
        .map(|branch| match branch.on_origin {
            true => format!("origin/{}", branch.name),
            false => branch.name.clone(),
        })
        .collect();
    if left.len() > names.len() {
        names.push(format!("{} more", left.len() - names.len()));
    }
    let delete = |command: &str, on_origin: bool| {
        let of_kind = left.iter().filter(|branch| branch.on_origin == on_origin);
        let names: Vec<String> = of_kind.map(|branch| shell_word(&branch.name)).collect();
        (!names.is_empty()).then(|| format!("{command} {}", names.join(" ")))
    };
    let commands = [
        delete("git branch -D", false),
        delete("git push origin --delete", true),
    ];
    let commands: Vec<String> = commands.into_iter().flatten().collect();
    Some(failure(
        format!(
            "{repo}: {} left over, the pull request merged or closed over a day ago: {}",
            match left.len() {
                1 => "1 branch is".to_owned(),
                n => format!("{n} branches are"),
            },
            names.join(", ")
        ),
        format!("run `{}` in the repo", commands.join(" && ")),
    ))
}

/// `name` as one word of a shell command: git lets a branch name hold `;`, `$` and quotes.
fn shell_word(name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./+@".contains(c);
    if name.chars().all(plain) {
        name.to_owned()
    } else {
        format!("'{}'", name.replace('\'', r"'\''"))
    }
}

/// How long a repo's main may stay red.
const RED_MS: i64 = 12 * HOUR_MS;

/// How long ago a repo's CI may have been read to say how its main is: the daemon reads it once
/// an hour.
const CI_FRESH_MS: i64 = 3 * HOUR_MS;

pub(super) fn main(facts: &Facts) -> Vec<Finding> {
    read(&facts.ci_read, |repos| {
        let (fresh, old): (Vec<_>, Vec<_>) = repos
            .iter()
            .partition(|(_, at)| at.is_some_and(|at| facts.now - at < CI_FRESH_MS));
        let mut found = Vec::new();
        if !old.is_empty() {
            let mut names: Vec<String> = old.iter().take(3).map(|(repo, _)| repo.clone()).collect();
            if old.len() > names.len() {
                names.push(format!("{} more", old.len() - names.len()));
            }
            found.push(warning(
                format!(
                    "can't tell: the CI runs of {} were not read in the last 3 hours",
                    names.join(", ")
                ),
                "run `factory stats collect`; a repo it still can't read needs `gh auth status`",
            ));
        }
        found.extend(read(&facts.main_runs, |runs| {
            fresh
                .iter()
                .filter_map(|(repo, _)| {
                    let of_repo = runs.iter().filter(|run| run.repo == *repo).collect();
                    let (workflow, since) = red(of_repo)?;
                    (facts.now - since > RED_MS).then(|| {
                        failure(
                            format!(
                                "{repo}: main is red: {workflow} has failed for {}",
                                age(facts.now, since)
                            ),
                            "read the failed run with `factory wait ci main` in the repo, and fix it",
                        )
                    })
                })
                .collect()
        }));
        found
    })
}

/// The workflow that has failed longest on main, and since when. A workflow counts while the
/// newest push ran it: one that was removed or renamed keeps its last run for good.
fn red(mut runs: Vec<&Run>) -> Option<(&str, i64)> {
    runs.sort_by_key(|run| std::cmp::Reverse(run.at));
    let head = runs.first()?.sha.as_str();
    let mut workflows: Vec<&str> = runs
        .iter()
        .filter(|run| run.sha == head)
        .map(|run| run.workflow.as_str())
        .collect();
    workflows.dedup();
    let failing_since = |workflow: &str| {
        runs.iter()
            .filter(|run| run.workflow == workflow)
            .filter_map(|run| Some((passed(run.conclusion.as_deref()?)?, run.at)))
            .take_while(|(passed, _)| !passed)
            .last()
            .map(|(_, at)| at)
    };
    workflows
        .into_iter()
        .filter_map(|workflow| Some((workflow, failing_since(workflow)?)))
        .min_by_key(|(_, since)| *since)
}

/// Whether a finished run passed; none for one that says neither, such as a cancelled one.
fn passed(conclusion: &str) -> Option<bool> {
    match conclusion {
        "success" => Some(true),
        "failure" | "timed_out" | "startup_failure" => Some(false),
        _ => None,
    }
}
