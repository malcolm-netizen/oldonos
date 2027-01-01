# oldonos

![](docs/images/banner.png)

AirPlay 2 for Sonos speakers without it, in step with HomePods.

## Features

- Every Sonos speaker without AirPlay appears in the AirPlay list, e.g. as "Office Sonos". Nothing has to be entered.
- Several rooms at once, together with HomePods and other AirPlay 2 speakers
- AAC and ALAC from the iPhone go to the speaker unchanged
- Volume, title and cover; on request, volume, pause and play at the speaker reach the iPhone
- Afterwards the speaker gets its former source and volume back

## New: beta of 0.6.1

With a guided installer, settings in the browser and `./install.sh rollback`. For testing; this page describes the stable version 0.6.0.

[<img src="https://raw.githubusercontent.com/malcolm-netizen/oldonos/v0.6.1-beta.1/docs/images/installer.png" width="480" alt="The installer of the beta">](https://github.com/malcolm-netizen/oldonos/tree/beta#installation)

**[Install the beta](https://github.com/malcolm-netizen/oldonos/tree/beta#installation)** · [What is new](https://github.com/malcolm-netizen/oldonos/releases/tag/v0.6.1-beta.1)

## Requirements

- **At least two Sonos speakers.** To start the first room, a second one that is stopped helps for about 4 s.
- **A Linux computer with a cable**, amd64 or arm64. Over Wi-Fi it can congest the radio of the speakers.
- **Only one such bridge** in the network.
- **No other AirPlay receiver on the same computer.** With the Debian packages, `apt` removes `shairport-sync` and `nqptp` of Debian: oldonos brings
  its own.

## Installation

### Debian 13, Raspberry Pi OS 13 (64 bit) – recommended

Building needs 1 GB of memory and 4 GB of free space. Too much for a Raspberry Pi Zero 2 W: build [on a Mac](#building-on-a-mac-for-a-small-raspberry-pi) instead.

```sh
# install
sudo apt install git podman
git clone https://github.com/malcolm-netizen/oldonos.git
cd oldonos
mkdir debs
sudo podman build --network=host --target oldonos -o debs .    # some minutes
sudo apt install ./debs/*.deb

# check
sudo oldonos --status

# free about 2 GB: removes all images of Podman that no container uses
sudo podman image prune -a

# update
git pull
sudo rm -rf debs && mkdir debs
sudo podman build --network=host --target oldonos -o debs .
sudo apt install ./debs/*.deb

# remove, the settings stay
sudo apt remove oldonos oldonos-airplay

# remove with the settings
sudo apt purge oldonos oldonos-airplay
```

- Only if a firewall is active (Debian and Raspberry Pi OS have none by default): open the ports in [deploy/firewall.md](deploy/firewall.md)
- `sudo ./install.sh` builds and installs in one go, `sudo ./install.sh uninstall` removes

Optional, lets oldonos change to AAC when the radio of the speakers is busy:

```sh
echo "deb http://deb.debian.org/debian trixie non-free" | sudo tee /etc/apt/sources.list.d/non-free.list    # not on Raspberry Pi OS
sudo apt update
sudo apt install libfdk-aac2t64
sudo systemctl restart oldonos
```

### Building on a Mac, for a small Raspberry Pi

For a Mac with an Apple chip and [Homebrew](https://brew.sh).

```sh
# needed once: Podman
brew install podman
podman machine init
podman machine start

# build
git clone https://github.com/malcolm-netizen/oldonos.git
cd oldonos
podman build --platform linux/arm64 --target oldonos -t oldonos-debs .    # some minutes
podman create --name oldonos-debs oldonos-debs none
podman cp oldonos-debs:/ debs

# copy the two packages to the Raspberry Pi
scp debs/*.deb pi@raspberrypi.local:    # your user and the name or address of the Raspberry Pi

# clean up
podman rm oldonos-debs
podman rmi oldonos-debs
```

Then on the Raspberry Pi:

```sh
sudo apt install ./oldonos*.deb    # brings everything it needs along
sudo oldonos --status
```

### Container, for any other Linux

Needs Docker 23 or newer with Buildx and Compose 2, and a running avahi-daemon. Not for Docker Desktop on a Mac or Windows.

Tried with Podman and systemd on openSUSE Leap 16. With Docker Compose, install, update and remove were tried on Debian 13, but not with real
speakers.

```sh
# install
git clone https://github.com/malcolm-netizen/oldonos.git
cd oldonos
sudo docker compose up -d --build
sudo install -m 755 deploy/oldonos /usr/local/bin/oldonos

# check
sudo oldonos --status

# update
git pull
sudo docker compose up -d --build

# remove, the settings stay in data/
sudo docker compose down
sudo rm /usr/local/bin/oldonos
```

- Only if a firewall is active: open the ports in [deploy/firewall.md](deploy/firewall.md)
- With Podman and systemd: [deploy/oldonos.container](deploy/oldonos.container), its first lines say how to install and update; on Fedora and Alpine also `./install.sh`
  - Needs Podman 5.0 or newer. With Podman 4.7 to 4.9, e.g. on Ubuntu 24.04, replace the line `StopTimeout=40` in
    `/etc/containers/systemd/oldonos.container` with `PodmanArgs=--stop-timeout 40`, also after every update. Older versions of Podman do not work.

## Usage

![Output of --status and --log](docs/images/status.png)

*The real program with simulated speakers and invented songs*

Play something on the iPhone, open the AirPlay list and choose the room. To see what happens:

| Command | Shows |
|---|---|
| `sudo oldonos --status` | what every room does |
| `sudo oldonos --log` | starts, songs, trouble, stops |
| `sudo oldonos --network` | how the speakers are connected |
| `sudo oldonos --refresh` | the rooms after a new search |
| `sudo oldonos --debug` | the detailed log, live |

```
Room           Address      State              Received     Sent                   Buffer   Sent again    Song
Hall           192.0.2.20   ○ ready
Office + Sub   192.0.2.11   ● playing 31 min   AAC 48 kHz   unchanged 0.3 Mbit/s   286 ms   1 of 64,190   ♪ Some Song – Some Band
native AirPlay: Kitchen
```

## Configuration

Not needed to start. Create the file with `sudo nano` and the path:

| Installed with | File |
|---|---|
| Debian packages | `/var/lib/oldonos/config.json` |
| Docker Compose | `data/config.json` |
| Podman | `/srv/oldonos/config.json` |

Changes take effect within half a minute, without a restart. `sudo oldonos --debug` names a mistake in it. An example:

```json
{
  "exclude": ["Garage"],
  "names": {"Living Room": "Lounge"},
  "volume_max": 80,
  "follow_speaker": true
}
```

All settings and troubleshooting: [docs/details.md](docs/details.md).

## Speakers tried

| Speaker | |
|---|---|
| Play:1, Play:3, Playbar | work |
| Sub with a Play:3 | works |
| Play:5 with AirPlay of its own | works, left out by default |
| Stereo pairs, surround sets, S1 system, all others | not tried |

Developed and tried with the Sonos S2 system, software 27.3 (build 86.11-82170), December 2026. An update by Sonos can change how the speakers
behave: with other versions it may work differently or not at all.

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
