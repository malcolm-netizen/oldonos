# Changelog

## Unreleased

- AirPlay announces the model of the speaker and Sonos as its maker (`speaker_model`), so iOS shows the icon it shows for Sonos' own AirPlay speakers. Patch for shairport-sync: `general.model` and `general.manufacturer`.

## 0.6.0

First public version. Earlier numbers were private versions.

- The AAC encoder is no longer part of the program. It is that of the system, if it is installed; without it ALAC is sent.
- `install.sh` works on Debian 13, Raspberry Pi OS 13, Fedora and Alpine. It looks for the packages it needs and installs none itself.
- `compose.yaml` for Docker Compose, for every other Linux.
