# Changelog

## Unreleased

- After a crash, a borrowed speaker that is in use by now (e.g. it plays the TV) only gets its mute state back, without Stop and its former URI.

## 0.6.0

First public version. Earlier numbers were private versions.

- The AAC encoder is no longer part of the program. It is that of the system, if it is installed; without it ALAC is sent.
- `install.sh` works on Debian 13, Raspberry Pi OS 13, Fedora and Alpine. It looks for the packages it needs and installs none itself.
- `compose.yaml` for Docker Compose, for every other Linux.
