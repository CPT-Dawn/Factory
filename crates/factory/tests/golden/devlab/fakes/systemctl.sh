# The world's systemctl --user: a unit is active while its name is a line of world/units.
w='@WORLD@'
# The fake adb's streamed(): waits until every running adb track stream has shown the device
# list as it is now: a stream has
# polled twice since this began (one that had not polled yet, twice at all), so it has read the
# list after any change made before, and the list it noted last (tracked.<pid>) is that list. A
# stream counts from polled.<pid>, which it writes before its first frame. Each look that finds a
# stream behind is counted in world/stop-looks.<pid>, for the harness. It fails after 10 s.
streamed() {
  began=' '
  for f in "$w"/polled.*; do [ -e "$f" ] && began="$began${f##*.}:$(cat "$f") "; done
  n=0
  while [ "$n" -lt 200 ]; do
    now=$(cat "$w/devices") shown=1
    for f in "$w"/polled.*; do
      pid=${f##*.}
      [ -e "$f" ] && kill -0 "$pid" 2>/dev/null || continue
      polls=$(cat "$f" 2>/dev/null || echo 0)
      from=${began#* $pid:}
      if [ "$from" = "$began" ]; then from=0; else from=${from%% *}; fi
      [ "$polls" -ge $((from + 2)) ] || shown=
      [ -e "$w/tracked.$pid" ] && [ "$(cat "$w/tracked.$pid")" = "$now" ] || shown=
    done
    if [ -n "$shown" ]; then rm -f "$w/stop-looks.$$"; return 0; fi
    n=$((n + 1))
    printf '%s' "$n" > "$w/.stop-looks.$$" && mv -f "$w/.stop-looks.$$" "$w/stop-looks.$$"
    sleep 0.05
  done
  rm -f "$w/stop-looks.$$"
  return 1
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
      streamed || { echo "fake systemctl: an adb track stream never showed emulator-$port gone within 10 s" >&2; exit 1; }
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
