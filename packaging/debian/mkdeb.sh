#!/bin/bash
# The package oldonos: the bridge, its hooks and unit. The AirPlay receiver is a package of its own, see mkdeb-airplay.sh.
# Runs in the Dockerfile stage "oldonos-bridge-build".
set -euo pipefail
# 0.6.1~beta.1 is older than 0.6.1, 0.6.1-beta.1 would be newer
root=/pkg/oldonos version=$(/usr/bin/oldonos --version | tr - "~") arch=$(dpkg --print-architecture)
mkdir -p "$root"/{DEBIAN,usr/bin,usr/lib/oldonos/hooks,usr/lib/systemd/system,usr/lib/sysusers.d,usr/share/oldonos/licenses} /out-oldonos
cp /src/LICENSE /src/NOTICE.md /src/licenses/*.txt "$root/usr/share/oldonos/licenses/"
install -m 0755 /usr/bin/oldonos "$root/usr/bin/"
install -m 0755 /src/hooks/*.sh "$root/usr/lib/oldonos/hooks/"
install -m 0644 /src/packaging/debian/oldonos.service "$root/usr/lib/systemd/system/"
echo 'u oldonos - "oldonos bridge" /var/lib/oldonos' >"$root/usr/lib/sysusers.d/oldonos.conf"
cat >"$root/DEBIAN/control" <<C
Package: oldonos
Version: $version
Architecture: $arch
Maintainer: oldonos <root@localhost>
Depends: libc6 (>= 2.36), libgcc-s1, oldonos-airplay (>= 5.9), avahi-daemon, avahi-utils, init-system-helpers, systemd
Suggests: libfdk-aac2t64
Section: sound
Description: AirPlay 2 for Sonos speakers without it
 Finds the Sonos speakers in the network and gives each one its own AirPlay 2 receiver.
C
cat >"$root/DEBIAN/postinst" <<'S'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
    systemd-sysusers oldonos.conf
    deb-systemd-helper enable oldonos.service >/dev/null
    [ ! -d /run/systemd/system ] || { systemctl daemon-reload; deb-systemd-invoke restart oldonos.service || true; }
fi
S
cat >"$root/DEBIAN/prerm" <<'S'
#!/bin/sh
set -e
if [ "$1" = remove ] && [ -d /run/systemd/system ]; then deb-systemd-invoke stop oldonos.service; fi
S
cat >"$root/DEBIAN/postrm" <<'S'
#!/bin/sh
set -e
[ "$1" != purge ] || { deb-systemd-helper purge oldonos.service >/dev/null || true; rm -rf /var/lib/oldonos; }
[ ! -d /run/systemd/system ] || systemctl daemon-reload || true
S
chmod 0755 "$root"/DEBIAN/p*
dpkg-deb --root-owner-group --build "$root" "/out-oldonos/oldonos_${version}_$arch.deb"
