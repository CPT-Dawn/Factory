# The world's adb: devices come from world/devices, one "serial state props..." line each.
w='@WORLD@'
row() { awk -v s="$1" '$1 == s' "$w/devices"; }
frame() { awk '{ printf "%s\t%s\n", $1, $2 }' "$w/devices"; }
# streamed(), shared with the fake systemctl.
. "$w/streamed.sh"
# A yanked phone is unplugged now, once every running track stream has shown it gone; it is
# yanked once.
yank() {
  grep -qxF "$1" "$w/yanked" || return 1
  grep -vxF "$1" "$w/yanked" > "$w/yanked.new"; mv "$w/yanked.new" "$w/yanked"
  (
    flock 9
    awk -v s="$1" '$1 != s' "$w/devices" > "$w/devices.new"; mv "$w/devices.new" "$w/devices"
  ) 9> "$w/devices.lock"
  streamed "$1" || { echo "fake adb: an adb track stream never showed $1 gone in time" >&2; exit 1; }
  echo "adb: device '$1' not found" >&2
}
case "$1" in
devices)
  echo "List of devices attached"
  awk '{ s = $1; $1 = ""; printf "%-22s%s\n", s, $0 }' "$w/devices"
  echo
  exit 0 ;;
start-server)
  exit 0 ;;
track-devices)
  # One frame now and one each time the device list changes: 4 hex digits of length, then the
  # list: "serial<TAB>state" lines, or with -l whole "serial state props..." lines. With -l it
  # also appends how many times it has polled to world/polled.<pid>, a line a poll and 0 before
  # its first frame, writes the list it streamed last to world/tracked.<pid> once the frame is
  # out, renamed whole into place, and appends to world/shown.<pid> a line for each frame: the
  # poll it went out on (counted from 0) and the serials it listed. So the harness and the fakes
  # can wait until a stream has shown a change. It ends with the process that started it.
  # A poll that finds nothing new starts no process but its sleep: every lab test runs a stream.
  long=
  [ "$2" = -l ] && long=1
  [ -n "$long" ] && trap 'rm -f "$w/tracked.$$" "$w/.tracked.$$" "$w/polled.$$" "$w/shown.$$"' EXIT
  last=x polls=0
  [ -n "$long" ] && echo 0 > "$w/polled.$$"
  # broken <operation>: whether world/broken names it.
  broken() {
    while IFS= read -r line; do [ "$line" = "$1" ] && return 0; done < "$w/broken"
    return 1
  }
  while kill -0 "$PPID" 2>/dev/null; do
    if [ -n "$long" ]; then
      now=
      while IFS= read -r line; do now="$now${now:+
}$line"; done < "$w/devices"
    else
      now=$(frame)
    fi
    if [ "$now" != "$last" ]; then
      body=$(printf '%s' "$now" | awk 'NF { print }')
      [ -n "$body" ] && body="$body
"
      printf '%04x%s' "$(printf '%s' "$body" | wc -c)" "$body"
      # While world/broken says so, a stream stops itself between its first frame and noting it.
      if [ -n "$long" ] && [ "$last" = x ] && broken "track-devices first-frame"; then
        kill -STOP $$
      fi
      if [ -n "$long" ]; then
        printf '%s' "$now" > "$w/.tracked.$$" && mv -f "$w/.tracked.$$" "$w/tracked.$$"
        printf '%s\n' "$now" | awk -v p="$polls" 'NF { l = l " " $1 } END { print p l }' >> "$w/shown.$$"
      fi
      last=$now
    fi
    if [ -n "$long" ]; then
      # While world/broken says so, a stream stops itself between a look and counting it.
      broken "track-devices poll" && kill -STOP $$
      polls=$((polls + 1))
      echo "$polls" >> "$w/polled.$$"
    fi
    sleep 0.02
  done
  exit 0 ;;
