# Details

Installing: [README](../README.md). All files are in the data directory `/var/lib/oldonos`, also inside the container.

## How it works

One container runs one `nqptp`, one `shairport-sync` per room and the bridge, which starts and watches them:

```
 iPhone / Mac ──AirPlay 2──▶ shairport-sync "Office Sonos" ──PCM FIFO──▶ bridge ──UDP 7020──▶ Sonos (Office)
       │                       (pipe backend, PTP-paced)        /var/lib/oldonos/pipes/office.pipe     ▲  │
       │                                 ▲                                                    │  │ SNTP
       └──PTP──▶ nqptp ──shm /dev/shm/nqptp-<name>──────────────▶ session clock ─────────────┘◀─┘
```

A second FIFO, `frames/office.pipe`, carries Apple's own frames as they came; see *Formats*.

A session uses the native Sonos transport (from [AirConnect-Sonos](https://github.com/thomasdye12/AirConnect-Sonos)):

1. Stop the speaker and note what it was doing.
2. Join it to a *helper*, another Sonos that is stopped, with the bridge as source of audio and time.
3. Send the audio. After 3 s (at once after its button was pressed, or with a helper that plays already) make the speaker its own coordinator (*promotion*) and give the helper back.
4. When AirPlay stops for more than 8 s (longer after its button was pressed, see *Buttons of the speaker*), restore the speaker: alone, stopped, with its former source, volume and mute state. Then ask it for
   these; if it accepted the commands but did not follow, retry once and record it in the detailed log ("accepted, but ...").

**Several rooms at once.** Only the first room needs a stopped helper, for about 4 s. It is one whose speaker is wired, if there is one.
The others wait up to 8 s without touching their speakers, then they get a helper as well: usually the first room itself, which keeps playing.

A helper is chosen in this order: a free speaker, one that helps another room already (two rooms at most), one whose own room is about to
start, one that plays for another room. A speaker with native AirPlay is taken last, because AirPlay may be starting it at the same
moment. After a failed start, the next attempt waits for a dedicated helper.

**Protecting the network.** Sending everything again to a speaker on a congested way makes it worse, so:

| Limit | What happens |
|---|---|
| all speakers together, Subs included | at most 320 missing packets per second again, 600 at once after a quiet time; the rest waits, the speakers take turns |
| a speaker asks for 90 % of the packets sent (at least 100) within 5 s, twice in a row | nothing more is sent to it, a new session after 15 s or more |
| several rooms lost within 15 s | nothing is sent to them for 30 s, then they come back 5 s apart; new starts wait, too |
| 8 failed tries | the room gives up until AirPlay starts it again |

**Sync.** The bridge is the speaker's clock and runs at the PTP rate of the AirPlay group. Latency =
`hold_ms` (buffer) + `lead_ms` (time in advance), calibrated once per room.

What is known about the speakers and how sure it is: [docs/protocol.md](protocol.md). Which folder does what:
[development.md](development.md).

## Speakers are found, not configured

- The bridge searches at the start and every 5 minutes (SSDP, then the speaker list every Sonos knows). Every visible
  speaker gets a player, except Boosts and speakers with native AirPlay (they can still be helpers). Those are
  recognised by mDNS.
- A new speaker gets its player while the others keep playing, a renamed one is changed. A player is removed when its
  speaker was missing in 3 runs in a row, and never during a session. If mDNS does not answer, all players stay.
- `/var/lib/oldonos/state/speakers.json` stores what was found. If the search gets no answer after a restart, these addresses are
  asked. `/var/lib/oldonos/state/allocations.json` keeps the ports and the AirPlay ID of a room, so that iPhones recognise it.

`include`, `exclude` and `names` below only select and rename.

## Configuration

`/var/lib/oldonos/config.json`, all keys optional, see `config.example.json`. Changes take effect while the service runs, those
marked ® after a restart. An invalid file is reported and ignored; at the start it keeps the service
from coming up.

The web interface (`/settings` on `http_port`) changes `exclude`, `include`, `helper_exclude`, `names`, `volume_max` (also of single rooms) and `follow_speaker`; it keeps everything
else in the file. User name and password hash (PBKDF2) are stored in `web-login.json` in the data directory.

| key | default | meaning |
|---|---|---|
| `include` / `exclude` | `[]` | only these zone names / all but these get a player |
| `helper_exclude` | `[]` | zone names that are never borrowed as a helper, e.g. a soundbar that plays the TV. Without another helper the room does not start (`no free helper`) |
| `native_airplay` | `"skip"` | `"bridge"`: speakers with native AirPlay get a player, too. They are then in the AirPlay list twice, start after all other rooms, and still help only if nobody else can. Tested with one Play:5: in sync, but every room is one more stream for the sending device; if that one is on Wi-Fi, it can be too much for it |
| `names` | `{}` | AirPlay name per zone: `{"Living Room": "Lounge"}` |
| `name_suffix` | `"Sonos"` | AirPlay name = zone name + suffix |
| `seed_ips` | `[]` | addresses to ask in addition, for networks that block multicast |
| `discovery_interval_s` | `300` | time between two searches |
| `timing.default` | `{"lead_ms": 400, "hold_ms": 420}` | see *Sync* (0..3000 ms); a new `lead_ms` counts from the next session on |
| `timing.rooms` | `{}` | the same per room, also `volume_max` |
| `volume_max` | `100` | Sonos volume at full AirPlay volume |
| `follow_speaker` | `false` | pause and play at the speaker or in the Sonos app reach the sender, see *Buttons of the speaker*; the volume always does. `false`: a pause only disconnects that room |
| `format` | `"auto"` | how the audio is sent, see *Formats*; `"pcm"` (as until 0.2.0), `"alac"` or `"aac"` = the same for all rooms |
| `helper_timeout_s` | `60` | how long a start waits for a helper |
| `sonos_metadata` | `"promotion"` | title and cover for the speaker at the start; `"off"` = never |
| `sonos_metadata_refresh` | `"repromote"` | also at a track change; `"off"` = only at the start |
| `source_token` | `"helper"` | makes the speaker report `PLAYING`, needs a Sonos with AudioIn; `"empty"` = paused |
| `blame_window_s` | `30` | a stream loss this soon after a refresh or promotion counts against it (twice in 1 h: 6 h off) |
| `http_port` ® | `7099` | web server: now playing, covers (the speakers fetch them, too) and the speakers' reports of their volume and buttons; `0` = off |
| `local_ip` ® | `"auto"` | address of the bridge the speakers talk to |
| `base_port` ® | `7100` | RTSP port of the first room; UDP from 6100, 20 per room |
| `max_rooms` ® | `20` | number of port/ID slots; nqptp serves 16 rooms at most (`MAX_CLIENTS`), more are untested |
| `speaker_model` ® | `true` | what the Home app shows in the details of a room: maker `oldonos`, model e.g. `Sonos Play:1`, version e.g. `odn0.6.1-sps5.9` (oldonos and shairport-sync). The name and the icon stay the same. Home may go on showing the old details of a room it knows; `false`: `ShairportSync` as before |
| `shairport_verbose` ® | `false` | run shairport-sync with `-v` |
| `hooks_dir` ® | `/usr/lib/oldonos/hooks` | the hook scripts |

Rooms are named after their zone, `"Büro"` → `buero`, in files, logs and `timing.rooms`.

```
/var/lib/oldonos/config.json          configuration
/var/lib/oldonos/state/               found speakers, ports per room, shairport-sync configurations
/var/lib/oldonos/state/log.jsonl      the short log for `--log`, the last 1000 to 2000 lines
/var/lib/oldonos/state/oldonos.sock   for the commands, only root or the user of the service may use it
/var/lib/oldonos/pipes/, /var/lib/oldonos/meta/  FIFOs from shairport-sync: audio, metadata
/var/lib/oldonos/req/, ack/           requests of the hooks, their acknowledgement
/var/lib/oldonos/snap/<uuid>.json     what a borrowed speaker was doing; leftovers are restored at the start
/var/lib/oldonos/cap/                 recordings of what was sent: `echo 30 > /var/lib/oldonos/cap/<room>.trigger`
```

## Buttons of the speaker

Volume and mute always reach the sender. Pause and play are off by default: `"follow_speaker": true` in `config.json`, or the web interface, enables
them without a restart, also for playing rooms. While they are off, a pause at the speaker only
disconnects that room from AirPlay, and the others play on.

| At the speaker or in the Sonos app | What happens |
|---|---|
| volume | the sender's slider of this room follows. Above `volume_max` it shows full and the speaker stays as loud as set |
| mute, unmute | the sender's volume goes to mute, and back to the former one |
| pause while it plays | the sender pauses, and with it all rooms of the group; if disabled, only this room leaves AirPlay |
| play (the same button) | the sender plays again; sound was back 1.7 to 2.1 s after the button (Play:3 with a Sub) |
| play/pause while the sender is paused from its own side and the room still has its session | the sender plays (derived from the code, not tested) |
| next, previous song | not offered for our stream |
| something else chosen for this room | the sender is not paused, the room is left alone |

Tested on real speakers: volume, pause and play, and that next and previous are not offered. The rest is derived from the code.

**It needs**

- `http_port` not `0`, reachable from the speakers ([firewall](../deploy/firewall.md)): they report there. Without the reports the slider
  does not follow; a pause is still detected by polling the speaker (derived from the code, not tested).
- For pause and play: `source_token` `"helper"` and another Sonos with a line-in (e.g. a Play:5; a Play:3 or Playbar has none), see
  `docs/protocol.md`, "Becoming its own coordinator". Without one the log says `source=empty` at the promotion and only the volume follows.
  The same applies while the bridge has disabled that source after errors (`blame_window_s`).
- The receiver `oldonos-airplay` of this version.

**How long a paused room is kept:** 5 min from the press of its button, so that playback resumes immediately; then the speaker is restored and
stays stopped. Only the room whose button was pressed: the others, and a pause made on the iPhone, have the usual 8 s once the sender has
disconnected. Also if you remove that room in AirPlay while it is paused, its speaker stays borrowed for that time.

**Known limits**

- A sender that does not pause leaves that speaker silent until the next song (needs `sonos_metadata_refresh` `"repromote"`).
- Tested with an iPhone; the volume also with a HomePod as the sender (without a Sonos, `docs/measured.md`, "Volume back to the sender").
  Stereo pairs and surround sets are not tested.

**A room or its Sub stays silent**

1. A room: take the next song, or, while the sender plays, remove the room in AirPlay, wait about 10 s and add it again.
2. A Sub: once, new sessions did not help. It was heard again after pause and play in a group made in the Sonos app, without the bridge.
   Why is open (`docs/protocol.md`, "Becoming its own coordinator").
3. Then look at the log (`oldonos --log`, `--debug`), see *Troubleshooting*.

**How it works**

| Part | |
|---|---|
| Hearing of it | `SUBSCRIBE` to the `RenderingControl` and `AVTransport` events of the speaker, renewed every 5 min; `NOTIFY` comes to `http_port` and is taken only from the speaker of that room. A speaker that refuses the audio, or has not asked for the time for 5 s, is asked for its state |
| Passing it on | `room/volume.rs` (the inverse of `map_volume`), only once the speaker has the stream itself, and 1 s after the bridge has set a volume |
| Receiver | patches `shairport-sync-volume-pipe.patch` and `-pipe-commands.patch`, `-leave.patch`: a FIFO named by `VOLUME_PIPE`; each line is `pause`, `play`, `leave` or an AirPlay volume with, optionally, how exact it is. Commands count each; of the volumes only the latest one, and one that says nothing new is ignored |
| No loop | what the bridge has set itself is no change. Only one volume is on its way at a time; when it comes back as `pvol`, the speaker is not set to it again |
| After a pause | the speaker takes no audio any more, so the room gets a new session once the sender has paused. It "plays" silence, and the next press is reported again. `play` is sent once more if there is no sound after 2 s |

## Formats

Every room has its own receiver, format and buffer, so different rooms can play different music. With `format: "auto"`:

| AirPlay delivers | The speaker gets | Mbit/s |
|---|---|---|
| AAC, 44.1 or 48 kHz (Apple Music) | the same frames, unchanged | about 0.3 |
| ALAC, 44.1 kHz with 16 bit or 48 kHz with 24 bit | the same frames, unchanged | 0.9 to 1.7 |
| anything else: other apps, a pause, the first moment of a song | made by the bridge from PCM: ALAC, 44.1 kHz, 16 bit; AAC if the source is AAC | about 0.9 |

With `"alac"`, `"aac"` (320 kbit/s) or `"pcm"` (1.4 Mbit/s) the bridge makes the same for all rooms. The iPhone is offered both codecs with
both rates in stereo and chooses itself, one rate for the whole group. In our tests Apple Music sent AAC, also with lossless enabled. AirPlay has no 96 kHz.

**AAC of the bridge's own** needs the encoder of the system, `libfdk-aac.so.2`; the log says at the start whether it was found. Without it ALAC is sent
instead, also with `"aac"`, and the change of all rooms to AAC (below) does not happen.

shairport-sync still decodes everything. **Where one of Apple's frames is missing, this PCM takes over without a gap, and gives back in
the same way.** The music of both is 2.5 ms apart in the simulation; about 14 ms in the first 35 s after the buffer has filled, until its level
is corrected. So much can be heard twice or be missing at such a change.

The format may change within a song, without a gap. **Only the radio is shared:** if a room has to repeat 8 % of its packets for 6 s, or
its way is congested, *all* rooms get AAC at once, Apple's or our own. After 2 minutes without congestion (4, 8 ... up to 32 if it
returns soon), each room switches back with its next song. Without titles it stays with AAC until the next start.
`--status` shows what each room receives and sends, `--log` when that changes.

A frame of ALAC made by the bridge lasts 93 ms and has to be complete before it is sent. This time is taken from the buffer (`hold_ms`).

## Commands

`oldonos --help` lists those for every day; [README](../README.md). They ask the running service through a socket in the data directory,
nothing of it can be reached from the network. Upper and lower case do not matter. Colours are only used in a terminal; `NO_COLOR=1`
switches them off. Three more commands are for the system and for debugging, `--data DIR` names another data directory:

| Command | |
|---|---|
| `oldonos run` | the service itself; refuses to start a second time in the same data directory |
| `oldonos discover` | searches by itself and shows models, IDs, ports, helpers and speakers left out; also without the service |
| `oldonos nowplaying` | `/nowplaying.json`, see below |

`oldonos --network` asks the speakers itself, also without the service, and changes nothing. It shows the first step of each speaker towards
the root of SonosNet's spanning tree (speakers near each other may talk directly), how well the two hear each other (below 15 is weak,
in yellow) and how fast it accepts a connection, 20 times in 4 s. A speaker without these pages is "unknown".

