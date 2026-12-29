# The world's avdmanager: "create avd -n NAME -k IMAGE" writes NAME's config.ini under
# $ANDROID_AVD_HOME, else ~/.android/avd, with the folder of its system image. What an AVD of the
# name held is gone, as with the real one's --force.
name=
image=
prev=
for a in "$@"; do
  [ "$prev" = -n ] && name=$a
  [ "$prev" = -k ] && image=$(printf '%s' "$a" | tr ';' '/')
  prev=$a
done
avds=${ANDROID_AVD_HOME:-$HOME/.android/avd}
rm -rf "$avds/$name.avd"
mkdir -p "$avds/$name.avd"
printf 'avd.ini.encoding=UTF-8\nhw.ramSize=1536\nimage.sysdir.1=%s/\n' "$image" > "$avds/$name.avd/config.ini"
