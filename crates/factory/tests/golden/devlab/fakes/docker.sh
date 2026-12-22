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
# ps --no-trunc --format '<id> <name> <project>': the running containers; their names stand in for
# their ids. It fails while the world broke docker.
if [ "$1" = ps ] && [ "$2" = --no-trunc ] && [ "$3" = --format ]; then
  if grep -qxF 'docker' "$w/broken"; then
    echo "Cannot connect to the Docker daemon at unix:///var/run/docker.sock" >&2
    exit 1
  fi
  sed -nE 's/^(supabase_(edge_runtime|[a-z]+)_(.*))$/\1\t\1\t\3/p; /^supabase_/!s/^(.+)$/\1\t\1\t/p' "$w/containers"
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
echo "fake docker: no script for: $*" >&2
exit 127
