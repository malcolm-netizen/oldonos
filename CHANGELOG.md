# Changelog

## 0.6.1 (alpha, not published)

- New: web interface at `http://ADDRESS:7099/settings` for speakers, AirPlay names, helpers and the maximum volume, for all or for single rooms. It is
  disabled until a user name and password are set by `install.sh` or `oldonos --login`; `oldonos --no-login` disables it again.
- New: `oldonos --report`, also in the web interface: versions, speakers with S1 or S2 and their software, settings and recent problems, without
  room names, addresses or songs. The issue form on GitHub asks for it.
- `install.sh` supports every Linux with systemd, and Alpine, using a container. On Debian 13 it offers a local or a container installation.
- `install.sh` has six numbered steps with progress bar and live log; `--verbose` shows plain output. It lists missing packages, stopped services
  and closed firewall ports, and asks once before changing anything. It requests administrator rights itself.
- `install.sh` supports read-only systems such as openSUSE's transactional server: it does not need `avahi-browse` there, and names the
  command for other missing packages.
- `./install.sh update` downloads and installs the latest version, `./install.sh rollback` returns to the previous one. If a build fails, the installer shows the reason.
- The sources of shairport-sync, nqptp and FFmpeg are verified against known commits; downloads are retried up to three times.
- Packages and image are built on GitHub with every change and once a week, to detect changes in external sources.
- The search for other bridges no longer depends on the model a bridge announces.
- `helper_exclude`: speakers that are never used as a helper, e.g. a soundbar connected to a TV. By Kasper Nielsen.
- After a crash, only the mute state is restored on a borrowed speaker that is in use again, e.g. for the TV. By Kasper Nielsen.
- The Home app shows oldonos as the manufacturer, the speaker model, and the versions of oldonos and shairport-sync (`speaker_model`), instead of
  `ShairportSync`. The model part is by Kasper Nielsen.
- The volume at the speaker always reaches the sender; `follow_speaker` only enables pause and play. It enabled both before. While it is
  disabled, a pause at the speaker disconnects only that room from AirPlay; before, the speaker started again by itself.
- Fixed: rooms could stay silent until the next song when the sender changed from 48 to 44.1 kHz or back, e.g. while another room was added.
- Fixed: the rooms could jump by up to half a second against HomePods when a device joined or left while the network was slow.
- Fixed: a room could stay silent until the next song if the sender gave its time by the clock of the former clock master.
- Fixed: `--status` showed `connecting` for a room that was stopped while its speaker was unreachable.
- Clearer wording in the installer, the commands and the documentation.

## 0.6.0

First public version. Earlier numbers were private versions.

- The AAC encoder is no longer part of the program. It is that of the system, if it is installed; without it ALAC is sent.
- `install.sh` works on Debian 13, Raspberry Pi OS 13, Fedora and Alpine. It looks for the packages it needs and installs none itself.
- `compose.yaml` for Docker Compose, for every other Linux.