`oldonos --report` asks the speakers itself, too, and always writes the same parts: versions, speakers, settings, the 20 most recent problems of the
short log. `System` is S1 or S2, `Software` the version the Sonos app shows and the longer one behind it, both as the speaker reports them;
"?" is what it does not report. Rooms are numbers, the same in all parts of one report. Addresses, IDs, songs and texts of the user are left out.

The detailed log (`--debug`, `journalctl`) has everything needed for debugging, with milliseconds; lines of the
short one are marked `[user]` there. A `--debug` ends when two newer ones were started. The `sender:` in it is what the device says
about itself: in a group the name may be that of another one. What `--status` and `--log` say:

| | |
|---|---|
| `Stream` | what is sent to the speaker, 0.2 to 0.3 Mbit/s with Apple's AAC passed on, about 1.5 Mbit/s as PCM; a Sub gets the same again |
| `Buffer` | lowest level within the last second, should stay near `hold_ms` |
| `Sent again` | packets the speaker asked for again, of all since the session began |
| `started in 870 ms` | from the request of AirPlay to the start of the stream |
| `stopped after 31 min, 22 of 327,057 packets sent again, at most 8 within 5 s` | all sessions since AirPlay asked for the room; the Sub is not counted |
| `weak connection` | within 5 s a third of the packets sent again, or one lost for good because it was asked for too late; in the log every 10 minutes at most |
| `no sound from the sender` | AirPlay has delivered nothing for 2 s: a pause, or a problem before the bridge; in the log if it was 20 s or more |
| `connection congested` | see *Protecting the network* |
| `native AirPlay` | the speaker says so itself (mDNS), it needs no player; see the setting `native_airplay` |

