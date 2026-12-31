# Runs as root in an official image of Fedora Silverblue, for silverblue.py. The
# test's own programs lie in a root of their own, so the app sees only the
# libraries of the unchanged image.
set -eo pipefail
cd "$(dirname "$0")"
. /etc/os-release
echo "SYSTEM $PRETTY_NAME $OSTREE_VERSION"
rpm -qa | sort > /tmp/before
useradd -m friend
home=$(getent passwd friend | cut -d: -f6)
cp -r got tool "$home/"
chown -R friend: "$home"
su - friend -c 'set -e; for one in new old; do
  [ -d got/$one ] || continue
  mkdir $one
  (cd got/$one && sha256sum --check lalia-linux.tar.gz.sha256)
  tar xzf got/$one/lalia-linux.tar.gz -C $one
  chmod +x got/$one/lalia-profile
done'

missing=$(su - friend -c 'cd new/lalia; for f in $(find . -name lalia-app -o -name lalia-highlight-worker -o -name "*.so*"); do
  ldd $f 2>/dev/null | grep "not found" | sed "s|^|$f |"; done' || true)
[ -z "$missing" ] || { echo "FAILED: the image lacks libraries"; echo "$missing"; exit 1; }

dnf5 -y -q --installroot=/tools --use-host-config --setopt=install_weak_deps=False install \
  xorg-x11-server-Xvfb xdotool xclip wmctrl openbox ImageMagick xkbcomp xkeyboard-config dbus-daemon \
  > /tmp/dnf.log 2>&1 || { tail -20 /tmp/dnf.log; exit 9; }
bin=$(realpath -m /usr/local)/bin
mkdir -p "$bin"
for one in Xvfb xdotool xclip wmctrl openbox import dbus-daemon; do
  printf '#!/bin/sh\nLD_LIBRARY_PATH=/tools/usr/lib64 XDG_CONFIG_DIRS=/tools/etc/xdg XDG_DATA_DIRS=/tools/usr/share exec /tools/usr/bin/%s "$@"\n' \
    $one > "$bin/$one"
  chmod +x "$bin/$one"
done
command -v xkbcomp > /dev/null || ln -s /tools/usr/bin/xkbcomp /usr/bin/xkbcomp
# Only the link above is new, no package.
rpm -qa | sort | diff /tmp/before -

mkdir -p /tmp/.X11-unix
chmod 1777 /tmp/.X11-unix
code=0
su - friend -c 'Xvfb :7 -screen 0 1280x800x24 -nolisten tcp > xvfb.log 2>&1 & X=$!; trap "kill $X" EXIT
  until [ -e /tmp/.X11-unix/X7 ]; do kill -0 $X || { cat xvfb.log; exit 8; }; sleep 0.2; done
  export DISPLAY=:7 PATH=/usr/local/bin:$PATH
  export DBUS_SESSION_BUS_ADDRESS=$(dbus-daemon --config-file=/tools/usr/share/dbus-1/session.conf --fork --print-address)
  [ ! -d old ] || old="--old old/lalia/lalia got/old/lalia-profile"
  python3 tool/two-copies.py new/lalia/lalia got/new/lalia-profile result $old' || code=$?
mkdir result
cp "$home"/result/*.png "$home"/result/*.txt "$home"/result/*.json result/ || true
[ $code = 0 ] || exit $code

# What a person reads if a part of the system is gone. On a real one this file exists.
touch /run/ostree-booted
mkdir /tmp/gone
mv /usr/lib64/libGLESv2.so.2* /tmp/gone/
ldconfig
said=$(su - friend -c new/lalia/lalia 2>&1) && { echo "FAILED: Lalia starts without OpenGL ES"; exit 1; }
echo "$said"
grep -q "^rpm-ostree install .*libglvnd-gles" <<< "$said" || { echo "FAILED: no command for this system"; exit 1; }
echo "GREEN: the unchanged image runs Lalia, and says what to do when a part is missing"
