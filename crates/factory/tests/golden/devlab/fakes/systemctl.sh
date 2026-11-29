# The world's systemctl --user: a unit is active while its name is a line of world/units.
w='@WORLD@'
# Waits until every running adb track stream has shown the device list as it is now, as the
# fake adb's streamed() does; 10 s at most.
streamed() {
  n=0
  while [ "$n" -lt 200 ]; do
    now=$(cat "$w/devices") shown=1
    for f in "$w"/tracked.*; do
      [ -e "$f" ] && kill -0 "${f##*.}" 2>/dev/null || continue
      [ "$(cat "$f")" = "$now" ] || shown=
    done
    [ -n "$shown" ] && return 0
    n=$((n + 1)); sleep 0.05
  done
}
if [ "$1" = --user ]; then
  case "$2" in
  is-active)
    # While world/broken says so, it dies by SIGTERM before it answers, as a tool of a daemon
    # that stops does when the stop reaches it, or fails to reach the user's bus.
    if grep -sqxF "systemctl is-active" "$w/broken"; then kill -TERM $$; fi
    if grep -sqxF "systemctl bus" "$w/broken"; then
      echo "Failed to connect to bus: No medium found" >&2
      exit 1
    fi
    if [ "$3" = --quiet ]; then grep -qxF "$4" "$w/units"; exit $(( $? ? 3 : 0 )); fi
    if grep -qxF "$3" "$w/units"; then echo active; exit 0; fi
    echo inactive
    exit 3 ;;
  reset-failed)
    exit 0 ;;
  stop)
    # The unit's emulator ends with it: adb no longer lists it.
    # Adb forgets it first, and its track streams show it gone, before the unit ends, as with
    # `adb emu kill`.
    port=$(awk -v u="$3" '$1 == u { print $2 }' "$w/unit-ports" | tail -1)
    if [ -n "$port" ]; then
      (
        flock 9
        awk -v s="emulator-$port" '$1 != s' "$w/devices" > "$w/devices.new"
        mv "$w/devices.new" "$w/devices"
      ) 9> "$w/devices.lock"
      streamed
    fi
    (
      flock 9
      grep -vxF "$3" "$w/units" > "$w/units.new"
      mv "$w/units.new" "$w/units"
    ) 9> "$w/units.lock"
    exit 0 ;;
  esac
fi
echo "fake systemctl: no script for: $*" >&2
exit 127
