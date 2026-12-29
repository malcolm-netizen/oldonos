# Changelog

## 0.6.1 (beta)

- New: guided installer in six steps with a live log, for every Linux with systemd, and Alpine; with `update`, `rollback` and `uninstall`
- New: web interface for speakers, names, helpers and maximum volume
- New: `oldonos --report` for support requests
- New: `helper_exclude`, speakers that are never used as a helper (Kasper Nielsen)
- New: the Home app shows the speaker model and the versions (with Kasper Nielsen)
- Changed: the volume at the speaker always reaches the sender. `follow_speaker` only enables pause and play; without it, a pause at the speaker
  disconnects only that room.
- Fixed: rooms silent until the next song after a change of the sample rate or the clock
- Fixed: rooms out of sync when a device joined or left on a slow network
- Fixed: a borrowed speaker that is in use again is not stopped after a crash (Kasper Nielsen)
- Fixed: `--status` showed `connecting` for a stopped room with an unreachable speaker

## 0.6.0

First public version. Earlier numbers were private versions.

- The AAC encoder is no longer part of the program. It is that of the system, if it is installed; without it ALAC is sent.
- `install.sh` works on Debian 13, Raspberry Pi OS 13, Fedora and Alpine. It looks for the packages it needs and installs none itself.
- `compose.yaml` for Docker Compose, for every other Linux.