## Title, cover, progress

| `http://<local_ip>:7099` | content |
|---|---|
| `/nowplaying.json`, `/nowplaying/<room>.json` | `title`, `artist`, `album`, `duration_s`, `position_s`, `state`, `cover_url`, `updated_at`, `sonos_session` |
| `/cover/<room>` | the current cover |

The speakers get title and cover, too; Home Assistant's Sonos integration still shows "Line-in". There, use:

```yaml
rest:
  - resource: http://192.168.1.10:7099/nowplaying/office.json
    scan_interval: 5
    sensor:
      - name: "Office AirPlay"
        value_template: "{{ (value_json.title or value_json.state)[:255] }}"
        json_attributes: [title, artist, album, duration_s, position_s, state, cover_url]
template:
  - image:
      - name: "Office AirPlay cover"
        url: "{{ state_attr('sensor.office_airplay', 'cover_url') }}"
```

## Calibration

Play to a HomePod and the room's player in the same room, then on a machine with a microphone:

```sh
tools/measure_offset.py office --speaker 192.168.1.24 --ssh root@bridge-host --remote-data /srv/oldonos
```

It mutes the Sonos for half of the recording and compares both halves with what the bridge sent. Put the suggested
value into `timing.rooms.<room>.hold_ms`. A remaining offset is audible as a phasing sound.

