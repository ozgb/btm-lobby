# btm-lobby

The lobby program for [btm](https://github.com/ozgb/btm): internet play, friends and lobby chat over Nostr. It sets up a match and then starts `btm-playtest` with it. LAN play doesn't need the lobby.

Design: [#1](https://github.com/ozgb/btm-lobby/issues/1) and [docs/DESIGN.md](docs/DESIGN.md).

## Layout

| Crate | What |
| --- | --- |
| `crates/lobby-core` | identity and settings, the Nostr protocol, the room |
| `crates/lobby-net` | STUN, port mapping, the hole punch, the invite code, launching btm |
| `crates/btm-lobby` | the desktop app (iced) |

## Development

A local relay: `dev/relay.sh start` runs strfry in Docker on `ws://127.0.0.1:7777`; `dev/relay.sh stop` stops it.
