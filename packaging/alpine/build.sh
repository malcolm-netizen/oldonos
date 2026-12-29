#!/bin/sh
# Both Alpine packages and their index in /packages/alpine/<architecture>/, the public key in /packages/keys/.
# Runs in the Dockerfile stage "apk-build". The key that signs them is made anew each time and only serves the image.
set -eu
export SPS_TAG NQPTP_TAG REV REPODEST=/packages OLDONOS_VERSION="$(/bridge/oldonos --version | sed 's/-\(alpha\|beta\)\./_\1/')"
export PACKAGER_PRIVKEY=/root/oldonos.rsa PACKAGER_PUBKEY=/etc/apk/keys/oldonos.rsa.pub
openssl genrsa -out "$PACKAGER_PRIVKEY" 4096 2>/dev/null
openssl rsa -in "$PACKAGER_PRIVKEY" -pubout -out "$PACKAGER_PUBKEY" 2>/dev/null
mkdir -p /packages/keys
cp "$PACKAGER_PUBKEY" /packages/keys/
for package in oldonos-airplay oldonos; do (cd "/work/alpine/$package" && abuild -F -d); done
