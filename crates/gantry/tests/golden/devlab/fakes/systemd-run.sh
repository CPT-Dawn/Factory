# The world's systemd-run: starting an emulator unit makes it active and its emulator boot at once.
# Each start is noted in world/boots as "<unit> quick" when it loads its AVD's quick-boot
# snapshot, else "<unit> cold". A `--scope` runs its command in the foreground, in a cgroup of the
# sandbox's that goes with its last process.
w='@WORLD@'
unit=
port=
gpu=
avd=
avd_home=
prev=
for a in "$@"; do
  case "$a" in
  --unit=*) unit=${a#--unit=} ;;
  --setenv=ANDROID_AVD_HOME=*) avd_home=${a#--setenv=ANDROID_AVD_HOME=} ;;
  esac
  [ "$prev" = -port ] && port=$a
  [ "$prev" = -gpu ] && gpu=$a
  [ "$prev" = -avd ] && avd=$a
  prev=$a
done
if grep -qxF systemd-run "$w/broken"; then
  echo "Failed to start transient service unit: Unit $unit.service was already loaded or has a fragment file." >&2
  exit 1
fi
case " $* " in *" --scope "*)
  for a in "$@"; do
    case "$a" in --slice=*) slice=${a#--slice=} ;; esac
  done
  while [ "$1" != -- ]; do shift; done
  shift
  uid=$(id -u)
  dir="$DEVLAB_CGROUP_ROOT/user.slice/user-$uid.slice/user@$uid.service/$slice/$unit"
  mkdir -p "$dir"
  printf 'anon 0\nshmem 0\n' > "$dir/memory.stat"
  # The kernel's part: each process of the scope carries FAKE_SCOPE, a detached one too, and the
  # cgroup is taken away once none does. A process shows no environment for a moment as it execs,
  # so only three looks in a row that find none say so.
  export reap='
    none=0
    while [ $none -lt 3 ]; do
      none=$((none + 1))
      if grep -qszxF "FAKE_SCOPE=$0" /proc/[0-9]*/environ; then none=0; fi
      sleep 0.02
    done
    rm -rf "$1"'
  exec env FAKE_SCOPE="$unit" sh -c '
    env -u FAKE_SCOPE setsid sh -c "$reap" "$0" "$1" </dev/null >/dev/null 2>&1 &
    shift
    unset reap
    exec "$@"' "$unit" "$dir" "$@" ;;
esac
# While the world says so, a unit of the name is still ending: only a stop waits it out.
if grep -qxF "systemd-run ending" "$w/broken"; then
  echo "Failed to start transient service unit: Unit $unit.service was already loaded or has a fragment file." >&2
  exit 1
fi
# Each world file changes under its lock, as the harness and the fake adb change them: the unit
# and its port are one step under the units lock.
(
  flock 9
  echo "$unit" >> "$w/units"
  echo "$unit $port" >> "$w/unit-ports"
  echo "$unit $gpu" >> "$w/unit-gpus"
  echo "$unit $avd_home/$avd.avd" >> "$w/unit-avds"
) 9> "$w/units.lock"
boot=cold
[ -d "$avd_home/$avd.avd/snapshots/default_boot" ] && boot=quick
(
  flock 9
  echo "emulator-$port device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa" >> "$w/devices"
) 9> "$w/devices.lock"
# Last, so that a test that sees the start finds the emulator there.
echo "$unit $boot" >> "$w/boots"
