# The world's avdmanager: "create avd -n NAME" writes NAME's config.ini under $ANDROID_AVD_HOME,
# else ~/.android/avd.
name=
prev=
for a in "$@"; do
  [ "$prev" = -n ] && name=$a
  prev=$a
done
avds=${ANDROID_AVD_HOME:-$HOME/.android/avd}
mkdir -p "$avds/$name.avd"
printf 'avd.ini.encoding=UTF-8\nhw.ramSize=1536\n' > "$avds/$name.avd/config.ini"