-s)
  serial=$2
  shift 2
  state=$(row "$serial" | awk '{ print $2 }')
  if [ -z "$state" ]; then echo "adb: device '$serial' not found" >&2; exit 1; fi
  if [ "$state" != device ]; then echo "adb: device $state" >&2; exit 1; fi
  case "$1" in
  shell)
    # The device's shell runs the line, however its commands are joined ("a; b", "a & b", "$(a)");
    # its tools are the functions below. A phone's global settings are world/settings ("serial
    # key value" lines), its screen sleeps while world/asleep names it and wakes on
    # KEYCODE_WAKEUP, and it is on the power world/power names (USB when none). A phone
    # world/slow names takes 6 s to answer whether its lock screen shows.
    shift
    case "$*" in *ro.product.cpu.abi*) yank "$serial" && exit 1 ;; esac
    # drop <file>: takes the phone out of a list, one call at a time, as parts run side by side.
    drop() {
      (
        flock 9
        grep -vxF "$serial" "$w/$1" > "$w/$1.new"
        mv "$w/$1.new" "$w/$1"
      ) 9> "$w/$1.lock"
    }
    getprop() {
      case "$1" in
      ro.product.cpu.abi) case "$serial" in emulator-*) echo x86_64 ;; *) echo arm64-v8a ;; esac ;;
      sys.boot_completed) grep -qxF "$serial" "$w/stalled" || echo 1 ;;
      esac
    }
    dumpsys() {
      case "$*" in
      # A phone has a secure lock while world/secure names it.
      "window policy")
        if grep -qxF "$serial" "$w/secure"; then echo "      secure=true"; else echo "      secure=false"; fi ;;
      window)
        if grep -qxF "$serial" "$w/slow"; then sleep 6; fi
        if grep -qxF "$serial" "$w/locked"; then echo "  mDreamingLockscreen=true"; fi ;;
      power)
        if grep -qxF "$serial" "$w/asleep"; then echo "  mWakefulness=Asleep"; else echo "  mWakefulness=Awake"; fi ;;
      # A battery world/faked names reads as real again.
      "battery reset") drop faked ;;
      battery)
        if grep -qxF "$serial" "$w/faked"; then
          echo "  (UPDATES STOPPED -- use 'reset' to restart)"
          for p in AC USB Wireless; do echo "  $p powered: false"; done
        else
          on=$(awk -v s="$serial" '$1 == s { p = $2 } END { print (p == "" ? "USB" : p) }' "$w/power")
          for p in AC USB Wireless; do
            if [ "$p" = "$on" ]; then echo "  $p powered: true"; else echo "  $p powered: false"; fi
          done
        fi ;;
      esac
    }
    settings() {
      case "$1" in
      put)
        # The daemon readies a phone as it is plugged in while a grant readies it too: one
        # put at a time, so neither loses the other's.
        (
          flock 9
          awk -v s="$serial" -v k="$3" '!($1 == s && $2 == k)' "$w/settings" > "$w/settings.new"
          echo "$serial $3 $4" >> "$w/settings.new"
          mv "$w/settings.new" "$w/settings"
        ) 9> "$w/settings.lock" ;;
      get)
        awk -v s="$serial" -v k="$3" '$1 == s && $2 == k { v = $3 } END { print (v == "" ? "null" : v) }' "$w/settings" ;;
      list) awk -v s="$serial" '$1 == s { print $2 "=" $3 }' "$w/settings" ;;
      esac
    }
    input() { if [ "$2" = KEYCODE_WAKEUP ]; then drop asleep; fi; }
    wm() { :; }
    eval "$*"
    exit 0 ;;
  emu)
    # emu kill: the emulator saves its quick-boot snapshot and exits, and its unit with it. Adb forgets
    # it first, and every track stream has shown it gone, before the unit ends: whoever sees
    # the unit end (the daemon that stops an emulator waits for that) may start a new emulator
    # on the serial at once, and neither one line of the world nor a stale frame of a stream
    # may take the new one for the old. Each file is changed under its lock, as the harness
    # changes it.
    if [ "$2" = kill ]; then
      unit=$(awk -v p="${serial#emulator-}" '$2 == p { print $1 }' "$w/unit-ports" | tail -1)
      (
        flock 9
        awk -v s="$serial" '$1 != s' "$w/devices" > "$w/devices.new"
        mv "$w/devices.new" "$w/devices"
      ) 9> "$w/devices.lock"
      streamed "$serial" || { echo "fake adb: an adb track stream never showed $serial gone in time" >&2; exit 1; }
      if [ -n "$unit" ]; then
        avd=$(awk -v u="$unit" '$1 == u { sub(/^[^ ]* /, ""); print }' "$w/unit-avds" | tail -1)
        [ -n "$avd" ] && mkdir -p "$avd/snapshots/default_boot"
        (
          flock 9
          grep -vxF "$unit" "$w/units" > "$w/units.new"
          mv "$w/units.new" "$w/units"
        ) 9> "$w/units.lock"
      fi
    fi
    exit 0 ;;
  reverse)
    # world/reverses holds "serial device-port host-port" lines, as the device keeps its
    # reverses; `reverse --list` shows a phone's. Setting one prints nothing. Each change is
    # made under the file's lock and renamed whole into place.
    r="$w/reverses"
    (
      flock 9
      touch "$r"
      case "$1:$2" in
      reverse:--remove-all) awk -v s="$serial" '$1 != s' "$r" > "$r.new.$$"; mv "$r.new.$$" "$r" ;;
      reverse:--remove) awk -v s="$serial" -v p="$3" '!($1 == s && $2 == p)' "$r" > "$r.new.$$"; mv "$r.new.$$" "$r" ;;
      reverse:--list) awk -v s="$serial" '$1 == s' "$r" ;;
      *)
        { awk -v s="$serial" -v p="$2" '!($1 == s && $2 == p)' "$r"; echo "$serial $2 $3"; } > "$r.new.$$"
        mv "$r.new.$$" "$r" ;;
      esac
    ) 9> "$w/reverses.lock"
    exit 0 ;;
  esac ;;
esac
echo "fake adb: no script for: $*" >&2
exit 127
