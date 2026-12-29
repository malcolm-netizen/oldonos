# For any AI (or person) working here

One small program gives every Sonos speaker without AirPlay its own AirPlay 2 player. What it does and how it is configured:
`docs/details.md`; the README is for installing and stays short. What is known about the speakers: `docs/protocol.md`,
results of tests: `docs/measured.md`.

## What do you want to do?

| Task | Do exactly this |
| --- | --- |
| Test | `cargo test` on Linux, then the seven runs with `tests/isolated/run.py` (`docs/development.md`) |
| See what the rooms do, or what happened | `oldonos --status`, `oldonos --log` |
| See which speaker is connected through which | `oldonos --network` (asks the speakers, changes nothing) |
| Help somebody with a problem | ask for `oldonos --report` (asks the speakers, changes nothing, no private data) |
| See what the bridge would set up | `oldonos discover` (asks the speakers, changes nothing) |
| Read the live log | on the host, as root: `journalctl -u oldonos`, or `oldonos --debug` |
| Change a setting | edit `config.json` in the data directory; `docs/details.md` says which keys need a restart |
| Measure against a HomePod | `docs/details.md`, "Calibration" |
| Release a version | see below |

**Ask the user before publishing packages, restarting the service or trying anything on a speaker.** A restart stops the music in all
rooms.

**Never two bridges at the same time** in one network, neither two of these nor this one and another program of this kind.

## Release

No series of small versions: collect the changes, check them completely, then publish one.

Before a version is published: `X.Y.Z-alpha.N` for tests in our own network, `X.Y.Z-beta.N`, from 1 on, for a public test after the user's OK. Never go from beta back to
alpha of the same version, package managers take that for a downgrade.

Texts for users (installer, web interface, commands, README) use the usual terms of software: "enable", "manually", "maximum volume", "tested",
not "switch on", "by hand", "loudest volume", "tried".

The main system is Debian 13 (and Raspberry Pi OS 13): install, update and uninstall are tried there before every version. The
container (`install.sh` on every other Linux) is supported without that promise.

1. Raise the version in `Cargo.toml` and `Cargo.lock`; for a change of the receiver or its patches only `REV` in the
   `Dockerfile`. Never publish something else under a number that was used. Write the `CHANGELOG.md` entry, test.
2. Commit with the docs and push.
3. After the user's OK: install it.
4. Restart the service while nothing is playing, then read the log.
5. Create the release `vX.Y.Z` with the changelog entry and no files: only the source, nothing built, see `NOTICE.md`.

About once a month build the image again, for newer Alpine packages and Rust libraries.

## Rules

- One task per file, its first lines say which; the groups in `src/` are in `docs/development.md`. Unit tests are in the file they test.
- No speaker, room or address in the code. Speakers are found, and what was found is stored in the data directory.
- As little code as the task needs, without giving up safety. Ask before removing a function.
- The threads that send audio never wait for a disk or another room.
- New findings about the speakers go into `docs/protocol.md` in the same commit, with how sure they are.
- `packaging/patches/` holds our patches for nqptp and shairport-sync. The build stops if they no longer fit.
- No secrets, addresses, paths, room names or listening times of a real household in this repository, everything in English, docs short.
- Nothing taken from Sonos' firmware: no code, no findings about its inside, no keys, certificates or identities of a device.
- Code taken from other projects: only with a compatible license, and named in `NOTICE.md`.
