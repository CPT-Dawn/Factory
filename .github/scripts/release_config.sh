# shellcheck shell=bash disable=SC2034
# What is particular to Gantry in an automatic release. Sourced by release_lib.sh,
# which is the same file in every repository of CPT-Dawn that releases itself.

APP=Gantry
SHIPPED_CRATE=crates/gantry/Cargo.toml
AUR_PACKAGES=()
BUILD_WORKFLOW=release.yml
VERSIONED_DOCS=()
# Changes to these never reach the download.
UNSHIPPED=(.github .githooks docs assets contract 'crates/*/tests' '*.md' clippy.toml deny.toml)
KEEP_UNRELEASED=yes

release_subject() { echo "chore(release): v$1"; }

# The changelog section of an automatic release. FIXES holds one advisory per
# line: id, title, crate, old version, new version. Empty when undoing.
automatic_section() { # VERSION FIXES
  echo "## [$1] - $(date -u +%F)"
  echo
  if [ ! -s "$2" ]; then
    echo "${BAD:?} is withdrawn: this is ${GOOD:?} again."
    return
  fi
  echo "An automatic security release. Nothing to change in your setup."
  echo
  echo "### Security"
  echo
  awk -F'\t' '{ printf "- %s moves to %s (%s: %s).\n", $3, $5, $1, $2 }' "$2"
}

# The section of an ordinary release: what Unreleased says, else the updates.
prepared_section() { # VERSION UNRELEASED UPDATES
  echo "## [$1] - $(date -u +%F)"
  echo
  if [ -s "$2" ]; then
    cat "$2"
  else
    echo "A maintenance release with updated dependencies. Nothing to change in your setup."
    echo
    echo "### Changed"
    echo
    echo "- Updated dependencies: $(cat "$3")."
  fi
}

link_changelog() { # FILE NEW PREVIOUS
  sed -i "s|^\[$3\]: .*|[$2]: https://github.com/CPT-Dawn/Gantry/releases/tag/v$2\n&|" "$1"
}

# What makes a release a major one besides a breaking commit: returns 0 for yes
# and 1 for no, and anything else stops the release. BASE is the last release,
# HEAD is main. A contract that is gone breaks the CockPit that reads it.
also_major() { # BASE
  local gone
  gone=$(git diff --name-only --no-renames --diff-filter=D "$1" HEAD -- 'contract/*.schema.json') || return 2
  [ -n "$gone" ]
}
