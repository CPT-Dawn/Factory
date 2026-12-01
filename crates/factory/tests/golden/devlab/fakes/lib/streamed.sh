# The fake adb's track streams, for the fakes that stop what a stream shows (adb, systemctl):
# sourced with w set to the world dir.
# Waits until every running track stream has shown the device list as it is now: a stream has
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
