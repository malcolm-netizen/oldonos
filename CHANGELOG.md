# Changelog

## Unreleased

- `helper_exclude`: zone names that are never borrowed as a helper, e.g. a soundbar that plays the TV.

## 0.6.0

First public version. Earlier numbers were private versions.

- The AAC encoder is no longer part of the program. It is that of the system, if it is installed; without it ALAC is sent.
- `install.sh` works on Debian 13, Raspberry Pi OS 13, Fedora and Alpine. It looks for the packages it needs and installs none itself.
- `compose.yaml` for Docker Compose, for every other Linux.
