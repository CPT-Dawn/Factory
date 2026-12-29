#!/bin/sh
# Every fake tool of a test sandbox: each one in the sandbox's `bin` is a symlink to this file, so
# the name it runs as says which tool it plays. It records the call, then runs the script a test
# gave the tool with `Sandbox::fake`, with the call's arguments in "$@"; it refuses when there is
# none. The two marks are the bytes 0x1f, after each argument, and 0x1e, after each call.
fake_tool=${0##*/}
fake_box=${0%/*}/..
# The daemon's reading of Codex's usage windows is a fake of its own, so what a test scripts for
# reviews never sees it.
if [ "$fake_tool" = codex ] && [ "$1" = app-server ]; then
  exec "${0%/*}/codex-app-server" "$@"
fi
fake_call=
for fake_arg in "$@"; do fake_call="$fake_call$fake_arg"; done
printf '%s' "$fake_call" >>"$fake_box/calls/$fake_tool"
if [ ! -e "$fake_box/scripts/$fake_tool" ]; then
  echo "fake $fake_tool: no script for: $*" >&2
  exit 127
fi
. "$fake_box/scripts/$fake_tool"
