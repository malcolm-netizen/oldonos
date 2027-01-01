# oldonos

![](docs/images/banner.png)

AirPlay 2 for older Sonos speakers without native AirPlay, in sync with HomePods. Works with Play:1, Play:3 and Playbar on S2; S1 and other models are
[not tested yet](#speakers).

## Features

- Every Sonos speaker without native AirPlay appears in AirPlay, e.g. as "Office Sonos". No configuration required.
- Multi-room playback, together with HomePods and other AirPlay 2 speakers
- AAC and ALAC from the iPhone are passed to the speaker unchanged
- Volume in both directions, title and cover art
- Pause at the speaker disconnects only that room, or pauses the iPhone and all rooms ([your choice](#configuration))
- Guided installer with update and rollback, web interface for the settings
- The previous source and volume are restored after playback

## Speakers

| Speaker | S2 | S1 |
|---|---|---|
| Play:1, Play:3, Playbar | ✅ works | ❔ not tested yet |
| Sub (with a Play:3) | ✅ works | ❔ not tested yet |
| Connect, Connect:Amp (Gen 2) | ❔ not tested yet | ❔ not tested yet |
| Connect, Connect:Amp, Play:5 (Gen 1), ZP80 to ZP120 | S1 only | ❔ not tested yet |
| Stereo pairs, surround sets | ❔ not tested yet | ❔ not tested yet |

**Not tested yet does not mean incompatible.** Please open an issue with your result if you try one.

Play:5 (Gen 2) works too, but speakers with native AirPlay are skipped by default.

Tested with Sonos software 27.3 (build 86.11-82170), December 2026. A Sonos update may affect compatibility.

## Requirements

- **At least two Sonos speakers.** Starting the first room requires a second, idle speaker for about 4 seconds.
- **A Linux computer with a wired connection** (Ethernet), amd64 or arm64. Wi-Fi can cause dropouts and put rooms out of sync.
- **Only one bridge of this kind** in the network.
- **No other AirPlay receiver on the same computer.** The Debian packages replace Debian's `shairport-sync` and
  `nqptp` with their own versions.

## Installation

> [!NOTE]
> **This is the beta of 0.6.1**, for testing. The stable version is [0.6.0](https://github.com/malcolm-netizen/oldonos/tree/main).
>
> - **0.6.0 is already installed:** run `git fetch`, `git switch beta` and `./install.sh` in its folder. The settings are kept, and `./install.sh rollback`
>   returns to 0.6.0.
> - **If that rollback fails** with `unknown key`, the beta keeps running: 0.6.0 does not know the settings `helper_exclude` and `speaker_model`. Remove both
>   from [`config.json`](#configuration), then run `./install.sh rollback` again. Allowing the helper again
>   in the web interface leaves an empty `helper_exclude` behind; the next beta fixes that.
> - **Leave the beta** once 0.6.1 is released: `git switch main`, `git pull`, then `./install.sh`.
> - **Problems:** please open an issue with the output of `sudo oldonos --report`.

### Installer (Linux, 64-bit)

Install Git first: `sudo apt install git` on Debian and Raspberry Pi OS, `sudo dnf install git` on Fedora, `sudo zypper install git` on
openSUSE, `apk add git` on Alpine. Then:

```sh
git clone -b beta https://github.com/malcolm-netizen/oldonos.git
cd oldonos
./install.sh
```

<img src="docs/images/installer.png" width="560" alt="The installer: six numbered steps, progress bar and live log">

The defaults work for most systems. The script builds oldonos from source, which takes a few minutes, and starts it. There are two types of
installation; on Debian the script asks which one to use:

| Type | Supported on | Installs |
|---|---|---|
| **Local** | Debian 13, Raspberry Pi OS 13 | system packages |
| **Container** | any Linux with systemd and Podman 5.0 or newer, Alpine | a Podman container, isolated from the system |

The script also asks for a user name and password for the web interface. It lists missing packages, stopped services and closed firewall ports,
and asks once before changing anything. Use `./install.sh --verbose` for plain output without progress bar and live log.

Tested on Debian 13, Fedora 45, Alpine 3.23 and openSUSE Leap 16. On a read-only system, such as an openSUSE transactional server, the script names
the command for missing packages instead of installing them.

```sh
sudo oldonos --status                  # check
./install.sh update                    # install the latest version, settings are kept
./install.sh rollback                  # return to the previously installed version, settings are kept
./install.sh uninstall                 # remove; asks whether to delete the settings as well
```

- The build requires 1 GB of memory and 4 GB of free disk space. For a Raspberry Pi Zero 2 W, [build on a Mac](#building-on-a-mac-for-a-small-raspberry-pi) instead.
- The build files stay on the computer, about 2 GB. `sudo podman image prune` frees half of it; note that it removes the untagged, unused images of
  all programs that use Podman as root. The next update then takes longer.

<details>
<summary>Manual installation on Debian 13 and Raspberry Pi OS 13</summary>

```sh
# install or update
sudo apt install podman
sudo rm -rf debs && mkdir debs
sudo podman build --network=host --target oldonos -o debs .
sudo apt install ./debs/*.deb

# remove, settings are kept; use "purge" instead of "remove" to delete them
sudo apt remove oldonos oldonos-airplay
```

Only if a firewall is active (Debian and Raspberry Pi OS have none by default): open the ports in [deploy/firewall.md](deploy/firewall.md).

</details>

Optional on Debian: the AAC encoder lets oldonos switch to AAC when the speakers' wireless network is congested:

```sh
echo "deb http://deb.debian.org/debian trixie non-free" | sudo tee /etc/apt/sources.list.d/non-free.list    # not on Raspberry Pi OS
sudo apt update
sudo apt install libfdk-aac2t64
sudo systemctl restart oldonos
```

### Building on a Mac, for a small Raspberry Pi

For a Mac with an Apple chip and [Homebrew](https://brew.sh).

```sh
# install Podman (once)
brew install podman
podman machine init
podman machine start

# build
git clone -b beta https://github.com/malcolm-netizen/oldonos.git
cd oldonos
podman build --platform linux/arm64 --target oldonos -t oldonos-debs .    # takes a few minutes
podman create --name oldonos-debs oldonos-debs none
podman cp oldonos-debs:/ debs

# copy the two packages to the Raspberry Pi
scp debs/*.deb pi@raspberrypi.local:    # adjust user and host name

# clean up
podman rm oldonos-debs
podman rmi oldonos-debs
```

Then on the Raspberry Pi:

```sh
sudo apt install ./oldonos*.deb    # installs all dependencies
sudo oldonos --status
```

### Docker Compose

For systems that already use Docker. Requires Docker 23 or newer with Buildx and Compose 2, and a running avahi-daemon. Docker Desktop for Mac or Windows is not supported.

Installation, update and removal were tested on Debian 13, but not with real speakers.

```sh
# install
git clone -b beta https://github.com/malcolm-netizen/oldonos.git
cd oldonos
sudo docker compose up -d --build
sudo install -m 755 deploy/oldonos /usr/local/bin/oldonos

# check
sudo oldonos --status

# update
git pull
sudo docker compose up -d --build

# remove, settings are kept in data/
sudo docker compose down
sudo rm /usr/local/bin/oldonos
```

- Only if a firewall is active: open the ports in [deploy/firewall.md](deploy/firewall.md)

## Usage

![Output of --status and --log](docs/images/status.png)

*Simulated speakers and songs*

Play something on the iPhone, open the AirPlay list and select the room. Commands:

| Command | Shows |
|---|---|
| `sudo oldonos --status` | state of every room |
| `sudo oldonos --log` | starts, songs, problems, stops |
| `sudo oldonos --network` | how the speakers are connected |
| `sudo oldonos --refresh` | searches for speakers, then shows the status |
| `sudo oldonos --debug` | detailed live log |
| `sudo oldonos --report` | report for support requests: versions, speakers, settings, recent problems |
| `sudo oldonos --login` | enables the web interface or changes its user name and password |

```
Room           Address      State              Received     Sent                   Buffer   Sent again    Song
Hall           192.0.2.20   ○ ready
Office + Sub   192.0.2.11   ● playing 31 min   AAC 48 kHz   unchanged 0.3 Mbit/s   286 ms   1 of 64,190   ♪ Some Song – Some Band
native AirPlay: Kitchen
```

**Rooms out of sync?** Pause for more than 8 seconds, then play again. This happens on a slow network, usually Wi-Fi.

To report a problem, open an issue and include the output of `sudo oldonos --report`, or of *Create report* in the web interface. The report
contains no room names, addresses or songs, and is never sent automatically.

## Configuration

Optional.

**Web interface:** `http://ADDRESS:7099/settings`, using the address of the computer. It configures which speakers appear in AirPlay, their names,
which ones may be used as helpers, the maximum volume for all or single rooms, and what pause at the speaker does. `sudo oldonos --login` enables it or changes the password,
`sudo oldonos --no-login` disables it. The connection is not encrypted: use a unique password and never expose the port to the Internet.

<img src="docs/images/web-interface.png" width="400" alt="The web interface: speakers, AirPlay names, helpers and maximum volume">

*Example with invented rooms*

**Configuration file:** contains all settings, including those of the web interface:

| Installed with | File |
|---|---|
| Debian packages | `/var/lib/oldonos/config.json` |
| Docker Compose | `data/config.json` |
| Podman | `/srv/oldonos/config.json` |

Changes apply within 30 seconds, without a restart. `sudo oldonos --debug` shows errors in the file. Example:

```json
{
  "exclude": ["Garage"],
  "names": {"Living Room": "Lounge"},
  "volume_max": 80,
  "follow_speaker": true
}
```

All settings and troubleshooting: [docs/details.md](docs/details.md).

## Documentation

[Details](docs/details.md) · [Speakers](docs/protocol.md) · [Measurements](docs/measured.md) · [Development](docs/development.md) ·
[Changelog](CHANGELOG.md)

## About

A hobby project: I wanted AirPlay on my own older Sonos speakers. Maybe it helps others, too. Developed with AI assistance.

It is tested in one household only and comes without warranty or promise of support. Not affiliated with, endorsed or supported by Sonos or Apple.

## License

MIT; the patches for nqptp are GPL-2.0, those for shairport-sync have its license: [NOTICE.md](NOTICE.md).

## Acknowledgments

[shairport-sync](https://github.com/mikebrady/shairport-sync) and [nqptp](https://github.com/mikebrady/nqptp) by Mike Brady do the hard part,
receiving AirPlay 2 and its clock. [AirConnect-Sonos](https://github.com/thomasdye12/AirConnect-Sonos) found the way to the speakers.