A HomePod is heard twice, about 15 ms apart and equally loud (6 recordings in one room). The tool may take the second one;
match the Sonos to the **first**. Put the microphone at the same distance from both: 1 m is 3 ms.

## Troubleshooting

| Log or symptom | Cause and remedy |
|---|---|
| player visible, never connects, no `request: start` | firewall: [deploy/firewall.md](../deploy/firewall.md) |
| `nqptp does not run` | UDP 319/320 in use by another PTP daemon |
| `avahi-browse timed out` | avahi drowns in container interfaces: `allow-interfaces=<LAN interface>` in `avahi-daemon.conf` |
| `slow start` | how long the room waited for its own speaker and for a helper, and which speakers could not help |
| `no free helper` | all other speakers are in use or grouped, and no room is playing yet; the start is retried |
| `open ERROR ... timed out` | the speaker does not answer: power, radio |
| `receiver has not polled the clock`, `receiver hangs` | the speaker stopped playing, whatever UPnP says; the session is rebuilt |
| `the way to the speaker is congested` | it asked for 90 % of the packets again within 5 s, twice in a row; new session after 15 s or more. Often: look at which speaker relays for it (`oldonos --network`), see `docs/protocol.md`, "Radio" |
| `emergency brake` | several rooms were lost at once, so it is the network: it gets 30 s of rest, then the rooms come back one by one; a new start waits as well |
| slider does not follow the speaker | the speakers cannot reach `http_port` |
| `the speaker does not report what is done there` | it refused the `SUBSCRIBE` or did not answer; retried after 60 s |
| `at the speaker: ..., but shairport-sync does not listen` | the receiver is older than the bridge or does not run |
| `the speaker takes no audio, paused by its button?` | noticed at a new title; the room gets a new session |
| `restarted its software` | the speaker did that by itself, seen after 3 minutes without audio |
| `slow answer: 192.0.2.11 took 1240 ms` | a speaker took 0.5 s or more for a command, normally a few ms: busy or poorly connected; several at once: congested network |
| `rtx: 58 packets sent again` | packets lost on the radio; silent only if this takes longer than `lead_ms`; `slowed down`: they had to wait, see "Protecting the network" |
| dropouts in several rooms at once, `under=`/`drop=` rise | the source: track change, sending device |
| rooms out of sync with a HomePod or a newer Sonos | the network was slow, often because the bridge is on Wi-Fi: use a wired connection. Pause for more than 8 s, then every room starts with a new clock |
| dropouts in one room | radio, see below; or a speaker on the cable of a Wi-Fi repeater: take the cable out or connect it to the router itself |

The line `pkts=...` appears every minute per playing room: `rtx=` sent again/no longer available, `recov=` skips after a stall, `behind=` worst delay
of the sender (reserve: `lead_ms`), `buffer=` lowest fill level (target: `hold_ms`).

**Radio.** Every room needs about 1.4 Mbit/s. `tools/radio_report.py` shows interference (ANI up to 9, thousands of PHY
errors per second). Usual cause: the Wi-Fi router on an overlapping 2.4 GHz channel; at 40 MHz it takes four channels on
either side. Change the SonosNet channel only while all speakers are online, the others stay behind on the old one.
