# btm-lobby

The lobby program for [btm](https://github.com/ozgb/btm): internet play, friends, lobby chat and direct messages over Nostr. It sets up a match and then starts `btm-playtest` with it. A player who drops out of a match can come back into it for as long as the host's room allows (a room rule, 5 minutes by default). A host can also let people watch a running match, behind by a delay (off by default). LAN play doesn't need the lobby. It also starts btm for single player, with the build, mods and mod settings you pick.

Design: [#1](https://github.com/ozgb/btm-lobby/issues/1) and [docs/DESIGN.md](docs/DESIGN.md).

Making a mod? [docs/MOD_AUTHORS.md](docs/MOD_AUTHORS.md) says how to get it ready and publish it.

## Layout

| Crate | What |
| --- | --- |
| `crates/lobby-core` | identity and settings, the Nostr protocol, the room |
| `crates/lobby-net` | STUN, port mapping, the hole punch, the invite code, launching btm |
| `crates/btm-lobby` | the desktop app (iced) |

## Development

A local relay: `dev/relay.sh start` runs strfry in Docker on `ws://127.0.0.1:7777`; `dev/relay.sh stop` stops it.

Fill it with made-up data, to have something on every page:

```
cargo run -p btm-lobby --example seed -- --me <your npub>
```

It publishes players, mods, mod packs, votes and comments, and stays to host rooms and to serve the mods' files until Ctrl+C. Run the app with `BTM_LOBBY_RELAYS=ws://127.0.0.1:7777` and `BTM_LOBBY_NET=loopback` beside it: you can join the rooms, whose hosts answer but never start a match, and install the mods. The rooms use a real btm release, which the lobby downloads when you join. With `--me` some of the players follow you and write to you; their messages are under Requests until you follow them. The mods are by people you don't follow either, so tick "Show mods from authors you don't follow". With `--once` it only publishes. Running it again adds nothing twice, it refuses relays that aren't on this machine, and `dev/relay.sh stop` forgets everything.

Run the app: `cargo run -p btm-lobby`. Two lobbies on one machine: give each its own `BTM_LOBBY_CONFIG_DIR` (and `BTM_LOBBY_DATA_DIR`, where downloaded btm releases and the logs of btm are kept, and `BTM_MOD_STORE`, btm's mod store, if they shouldn't share them), and set `BTM_LOBBY_RELAYS=ws://127.0.0.1:7777` and `BTM_LOBBY_NET=loopback`.

The end-to-end test plays a real match between two lobbies (skipped unless `BTM_LOBBY_E2E_BTM` is set):

```
BTM_LOBBY_E2E_BTM=/path/to/btm-playtest BTM_LOBBY_E2E_GAME=~/.ta \
BTM_LOBBY_RELAYS=ws://127.0.0.1:7777 BTM_LOBBY_NET=loopback \
BTM_LOBBY_EXTRA_ARGS="--headless --realtime --frames 900" \
cargo test -p btm-lobby --test e2e -- --nocapture
```

Both lobbies in it host and join with that `btm-playtest` as a local build. To play the match with a mod, set `BTM_LOBBY_E2E_MOD` to the path of its manifest, with its Lua files beside it (for example btm's `mods/examples/cob-values/manifest.json`); a btm you build yourself needs `--features mods`. Several manifests are separated by commas. To play it with computer players, set `BTM_LOBBY_E2E_COMPUTERS` to the AIs' names as the host's list shows them, such as `Raider,Settler,Computer` with btm's `mods/examples/rivals/mod.json`, and `BTM_LOBBY_E2E_MAP` to a map with room for all, such as `Painted Desert`. To play it with a banned unit, set `BTM_LOBBY_E2E_BAN` to the unit's id, such as `ARMSOLAR`. Downloading a real release from GitHub is an ignored test: `cargo test -p btm-lobby --lib -- --ignored`.

On Linux and Windows the lobby can install itself for the player and update itself ([docs/DESIGN.md](docs/DESIGN.md) 8). To try that without touching your own home, set `HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME` and `XDG_BIN_HOME` to scratch directories, or on Windows `BTM_LOBBY_INSTALL_DIR`; build with `BTM_LOBBY_VERSION=0.0.1` to be offered the newest release.

CI (`.github/workflows/ci.yml`) runs rustfmt, clippy and the tests on Linux, macOS and Windows; the relay tests run on Linux only, against `dev/relay.sh`.

Releases (`.github/workflows/release.yml`) build Linux, Windows and macOS (universal) archives. Pushing a `v*` tag publishes that release; each commit on `main` is built, and its archives kept as the run's artifacts; running the workflow by hand builds the branch and, with "publish", makes a prerelease named after the commit. `btm-lobby --version` shows the tag, or the latest tag before the build with `-dev`. Windows-only code (`cfg(windows)`) doesn't build on Linux by default; to check it locally:

```
rustup target add x86_64-pc-windows-gnu
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
```
