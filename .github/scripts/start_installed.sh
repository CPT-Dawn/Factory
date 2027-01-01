#!/usr/bin/env bash
# Installs a release's tarball the way the README says, as a new user of a
# machine that runs systemd, and has the daemon answer a call. Runs as root in
# the throwaway container of release.yml. Never run it on a PC you use.
#
#   start_installed.sh TARBALL VERSION
set -euo pipefail

tarball=$1 version=$2
[ -f /.dockerenv ] || { echo "this only runs in a container" >&2; exit 2; }

wait_for() { # COMMAND...
  for _ in $(seq 60); do
    if "$@" > /dev/null 2>&1; then return 0; fi
    sleep 1
  done
  echo "gave up waiting for: $*" >&2
  return 1
}
wait_for systemctl is-active multi-user.target
useradd --create-home tester
loginctl enable-linger tester
run=/run/user/$(id -u tester)
wait_for test -S "$run/systemd/private"
tester() { runuser -u tester -- env HOME=/home/tester XDG_RUNTIME_DIR="$run" "$@"; }

cd /home/tester
trap 'tester systemctl --user --no-pager status gantry.socket gantry.service || true' ERR
tester tar -xzf "$tarball"
cd gantry-*/
tester ./gantry install --units units
tester systemctl --user is-active gantry.socket
# The first call starts the daemon through the socket.
tester /home/tester/.local/bin/gantry status
tester systemctl --user is-active gantry.service
installed=$(tester /home/tester/.local/bin/gantry --version)
echo "$installed"
[[ "$installed" = "gantry $version ("* ]]
