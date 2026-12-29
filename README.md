# oldonos

![](docs/images/banner.png)

AirPlay 2 for Sonos speakers without it, in step with HomePods. Works with Play:1, Play:3 and Playbar on S2; S1 and other models are
[not tested yet](#speakers).

## Features

- Every Sonos speaker without AirPlay appears in the AirPlay list, e.g. as "Office Sonos". Nothing has to be entered.
- Several rooms at once, together with HomePods and other AirPlay 2 speakers
- AAC and ALAC from the iPhone go to the speaker unchanged
- Volume, title and cover; on request, volume, pause and play at the speaker reach the iPhone
- Afterwards the speaker gets its former source and volume back

## Speakers

| Speaker | S2 | S1 |
|---|---|---|
| Play:1, Play:3, Playbar | ✅ works | ❔ not tested yet |
| Sub (with a Play:3) | ✅ works | ❔ not tested yet |
| Connect, Connect:Amp (Gen 2) | ❔ not tested yet | ❔ not tested yet |
| Connect, Connect:Amp, Play:5 (Gen 1), ZP80 to ZP120 | S1 only | ❔ not tested yet |
| Stereo pairs, surround sets | ❔ not tested yet | ❔ not tested yet |

**Not tested yet does not mean incompatible:** nobody has reported a result. Please open an issue if you try one.

Play:5 (Gen 2) works too. Speakers with AirPlay of their own like this one are left out by default.

Tried with Sonos software 27.3 (build 86.11-82170), December 2026. An update by Sonos can change how the speakers behave.

## Requirements

- **At least two Sonos speakers.** To start the first room, a second one that is stopped helps for about 4 s.
- **A Linux computer with a cable**, amd64 or arm64. Over Wi-Fi it can congest the radio of the speakers.
- **Only one such bridge** in the network.
- **No other AirPlay receiver on the same computer.** With the Debian packages, `apt` removes `shairport-sync` and `nqptp` of Debian: oldonos brings
  its own.

## Installation

### With the script, on Linux (64 bit)

Git is needed first: `sudo apt install git` on Debian and Raspberry Pi OS, `sudo dnf install git` on Fedora, `sudo zypper install git` on
openSUSE, `apk add git` on Alpine. Then:

```sh
git clone https://github.com/malcolm-netizen/oldonos.git
cd oldonos
./install.sh
```

Mostly pressing Enter is enough. The script builds everything from source, some minutes, and starts oldonos:

| | Where | What you get |
|---|---|---|
| **Local** | Debian 13, Raspberry Pi OS 13 | packages of the system |
| **Container** | every Linux with systemd and Podman 4.4 or newer, and Alpine | a container of Podman, apart from the rest of the system |

It goes through six numbered parts, one after the other, with a bar and the live log while it builds; `./install.sh --verbose` shows plain
lines instead. On Debian it asks which of the two. It also asks for a name and password of the settings page in the browser. It shows what is missing on the
computer, packages, services and ports of a firewall, and asks once before it changes that. Tried on Debian 13, Fedora 45, Alpine 3.23 and
openSUSE Leap 16.

```sh
sudo oldonos --status                  # check
./install.sh update                    # get and install the newest version, the settings stay
./install.sh uninstall                 # remove, asks whether to delete the settings, too
```

- Building needs 1 GB of memory and 4 GB of free space. Too much for a Raspberry Pi Zero 2 W: build [on a Mac](#building-on-a-mac-for-a-small-raspberry-pi) instead.
- `sudo podman image prune -a` frees about 2 GB afterwards: it removes all images of Podman that no container uses.

<details>
<summary>The same by hand, on Debian 13 and Raspberry Pi OS 13</summary>

```sh
# install or update
sudo apt install podman
sudo rm -rf debs && mkdir debs
sudo podman build --network=host --target oldonos -o debs .
sudo apt install ./debs/*.deb

# remove, the settings stay; "purge" instead of "remove" deletes them, too
sudo apt remove oldonos oldonos-airplay
```

Only if a firewall is active (Debian and Raspberry Pi OS have none by default): open the ports in [deploy/firewall.md](deploy/firewall.md).

</details>

Optional on Debian, lets oldonos change to AAC when the radio of the speakers is busy:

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

### Docker Compose

For those who use Docker already. Needs a running avahi-daemon. Not for Docker Desktop on a Mac or Windows.

Install, update and remove were tried on Debian 13, but not with real speakers.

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
| `sudo oldonos --report` | versions, speakers, settings and the last problems, to send to somebody who helps |
| `sudo oldonos --login` | nothing: it switches the settings page on or sets a new name and password |

```
Room           Address      State              Received     Sent                   Buffer   Sent again    Song
Hall           192.0.2.20   ○ ready
Office + Sub   192.0.2.11   ● playing 31 min   AAC 48 kHz   unchanged 0.3 Mbit/s   286 ms   1 of 64,190   ♪ Some Song – Some Band
native AirPlay: Kitchen
```

Something does not work? Add the text of `sudo oldonos --report`, or of *Create report* on the settings page, to an issue. Names of rooms,
addresses and songs are left out, and nothing is sent by itself.

## Configuration

Not needed to start.

In the browser: `http://ADDRESS:7099/settings`, with the address of the computer. The page shows all speakers: which appear in AirPlay, under
what name and which may help others, and the loudest volume. `sudo oldonos --login` switches it on or sets a new password,
`sudo oldonos --no-login` switches it off. The connection is not encrypted: use a password you have nowhere else, and never open the port to the
Internet.

Everything else is in a file, also what the page changes. Create it with `sudo nano` and the path:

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
