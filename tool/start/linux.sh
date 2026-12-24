#!/bin/sh
# Becomes the real app, or says what this system lacks. Called by ./lalia.
here=${0%/lib/start.sh}
loader=/lib64/ld-linux-x86-64.so.2
# The loader names everything that is missing without starting anything. The
# last three are only opened later, when the first window is drawn.
said=$(cd "$here" && "$loader" --preload "lib/liblalia_api.so libGL.so.1 libEGL.so.1 libGLESv2.so.2" --list ./lalia-app 2>&1)
case $said in
  *GLIBC_*"not found"*) why="This Linux is too old for Lalia. It needs glibc 2.35 or newer." ;;
  *"not found"* | *"cannot be preloaded"*)
    [ -r /etc/os-release ] && . /etc/os-release
    after="then start Lalia again"
    # Silverblue, Kinoite, Bluefin: dnf cannot change such a system, and
    # what rpm-ostree adds is there after the next start of the computer.
    if [ -e /run/ostree-booted ] && [ -x /usr/bin/rpm-ostree ]; then
      ID=ostree ID_LIKE= after="then restart the computer and start Lalia again"
    fi
    case " $ID $ID_LIKE " in
      *" ostree "*) how="rpm-ostree install --idempotent --allow-inactive gtk3 mesa-libGL mesa-libEGL libglvnd-gles mesa-dri-drivers" ;;
      *" debian "* | *" ubuntu "*) how="sudo apt install libgtk-3-0 libgl1 libegl1 libgles2 libgl1-mesa-dri" ;;
      *" fedora "* | *" rhel "*) how="sudo dnf install gtk3 mesa-libGL mesa-libEGL mesa-libGLES mesa-dri-drivers" ;;
      *" arch "*) how="sudo pacman -S --needed gtk3 mesa" ;;
      *suse*) how="sudo zypper install libgtk-3-0 Mesa-libGL1 Mesa-libEGL1 Mesa-libGLESv2-2 Mesa-dri" ;;
      *) how= ;;
    esac
    why="Lalia needs GTK 3 and OpenGL, and this system does not have all of it."
    [ -z "$how" ] || why="$why
Enter this in a terminal, $after:

$how" ;;
  *"=>"*) exec "$here/lalia-app" "$@" ;;
  *) why="Lalia does not run on this system. It needs a Linux with glibc 2.35 or newer for x86-64." ;;
esac

echo "$why" >&2
log=${XDG_DATA_HOME:-$HOME/.local/share}/lalia-profiles/default-log.txt
mkdir -p "${log%/*}" && {
  echo "$(date +%s)000 app not started, the system lacks:"
  echo "$said" | grep -E "not found|cannot be|GLIBC" | sed "s/^[[:space:]]*/$(date +%s)000 app /"
} >> "$log"
if [ -n "$DISPLAY$WAYLAND_DISPLAY" ]; then
  zenity --error --no-markup --title=Lalia --text="$why" 2>/dev/null ||
    kdialog --title Lalia --error "$why" 2>/dev/null ||
    xmessage -center -default okay "$why" 2>/dev/null ||
    notify-send Lalia "$why" 2>/dev/null
fi
exit 1
