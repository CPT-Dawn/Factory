# Contributing

Issues and pull requests are welcome, though this is a personal project that runs one PC. This page says how to check a change and how releases work.

## Checks

The gate is what CI runs on every pull request, and [AGENTS.md](AGENTS.md) has the rules the code follows:

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

The pre-push hook in `.githooks` runs it before every push. Enable it once per clone with `git config core.hooksPath .githooks`.

## Pull requests

Use [conventional commits](https://www.conventionalcommits.org/), as in `fix(lab): ...`. Add a line to the Unreleased section of [CHANGELOG.md](CHANGELOG.md) for anything a user would notice.

## Releases

Releases go out by themselves. [`security-release.yml`](.github/workflows/security-release.yml) runs after every audit of `main`, daily at least, and releases the first of these that applies:

| What | When | What is in it |
| --- | --- | --- |
| The last release has a known vulnerability, and `main` has the fix | The same day | The last release with only the vulnerable crates updated |
| The last release is tagged, but GitHub doesn't have it | In the next run | The same commit again |
| `main` has a version that isn't tagged | At once. The owner merged the release pull request | `main` as it is |
| Something else that ships has changed | Once the last release is a week old | All of `main` |

Changes to CI, docs, tests and dev-dependencies never cause a release. `UNSHIPPED` in [`release_config.sh`](.github/scripts/release_config.sh) lists those paths. That file holds everything particular to Gantry. The other release scripts are the same in every repository of CPT-Dawn that releases itself, so change them everywhere or not at all.

Every release goes through the same steps, one release at a time:

1. The release is one commit with the new version and its [CHANGELOG.md](CHANGELOG.md) section. What you write under Unreleased becomes the section.
2. That exact commit has to pass the tests, and its download has to install on a clean Arch system for a new user and have its daemon answer a call there. If one of these fails, nothing is published and an issue asks for the owner. The next daily run tries again.
3. Then [`release.yml`](.github/workflows/release.yml) tags the commit and publishes the download with its checksum and a build attestation.
4. [`bring_back.sh`](.github/scripts/bring_back.sh) merges the tag into `main`.

When a run dies between two of these steps, the next one picks up there.

The version follows the commits since the last release. A breaking change (`feat!:` or a `BREAKING CHANGE:` footer) makes it a major one, and so does a schema that is gone from `contract/`. A `feat:` makes it a minor one, and anything else a patch.

### The release pull request

[`release-pr.yml`](.github/workflows/release-pr.yml) keeps a pull request open that shows the next ordinary release. Nobody has to merge it. Merging it releases that version the same day. If a security release or an undo takes that version number first, the pull request is opened again with the next one.

A major version goes out only that way. An issue assigned to the owner links the pull request, and merging it is the whole approval. Until then security fixes still go out, and everything else waits.

### Security fixes

Only RustSec vulnerabilities in crates the binary contains count, and `deny.toml` can ignore one with a reason. The release takes the last one, changes those crates in `Cargo.lock` to what `main` uses, and bumps the patch version. The commit also takes `main`'s workflow files, because GitHub won't let a workflow push older ones. When the fix needs more than `Cargo.lock`, all of `main` is released that day instead. The release notes name what stays open.

### When it stops

An issue named "A release needs you" says why and what to do, and closes once the last release is on GitHub. It opens when a release fails, after three automatic releases in a week, when `main`'s dependencies have a vulnerability the last release doesn't, or when someone changed the release pull request by hand.

```sh
gh workflow disable security-release.yml                     # stop every automatic release (enable turns it back on)
gh workflow run security-release.yml -f undo=v2.1.0          # ship that version again as the newest
gh workflow run security-release.yml -f now=true             # release main without waiting for the week to end
gh workflow run security-release.yml -f now=true -f dry_run=true   # build, test and install it, publish nothing
```

An undo can go back to 2.0.0 at most. Before that the binary was called `factory`, so the build stops and nothing is published. When an undo fails before it has published anything, an issue named "An undo needs you" says so. Nothing tries an undo again by itself and nothing closes that issue, so run the command again and close it.

An undo also pauses automatic releases, security fixes included, until the release pull request is merged after it. Revert or pin what was bad on `main` before that.

### By hand

Disable `security-release.yml` first, or it releases the new version as soon as `main` has it. Then bump the version in `Cargo.toml`, run `cargo update --workspace`, turn the Unreleased section into `## [X.Y.Z] - <date>` with its link at the bottom, and commit `chore(release): vX.Y.Z`. When CI is green:

```sh
git tag -s vX.Y.Z -m "Gantry X.Y.Z"
git push origin vX.Y.Z
gh release create vX.Y.Z --verify-tag --title "Gantry X.Y.Z" --notes-file NOTES.md
```

Publishing the release, not the tag, starts [`release.yml`](.github/workflows/release.yml), which attaches the files.
