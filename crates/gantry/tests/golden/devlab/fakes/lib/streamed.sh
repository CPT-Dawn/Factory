# The fake adb's track streams, for the fakes that stop what a stream shows (adb, systemctl):
# sourced with w set to the world dir.
# streamed <serial>: waits until every running track stream has shown <serial> gone, which the
# caller has just removed from the device list. A stream has shown it once it has polled twice
# since this began (one that had not polled yet, twice at all), so it has read the list after
# the removal, and either the list it noted last (tracked.<pid>) lacks the serial or a frame it
# sent on a poll begun after this did (shown.<pid>) lacked it: a frame that went out between two
# looks of this, before the serial came back, counts. It is counted done
# from then on, so a later change (the serial back on a new device) can't undo it; and one
# that never showed the serial gone, the serial back before it looked again, never is. A stream
# counts from polled.<pid>, which it writes before its first frame. Each look that finds a
# stream behind is counted in world/stop-looks.<pid>, for the harness. It fails after 10 s, or
# after as many looks, each 0.05 s, as a test sets in FAKE_STREAM_LOOKS.
# polled <file>: the last count of a polled.<pid>, which grows by a line a poll; 0 when it is gone.
polled() {
  polls=0
  [ -e "$1" ] || return 0
  while read -r poll; do polls=$poll; done < "$1"
}
streamed() {
  began=' ' done=' '
  for f in "$w"/polled.*; do [ -e "$f" ] && polled "$f" && began="$began${f##*.}:$polls "; done
  n=0
  while [ "$n" -lt "${FAKE_STREAM_LOOKS:-200}" ]; do
    shown=1
    for f in "$w"/polled.*; do
      pid=${f##*.}
      [ -e "$f" ] && kill -0 "$pid" 2>/dev/null || continue
      case "$done" in *" $pid "*) continue ;; esac
      polled "$f" 2>/dev/null
      from=${began#* $pid:}
      if [ "$from" = "$began" ]; then from=0; else from=${from%% *}; fi
      if [ "$polls" -ge $((from + 2)) ] && {
        { [ -e "$w/tracked.$pid" ] &&
          ! awk -v s="$1" '$1 == s { found = 1 } END { exit !found }' "$w/tracked.$pid"; } ||
          awk -v s="$1" -v after="$from" '$1 > after {
            gone = 1
            for (i = 2; i <= NF; i++) if ($i == s) gone = 0
            if (gone) found = 1
          } END { exit !found }' "$w/shown.$pid" 2>/dev/null
      }; then
        done="$done$pid "
      else
        shown=
      fi
    done
    if [ -n "$shown" ]; then rm -f "$w/stop-looks.$$"; return 0; fi
    n=$((n + 1))
    printf '%s' "$n" > "$w/.stop-looks.$$" && mv -f "$w/.stop-looks.$$" "$w/stop-looks.$$"
    sleep 0.05
  done
  rm -f "$w/stop-looks.$$"
  return 1
}
