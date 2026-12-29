//! The repo paths a repo's instructions quote.

use std::sync::LazyLock;

use regex::Regex;

use super::pattern;

/// The endings that make a bare name a file's.
const ENDINGS: [&str; 20] = [
    "conf", "css", "html", "js", "json", "jsonc", "jsonl", "kt", "kts", "lock", "md", "mjs", "py",
    "rs", "sh", "sql", "toml", "ts", "tsx", "yml",
];

/// The dotfiles and dot folders a repo keeps. Any other dot and one word is a CSS class or a file
/// ending.
const DOTFILES: [&str; 36] = [
    ".agents",
    ".cargo",
    ".claude",
    ".cloudflare",
    ".codex",
    ".cursor",
    ".devcontainer",
    ".dockerignore",
    ".editorconfig",
    ".env",
    ".envrc",
    ".expo",
    ".gemini",
    ".git",
    ".gitattributes",
    ".githooks",
    ".github",
    ".gitignore",
    ".gitkeep",
    ".gitleaksignore",
    ".gitmodules",
    ".husky",
    ".idea",
    ".maestro",
    ".mailmap",
    ".npmrc",
    ".nvmrc",
    ".op",
    ".prettierignore",
    ".prettierrc",
    ".secretsignore",
    ".shellcheckrc",
    ".stow-local-ignore",
    ".stowrc",
    ".vscode",
    ".watchmanconfig",
];

/// What a sentence says of a file that a repo starts without.
const MAY_BE_ABSENT: [&str; 4] = [
    "when it exists",
    "if it exists",
    "created when",
    "created once",
];

/// The repo paths `text` quotes in backticks, each once. A span is one when it ends in a slash,
/// names a file by its ending, is a dotfile (one of [`DOTFILES`] when it is a dot and one word),
/// or starts in one of the repo's top folders (`top`): a branch (`origin/main`) and a repo
/// (`owner/name`) look like a path and are none. A span with a placeholder (`<name>`, `*`, `...`),
/// a space or a path outside the repo is skipped, and so are `.well-known`, a part of URLs, and a
/// path in a sentence that says it may not exist yet.
pub fn quoted(text: &str, top: impl Fn(&str) -> bool) -> Vec<String> {
    static SPAN: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"`(?:\./)?([A-Za-z0-9_.][A-Za-z0-9_.@+/-]*)(?::[0-9]+)?`"));
    let mut paths: Vec<String> = Vec::new();
    let sentences = text.split('\n').flat_map(|line| line.split(". "));
    let spans = sentences
        .filter(|sentence| !MAY_BE_ABSENT.iter().any(|words| sentence.contains(words)))
        .flat_map(|sentence| SPAN.captures_iter(sentence));
    for span in spans {
        let path = &span[1];
        let whole = path.trim_end_matches('/');
        let first = whole.split('/').next().unwrap_or(whole);
        let last = whole.rsplit('/').next().unwrap_or(whole);
        let is_file = last
            .rsplit_once('.')
            .is_some_and(|(stem, ending)| !stem.is_empty() && ENDINGS.contains(&ending));
        let is_dotfile = first.len() > 1
            && first.starts_with('.')
            && (path.contains('/') || first[1..].contains('.') || DOTFILES.contains(&first));
        let in_repo = path.contains('/') && top(first);
        if (path.ends_with('/') || is_file || is_dotfile || in_repo)
            && !path.contains("..")
            && first != ".well-known"
            && !paths.iter().any(|kept| kept == whole)
        {
            paths.push(whole.to_owned());
        }
    }
    paths
}
