# The world's systemctl --user: a unit is active while its name is a line of world/units.
w='@WORLD@'
# streamed(), the fake adb's: its stop waits on adb's track streams as adb's own does.
. "$w/streamed.sh"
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
    if [ "$3" = --quiet ]; then grep -qxF "$4" "$w/units"; exit $(( $? ? 4 : 0 )); fi
    if grep -qxF "$3" "$w/units"; then echo active; exit 0; fi
    # systemd 262 says 4, no such unit, of one that --collect took away as it ended, where older
    # ones say 3.
    echo inactive
    exit 4 ;;
  reset-failed)
    exit 0 ;;
  show)
    # `show --property=ExecStart --value <unit>`: the command line of an active unit, as systemd
    # shows it; nothing for one that is not.
    if grep -qxF "$5" "$w/units"; then
      gpu=$(awk -v u="$5" '$1 == u { print $2 }' "$w/unit-gpus" | tail -1)
      avd=$(awk -v u="$5" '$1 == u { sub(/^[^ ]* /, ""); print }' "$w/unit-avds" | tail -1)
      avd=${avd##*/}
      echo "{ path=emulator ; argv[]=emulator -avd ${avd%.avd} -no-window -gpu $gpu ; ignore_errors=no ; pid=1 ; code=(null) ; status=0/0 }"
    fi
    exit 0 ;;
  stop|kill)
    # `stop <unit>`, or `kill --signal=SIGKILL <unit>`: the unit's emulator ends with it, saving
    # no snapshot, and adb no longer lists it. While world/broken says "systemctl kill", both
    # fail and the unit runs on.
    if grep -sqxF "systemctl kill" "$w/broken"; then
      echo "Failed to $2 unit: Connection timed out" >&2
      exit 1
    fi
    # A scope is its processes: the fake systemd-run marks each.
    case "$4" in *.scope)
      for environ in $(grep -lszxF "FAKE_SCOPE=$4" /proc/[0-9]*/environ 2>/dev/null); do
        pid=${environ#/proc/}
        kill -KILL "${pid%/environ}" 2>/dev/null
      done
      exit 0 ;;
    esac
    # It waits for a unit that is still ending.
    if [ "$2" = stop ] && grep -sqxF "systemd-run ending" "$w/broken"; then
      grep -vxF "systemd-run ending" "$w/broken" > "$w/broken.new"
      mv "$w/broken.new" "$w/broken"
    fi
    # Adb forgets it first, and its track streams show it gone, before the unit ends, as with
    # `adb emu kill`.
    for unit; do :; done
    port=$(awk -v u="$unit" '$1 == u { print $2 }' "$w/unit-ports" | tail -1)
    if [ -n "$port" ]; then
      (
        flock 9
        awk -v s="emulator-$port" '$1 != s' "$w/devices" > "$w/devices.new"
        mv "$w/devices.new" "$w/devices"
      ) 9> "$w/devices.lock"
      streamed "emulator-$port" || { echo "fake systemctl: an adb track stream never showed emulator-$port gone in time" >&2; exit 1; }
    fi
    (
      flock 9
      grep -vxF "$unit" "$w/units" > "$w/units.new"
      mv "$w/units.new" "$w/units"
    ) 9> "$w/units.lock"
    exit 0 ;;
  esac
fi
echo "fake systemctl: no script for: $*" >&2
exit 127
