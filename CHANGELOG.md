# Changelog

## 0.6.1 (beta, not published)

- New: a settings page in the browser, `http://ADDRESS:7099/settings`: speakers in AirPlay, their names, who may help, the loudest volume of
  all or of single rooms. It is off until a name and a password are set, by `install.sh` or `oldonos --login`; `oldonos --no-login` switches it off
  again.
- New: `oldonos --report`, also on the settings page: versions, speakers with S1 or S2 and their software, settings and the last problems, without
  names, addresses and songs. The form for problems on GitHub asks for it.
- `install.sh` installs on every Linux with systemd and on Alpine, as a container; on Debian 13 it asks: local, as packages, or container.
- `install.sh` shows six numbered parts, a bar and the live log while it builds; `--verbose` shows plain lines. A wrong answer is asked again, and
  keys pressed too early do not answer a question.
- `install.sh` is simpler: it shows missing packages, services that are off and closed ports of firewalld or ufw together and asks once before it
  changes them. It gets the rights of the administrator itself, and `./install.sh update` gets and installs the newest version. If the build
  fails it says why: download, memory, disk or a source that was changed.
- The sources of shairport-sync, nqptp and FFmpeg are compared with the commits this version was made with; a download is tried three times.
- Packages and image are built on GitHub with every change and once a week, to notice changes in the sources of others.
- The search for another bridge no longer depends on the model a bridge announces.
- `helper_exclude`: zone names that are never borrowed as a helper, e.g. a soundbar that plays the TV. By Kasper Nielsen.
- After a crash, a borrowed speaker that is in use by now (e.g. it plays the TV) only gets its mute state back, without Stop and its former URI. By
  Kasper Nielsen.
- The Home app shows oldonos as the maker, the speaker as the model, and the versions of oldonos and shairport-sync (`speaker_model`), instead of
  `ShairportSync`. The model part is by Kasper Nielsen.
- A room that was stopped while its speaker could not be reached is shown as `ready` again. `--status` said `connecting` until the next
  start; the room itself worked.

## 0.6.0

First public version. Earlier numbers were private versions.

- The AAC encoder is no longer part of the program. It is that of the system, if it is installed; without it ALAC is sent.
- `install.sh` works on Debian 13, Raspberry Pi OS 13, Fedora and Alpine. It looks for the packages it needs and installs none itself.
- `compose.yaml` for Docker Compose, for every other Linux.
