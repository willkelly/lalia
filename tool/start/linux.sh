#!/bin/sh
# Becomes the real app, or says what this system lacks. Called by tool/start/linux.c.
here=${0%/start.sh}
loader=/lib64/ld-linux-x86-64.so.2
# The loader names everything that is missing without starting anything. The
# last three are only opened later, when the first window is drawn.
# With --list instead it would stop at the first one.
# Resolve relative search paths from the same directory as the actual launch.
# The loader expands ORIGIN after splitting the list, even with spaces in it.
said=$(LD_TRACE_LOADED_OBJECTS=1 "$loader" --preload '$ORIGIN/lib/liblalia_api.so libGL.so.1 libEGL.so.1 libGLESv2.so.2' "$here/lalia-app" 2>&1)
# A file that was cut short stops it without a word.
[ $? -lt 128 ] || said="error while loading, the loader was stopped"
[ -x "$loader" ] || said=
lacks=$(printf '%s\n' "$said" | grep -E "not found|cannot be preloaded|error while loading")
# A system library can stand in for a missing file, or even take precedence
# over ours. Check the files opened later too, including the player modules.
packed='@LIBRARIES@'
for part in $packed; do
  [ -f "$here/$part" ] || lacks="$lacks
$part missing from download"
done
loaded=
while read -r line; do
  # The last field is the address. The folder can have spaces. A preloaded
  # file can appear by its path alone.
  line=${line% (0x*}
  case $line in
    *" => "*) name=${line%% => *} path=${line#* => } ;;
    */*) name=$line path=$line ;;
    *) continue ;;
  esac
  name=${name##*/}
  case " $packed " in *"/$name "*) ;; *) continue ;; esac
  for part in $packed; do
    if [ "${part##*/}" = "$name" ] && [ "$path" -ef "$here/$part" ]; then
      loaded="$loaded $name"
      continue 2
    fi
  done
  lacks="$lacks
$name not loaded from download"
done <<EOF
$said
EOF
# A preload under a different filename can replace a dependency by SONAME.
# Check that every library due at startup actually appeared in the trace.
startup='@STARTUP@'
case $said in
  *"=>"*)
    for name in $startup; do
      case " $loaded " in *" $name "*) continue ;; esac
      lacks="$lacks
$name not loaded from download"
    done ;;
esac
case ${lacks:-$said} in
  *GLIBC_*"not found"*) why="This Linux is too old for Lalia. It needs glibc 2.35 or newer." ;;
  # Our own parts come first: what they need of the system is only seen once they are there.
  *"'lib/"* | *"error while loading"* | *"missing from download"* | *"not loaded from download"*)
    why="Lalia is not complete. Unpack the download again." ;;
  *"not found"* | *"cannot be preloaded"*)
    [ -r /etc/os-release ] && . /etc/os-release
    after="then start Lalia again"
    # Silverblue, Kinoite, Bluefin: dnf cannot change such a system, and
    # what rpm-ostree adds is there after the next start of the computer.
    if [ -e /run/ostree-booted ] && [ -x /usr/bin/rpm-ostree ]; then
      ID=ostree ID_LIKE= after="then restart the computer and start Lalia again"
    fi
    case " $ID $ID_LIKE " in
      *" ostree "*) how="rpm-ostree install --idempotent --allow-inactive gtk3 pulseaudio-libs mesa-libGL mesa-libEGL libglvnd-gles mesa-dri-drivers" ;;
      *" debian "* | *" ubuntu "*) how="sudo apt install libgtk-3-0 libpulse0 libgl1 libegl1 libgles2 libgl1-mesa-dri" ;;
      *" fedora "* | *" rhel "*) how="sudo dnf install gtk3 pulseaudio-libs mesa-libGL mesa-libEGL mesa-libGLES mesa-dri-drivers" ;;
      *" arch "*) how="sudo pacman -S --needed gtk3 libpulse mesa" ;;
      *suse*) how="sudo zypper install libgtk-3-0 libpulse0 Mesa-libGL1 Mesa-libEGL1 Mesa-libGLESv2-2 Mesa-dri" ;;
      *) how= ;;
    esac
    why="Lalia needs GTK 3, OpenGL and sound, and this system does not have all of it."
    [ -z "$how" ] || why="$why
Enter this in a terminal, $after:

$how" ;;
  *"=>"*) exec "$here/lalia-app" "$@" ;;
  *) why="Lalia does not run on this system. It needs a Linux with glibc 2.35 or newer for x86-64." ;;
esac

echo "$why" >&2
log=${XDG_DATA_HOME:-$HOME/.local/share}/lalia-profiles/default-log.txt
mkdir -p -m 700 "${log%/*}" && chmod 700 "${log%/*}" &&
  printf 'not started. %s\n%s\n' "$why" "$lacks" | sed "s/^[[:space:]]*/$(date +%s)000 app /" >> "$log"
if [ -n "$DISPLAY$WAYLAND_DISPLAY" ]; then
  # Whatever a program answers, one window is enough.
  if command -v zenity; then zenity --error --no-markup --title=Lalia --text="$why"
  elif command -v kdialog; then kdialog --title Lalia --error "$why"
  elif command -v xmessage; then xmessage -center -default okay "$why"
  else notify-send Lalia "$why"
  fi >/dev/null 2>&1
fi
exit 1
