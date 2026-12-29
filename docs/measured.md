# Tests and measurements

All in one household, December 2026: Play:1, Play:3 (one with a Sub), Playbar and Play:5, an iPhone with Apple Music as the sender, the bridge
on a small computer with a wired connection unless noted. No guarantee for other homes.

| Test | Result |
|---|---|
| Six rooms for almost six hours | no late packet, no ended session, buffer 417 to 440 ms without drift; 0.9 s of audio dropped per room, at two track changes |
| A single room | connected after 0.9 s |
| Six rooms started together | connected after 9 to 11 s |
| Apple's AAC passed on, six rooms | 0.2 to 0.3 Mbit/s per room instead of 1.4 as PCM |
| Computing time, six rooms | about 8 % of a core of a small server |
| Memory, six rooms with all receivers | 111 to 117 MB, not growing |
| Raspberry Pi Zero 2 W over Wi-Fi, six rooms | plays, but with dropouts; use a wired connection |

**Not tested:** sessions longer than 6 h 46 min, stereo pairs, surround sets, the S1 system.

## Radio

| Wired | Rooms | Result |
|---|---|---|
| two speakers | six and a Sub, 90 min | five rooms at most 0.03 % sent again, one 1.4 % |
| one speaker | five and a Sub | breaks down within 5 s, the bridge stops three rooms |

A speaker on the cable of a Wi-Fi repeater lost 1 to 2 % of its packets, in holes of up to 0.8 s that were heard; without that cable 0.02 % and
no holes.

**How many packets sent again can be heard:** up to 231 of 880 within 5 s went with a full buffer and no complaint, 500 to 700 belonged to rooms
that fell silent. Hence the limit for "weak connection", a third.

## Volume back to the sender

| Sender | Result |
|---|---|
| iPhone | takes every step and its slider moves |
| iPhone, a HomePod in the same group | takes every step; the slider of the HomePod stays where it was |
| HomePod | takes every step, its slider moves |

## Cover pictures in shairport-sync 5.9

1000 songs with a cover of 60 kB through the function in question: 64 kB more memory per song without `shairport-sync-cover-leak.patch`, 0 with it.
