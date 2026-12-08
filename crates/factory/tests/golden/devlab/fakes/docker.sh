# The world's docker: a container runs while its name is a line of world/containers.
w='@WORLD@'
if [ "$1" = inspect ] && [ "$2" = -f ] && [ "$3" = '{{.State.Running}}' ]; then
  if grep -qxF "$4" "$w/containers"; then echo true; exit 0; fi
  echo
  echo "Error: No such object: $4" >&2
  exit 1
fi
# inspect -f '{{.Id}} {{.State.Pid}}' <ids>: each running container's main PID, from the
# world/pids line `<name> <pid>`; one with no PID there is no such object.
if [ "$1" = inspect ] && [ "$2" = -f ] && [ "$3" = '{{.Id}} {{.State.Pid}}' ]; then
  shift 3
  status=0
  for c in "$@"; do
    pid=$(awk -v c="$c" '$1 == c { print $2 }' "$w/pids")
    if [ -n "$pid" ] && grep -qxF "$c" "$w/containers"; then
      echo "$c $pid"
    else
      echo
      echo "Error: No such object: $c" >&2
      status=1
    fi
  done
  exit $status
fi
# ps -aq --filter label=com.supabase.cli.project=<id>: the stack's containers, by name.
if [ "$1" = ps ] && [ "$2" = -aq ] && [ "$3" = --filter ]; then
  id=${4#label=com.supabase.cli.project=}
  grep -E "^supabase_[a-z_]+_${id}\$" "$w/containers"
  exit 0
fi
# ps -q --no-trunc --filter label=com.supabase.cli.project=<id>: the stack's running containers;
# their names stand in for their ids.
if [ "$1" = ps ] && [ "$2" = -q ] && [ "$3" = --no-trunc ] && [ "$4" = --filter ]; then
  id=${5#label=com.supabase.cli.project=}
  grep -E "^supabase_[a-z_]+_${id}\$" "$w/containers"
  exit 0
fi
# update --restart=no <containers>: they no longer come back after a reboot, unless the world
# broke docker update.
if [ "$1" = update ] && [ "$2" = --restart=no ]; then
  if grep -qxF 'docker update' "$w/broken"; then
    echo "Error response from daemon: Cannot update container: permission denied" >&2
    exit 1
  fi
  exit 0
fi
# version --format {{.Server.Version}}: whether docker answers, unless the world broke docker.
if [ "$1" = version ]; then
  if grep -qxF 'docker' "$w/broken"; then
    echo "Cannot connect to the Docker daemon at unix:///var/run/docker.sock" >&2
    exit 1
  fi
  echo 27.0.0
  exit 0
fi
echo "fake docker: no script for: $*" >&2
exit 127
