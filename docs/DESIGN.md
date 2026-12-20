# btm-lobby design

The decisions are in [#1](https://github.com/ozgb/btm-lobby/issues/1). This file is the contract between the crates, and between the lobby and btm ([ozgb/btm#237](https://github.com/ozgb/btm/issues/237)). Change it in the same commit as the code that changes it.

MVP: internet play, friends, room chat. Not in the MVP: mods, logging in with an existing Nostr account, skill matchmaking, a UDP relay.

## 1. Files

- Config directory: `dirs::config_dir()/btm-lobby` (`~/.config/btm-lobby` on Linux). `BTM_LOBBY_CONFIG_DIR` replaces it, so two lobbies can run on one machine for tests.
- `identity.nsec`: the player's Nostr secret key, bech32 `nsec1…`, one line. Made on first run; mode 0600 on Unix. Never logged.
- `settings.toml`: `name` (shown in btm, at most 12 characters), `game_dir`, `relays` (list of `ws://` or `wss://` URLs), `local_btm` (the local build last used, 6), `release` (the release last hosted with), `show_prereleases`. `BTM_LOBBY_RELAYS` (comma-separated) replaces `relays`. An older file's `btm` (the path of `btm-playtest`) is read as `local_btm`. There is no default build: each room says which build it runs (6).
- `runs/<game id>/`: the `--net-out` directory of each match.
- Data directory: `dirs::data_dir()/btm-lobby` (`~/.local/share/btm-lobby` on Linux, `$XDG_DATA_HOME`). `BTM_LOBBY_DATA_DIR` replaces it. `versions/<release id>/` holds one downloaded release (6): `btm-playtest` (`btm-playtest.exe` on Windows) and the archive's `LICENSE*` files from the archive, and `published`, the release's publish date (RFC 3339), which the lobby writes to sort by.
- btm's own settings, `dirs::config_dir()/btm/btm-config.toml` (planned in btm): the first-run page offers its `name` and `game_dir` as defaults when the file exists. The lobby never writes it.

## 2. Nostr protocol (lobby-core)

Constants live in `lobby_core::protocol`. All JSON has `"v": 1`; an unknown `v` or `type` is ignored.

Text another player wrote (seat and `join` names, titles, maps, chat, profile names) loses its control, format and bidi characters (`lobby_core::text`) and is cut to its limit when it is parsed: names 12 characters, titles and maps 64, chat 500, profile names 32. The host cleans its own title, map and names the same way.

### 2.1 Game listing: kind 30777 (addressable), signed by the host

- Tags: `["d", <game id: 16 random lowercase hex digits>]`, `["t", "btm-lobby"]`, `["expiration", <now + 120 s>]` (NIP-40).
- Content: `{"v":1, "title", "map", "commander_death": 0|1, "ask": 0|1, "btm": <the room's build, below>, "seats": [{"slot", "kind": "open"|"human"|"ai", "name"?, "pubkey"? (hex), "side": "ARM"|"CORE", "color": 0-9, "team": 0-4}], "state": "open"|"started"|"closed"}`.
- `btm`: the build the room runs (6). A release is its release id: the tag (`v0.1.4`), or `<date>-<commit>` for a nightly (`20261219-9efdd87`); 1 to 64 of `A-Z a-z 0-9 . _ -`, starting with a letter or digit. A local build is `local ` and its version label (3.4): `local 0.1.4 (f37c4f5+dirty)`. A lobby that can't read the field shows the game but can't join it.
- `ask`: 1 when some keys must ask the host before they get a seat (2.5), that is when the room's join rule isn't Everyone. A listing without it is read as 0. The games list shows "Ask to join" on its rows.
- The game id names a directory on disk (`runs/<game id>/`), so a listing or message (2.2) whose id is anything else is an error.
- A reader drops a listing that has no `expiration`, one more than 150 s (the 120 s plus 30 s of slack) after its `created_at`, or a `created_at` more than 300 s ahead of the reader's clock; and one whose `title` or `map` is over 64 characters or a seat `name` over 12. The games board keeps at most 3 listings per host and 500 in all, the newest by `created_at`.
- **No IP address or port, ever.**
- Republished every 30 s while open, and once on every change. Closing publishes `"state": "closed"` with a short expiration.

### 2.2 Private messages: NIP-59 gift wrap, rumor kind 7790

Every message between lobbies is a rumor of kind 7790 (not 14, so room traffic stays out of other clients' DM inboxes), sealed (kind 13) and gift-wrapped (kind 1059) to each recipient with NIP-44, with `["expiration", <now + 1 h>]` on the wrap (from the real send time, not the backdated `created_at`). Lobbies answer NIP-42 AUTH, since relays such as strfry serve kind 1059 only to its authenticated recipient. Content is one JSON object with `"v":1`, `"type"` and `"game"` (the game id):

| type | from | fields | meaning |
| --- | --- | --- | --- |
| `join` | guest | `name`, `btm` (the guest's build, as in 2.1) | ask for a seat. No address: an `addr` field from an older lobby is ignored |
| `waiting` | host | | the `join` is on the host's request list (2.5) |
| `accept` | host | `slot`, `invite` (btm invite code) | seat given |
| `refuse` | host | `reason`: `full`, `started`, `build` (reserved; never sent), `kicked`, `declined` (the host turned the request down) or `addr` (reserved; older hosts sent it) | not let in |
| `room` | host | `seats` (as in 2.1), `map`, `commander_death`, `seq`, `invite` | the room changed; sent to every seated guest. `seq` counts up per room; a guest ignores a `room` whose `seq` isn't above the last. `invite` is the btm invite code as it is now, which replaces the one from `accept` |
| `seat` | guest | `side`?, `color`?, `team`? | change my own seat |
| `addr` | guest | `addr` ("ip:port", the guest's outside UDP address) | my outside address: sent right after `accept` and again when it moves, never before `accept`; ignored from a key that isn't seated, and unless it is an IPv4 `ip:port` with a port that isn't 0 |
| `leave` | guest | | I left |
| `kick` | host | | you were removed |
| `chat` | anyone | `text` (at most 500 chars) | room chat; the host relays a guest's chat to the other guests (`from` field: the original pubkey) |
| `launch` | host | | start btm now (2.4) |
| `closed` | host | | the host closed the room |

A message from a pubkey that isn't the host (for guests) or a seated guest (for the host) is dropped, except a `join`, and a `leave` from a requester (2.5). The host takes `join`, `seat`, `addr` and `chat` messages from one key at most 10 at once, then one a second (a token bucket per key), and drops the rest without an answer; `leave` is never dropped. One message in makes at most one `room` per guest.

### 2.3 Profiles and friends

Names and pictures: kind 0. Following: the player's own follow list, kind 3 (NIP-02). A follow or unfollow builds on the newest list the lobby has seen or published and keeps every tag and the content it doesn't manage (other clients' petnames, relay hints); it is refused unless at least one relay answered the query for the list (EOSE, or a list found), since otherwise "no list" can't be told from "couldn't ask" and publishing would wipe the list. Followers: the authors of kind 3 lists that tag the player (a `#p` query, up to 500). Kind 3 is replaceable and a relay can keep a stale copy that still tags the player after an unfollow, so an author counts only while its newest list across all relays still names the player. Friends: keys that are both, followed and following back. The games list shows friends' games first, then those of keys the player follows, then the rest.

### 2.4 Room and launch

The host's room is a pure state machine (`lobby_core::room`): seats, joins, join requests (2.5), seat changes, kicks, start checks (at least two seats taken; not everyone on one team; every seated guest has sent a usable `addr`), and the `LaunchPlan` it produces for lobby-net (map, commander_death, and per btm slot: kind host/guest/ai, name, pubkey, the guest's `addr`, side, color, team). On start the host drops open seats, numbers the rest from 0 and sends a last `room`; a guest's btm `--slot` is its seat's `slot` in that `room`. Start sequence:

1. Host lobby: punches from its port to every guest's `addr` (lobby-net), releases the port, starts btm as host (3), then sends `launch` to every guest. A guest picks its own `addr`, so the host punches only to public unicast addresses: not loopback, private, link-local, shared (100.64/10), documentation, benchmarking, multicast, reserved, broadcast or unspecified ones. In loopback mode (4) every address is punched to. The guest's lobby sends nothing to the host's address; its btm connects to the address in the invite.
2. Guest lobby, on `launch`: decodes the host address from the invite code and refuses to start btm, with a notice and a `leave` to the host, unless it is a public unicast IPv4 address with a port that isn't 0 (the same test as the host's punch filter), or the lobby is in loopback mode. Otherwise it releases its port and starts btm as guest (3).
3. Each lobby waits for btm to exit and shows the outcome (exit code, 3.3). A guest whose btm never played (it didn't start, or exited with 1 or 2) tells the host with `leave`; a guest that played sends nothing.
4. btm has no timeout while waiting for players, so the host lobby stops its btm when a seated guest sends `leave` while that btm runs, and when the host cancels. When the host's btm exits, the host sends `closed` and closes the listing.

A guest sends `join` again every 5 s until the host answers, and gives up after 6 tries. `waiting` is an answer: the guest stops sending `join` and waits up to 10 minutes for `accept` or `refuse`, then gives up and sends `leave`. The host's start button stays off, saying whose address it is waiting for, until every seated guest has sent a usable `addr`.

btm's host seats any peer that presents the session secret, so when the host kicks a guest from an open room it makes a new secret, and the `room` that tells the guests left carries the new invite code; the kicked guest gets only `kick`. When the host's outside address moves, the new code goes out in a `room` too. A guest that leaves on its own was never denied a seat, so the secret stays.

### 2.5 Asking to join

The host picks who joins without asking when it opens a room, and can change it in the room: Friends (2.3, the default), Following (keys the host follows, friends included), Everyone, or Nobody. The rule lives in the host's lobby for the room's life and isn't saved. The room doesn't know about follows: the lobby hands it the keys the rule lets in (`Admit::Keys`, or `Admit::Everyone`), again whenever the follow lists change.

A `join` from a key the rule lets in is answered as before: `accept`, or a `refuse`. A `join` from any other key, when the room is open and has a free seat, goes on the room's request list and is answered with `waiting`; a key asking again keeps one place, with its new name. The list keeps at most 20 requests; past that the oldest is dropped without an answer, and its guest gives up when its wait runs out. The `join` rate limit applies as before. The host's room page shows each request with the key's profile name (cleaned, 2) if known, else its short npub, a "follows you" marker when the key follows the host, and the name from the `join` as secondary text; with Accept and Decline:

- Accept seats the guest exactly as a `join` the rule lets in would (`accept`, then `room` to everyone). With no seat open the request stays and the host is told.
- Decline sends `refuse` with `declined`. The key may ask again, and goes back on the list even if the rule would now let it in; the host's row shows how often it was declined. The third decline adds the key to the room's kicked set, so a later `join` from it gets `declined` straight away.

A `leave` from a requester takes its request off the list. Changing the rule leaves requests already made on the list. When the room closes the requesters get `closed`, and when the match starts they get `refuse` with `started`; the list is emptied either way.

Why three: a host can misclick Decline, and a guest who was declined by mistake shouldn't need a new room; three also caps how often one key can ask the host.

Why: the invite code carries the host's IP address and `addr` the guest's. Neither goes to the other side until the host has accepted (the host's `accept` carries the invite) and the guest has chosen to join (it sends `addr` only after `accept`), so a stranger can't learn a host's address by sending `join`, and a guest's address goes only to a host it is seated with.

## 3. btm launch contract (ozgb/btm#237)

btm only takes input. The lobby has done STUN, port mapping and the punch, and built the invite code; btm returns an exit code.

### 3.1 Host

```
btm-playtest --game DIR --host --port P --advertise IP --no-stun --secret - \
    --map NAME --players N --sides ARM,CORE,... --teams 1,2,... --colors 0,1,... [--ai 2,3] \
    --commander-death 0|1 --auto-start --name NAME --net-out DIR
```

- `--secret -`: the first line of stdin is the session secret, 10 hex digits.
- `--players N`: every seat, people and computers (2 to 10). Slot 0 is the host.
- `--sides`, `--teams` (0 = no team, 1 to 4), `--colors` (0 to 9, all different): one value per slot, in slot order.
- `--ai`: the slots of computer players. `--auto-start` begins the match when every seat that isn't a computer has a person.

### 3.2 Guest

```
btm-playtest --game DIR --join --port Q --no-stun --slot S --name NAME --net-out DIR
```

The invite code is the first line of stdin (`--join` with no value reads it). `--no-stun`: no reply code is made; the lobby has done the punch.

### 3.3 Exit codes

| code | meaning |
| --- | --- |
| 0 | the match ended normally (decided, or a player or the host left) |
| 1 | an error before or outside a match (arguments, game directory, …) |
| 2 | the match never started: the join was refused or got no answer, or the players never all arrived |
| 3 | the connection was lost during the match |
| 4 | desync |

`<net-out>/lockstep.txt` holds a line saying why; the lobby may show it as it is but doesn't parse it.

### 3.4 Version

`btm-playtest --version` prints exactly one line and exits 0:

```
btm-playtest <version> (<commit>[+dirty])
```

For example `btm-playtest 0.1.3 (a7e3c43)`. `<version>` is the release tag without the `v`, or for example `0.1.3-dev` for an untagged build: no spaces or parentheses. `<commit>` is the short commit, 7 lowercase hex digits, with `+dirty` when the tree had changes, or `unknown` (never with `+dirty`). A newline, CR or CRLF may follow; nothing else.

The *version label* is the line without `btm-playtest `: `0.1.3 (a7e3c43)`, at most 64 bytes. The lobby runs `--version` only on local builds (6); a release's version is its tag. The host compares the `join` message's `btm` with its room's and warns on a difference; it never refuses a guest for it. On the wire `btm` (2.1) is a string of at most 70 bytes of printable ASCII (space to `~`); a listing or message with anything else is an error. btm's own join handshake still compares the full build digests, so a mismatch (including two builds under one label, such as two dirty trees on one commit) is also warned about inside btm.

### 3.5 Development knob

Not part of the contract. `BTM_LOBBY_EXTRA_ARGS` (whitespace-separated) is appended to btm's command line by both launch builders, so automated runs can play a match that ends by itself, for example `--headless --realtime --frames 900`.

## 4. Network setup (lobby-net)

- Built on `btm-net` (git dependency on ozgb/btm, `net/`) for the STUN, NAT-PMP/UPnP and invite code formats. Socket code may be ported from btm's `netplay/src` (MIT, same project).
- `Endpoint`: binds a UDP port and keeps it while the player is in a room. `discover()` asks STUN servers (default `stun.l.google.com:19302`, `stun.cloudflare.com:3478`) and, on the host, the router (NAT-PMP, then UPnP) → `Outside { addr, symmetric, forwarded }`. Re-asks STUN every 5 s to keep the router's mapping alive. `punch(targets, duration)` sends small datagrams from the port. `release()` closes the socket and returns the port and any `PortMapping` handle, which keeps renewing the router's lease until dropped (the lobby keeps it until btm exits).
- Loopback mode (`BTM_LOBBY_NET=loopback`): no STUN, no router; the outside address is `127.0.0.1:<port>`, so two lobbies and two btms can play on one machine.
- Invite: `btm_net::invite::Invite` with the host's outside address, a random 5-byte secret (made anew when the host kicks a guest, 2.4), and the `symmetric` and `forwarded` bits.
- Launch: builders for 3.1 and 3.2 that write the secret or the code to stdin, a `wait` that maps the exit code to an `Outcome` (3.3), and `btm_version(path)` (3.4).

## 5. The app (btm-lobby)

iced (0.14). Background work maps onto iced: Nostr streams become `Subscription`s, lobby-net calls and launching btm become `Task`s. Screens: first run (name, game directory), games (friends' first, then others; host a game), room (seats, map, options, join rule and requests, chat, start), map picker (over the host form and the hosted room), join prompt (a local build for a host on one, 6), match running, outcome, friends, settings (relays, the releases kept). Friends: three lists, each key in exactly one: Friends (followed both ways; Unfollow), Following (followed, not following back; Unfollow) and Followers (following the player, not followed; Follow back). Follow by npub; names from profiles, else a short npub. Followers are fetched on connecting and each time the Friends tab opens, not subscribed to: an unfollow publishes a list without the player's `p` tag, which a `#p` subscription never sees. Maps come from the player's own game directory, as btm's skirmish screen reads them (`btm_lobby::maps`): every `maps\*.ota` with a network schema, its `GlobalHeader` for the details, and the minimap of its `.tnt` in the colours of `palettes\palette.pal`, cut to the part the map fills. They are read once on a blocking thread when the game directory is set or changes, or on "Reload maps". Picking shows only these maps; one whose name the room would clean or cut (2.1) is shown greyed out and can't be picked. With none, the host types a name. A guest sees the room's map from its own data, or a warning when it doesn't have it. Pictures are not shown: fetching the URL a profile names would tell any server a stranger picks the player's IP address. A game in the list shows its host as the host key's profile name, else its short npub, never a name the listing carries: the seat-0 name is the host's to choose, so it is shown only as secondary text. The friend or following marker is a widget of its own, never part of a string from the listing.

- `btm_lobby::lobby`: the state machine. `Lobby::update(Msg) -> Vec<Effect>`, `Lobby::subscriptions() -> Vec<Sub>`; no I/O, no clock (time comes in `Msg::Tick`).
- `btm_lobby::services`: runs each `Effect` as a future whose result is a `Msg`, and builds each `Sub`'s stream. Blocking lobby-net calls run on blocking threads. Relay writes (messages and the listing) go out in the order the state machine made them.
- `btm_lobby::driver`: the same loop without a window, for tests. The iced binary maps effects to `Task`s and subs to `Subscription`s.
- The host holds an `Endpoint` (`Role::Host`) while its room is open; a guest holds one (`Role::Guest`) from joining until `launch`, waiting included, sends `addr` once accepted, and again when the keepalive sees its outside address move. A guest whose own outside address has port 0 doesn't send `join`. The `PortMapping` from `release` is kept until btm exits.

## 6. btm builds

The host chooses btm when it opens a room: a release from [btm's releases page](https://github.com/ozgb/btm/releases), which the lobby downloads and keeps, or a local build (a path to a `btm-playtest` the player built). btm doesn't install itself. Code: `btm_lobby::builds`.

- **Releases:** `GET https://api.github.com/repos/ozgb/btm/releases?per_page=100`, unauthenticated. Offered: tagged releases (`v<major>.<minor>.<patch>`) from `v0.1.4`, the first with the launch contract (3), onwards (`builds::OLDEST_RELEASE`); and prereleases published since v0.1.4 was (`builds::CONTRACT_SINCE`), since a prerelease's tag doesn't say whether it has the contract. Prereleases are the `nightly` (its tag moves every night, so its id is the last word of its release name: `Nightly 20261219-9efdd87` → `20261219-9efdd87`), release candidates (`v0.2.0-rc.1`) and manual runs (`btm-playtest-<7 hex digits>`). Drafts, and releases without a publish date, are hidden. Releases are sorted by publish date, newest first. The asset for this platform ends in `-linux-x86_64.tar.gz`, `-macos-universal.tar.gz` or `-windows-x86_64.zip`; one without a `sha256:` `digest` isn't offered.
- **When GitHub is asked:** only when the player opens the host form or presses Refresh next to its list, or joins a game on a release it lacks; never on a timer. Talking to GitHub tells GitHub the player's IP address.
- **Downloading:** at most 256 MiB, checked against the asset's digest, unpacked (`.tar.gz` or `.zip`) keeping only `btm-playtest` and `LICENSE*` from the archive's top folder, made executable, `com.apple.quarantine` cleared on macOS, then renamed into `versions/<id>/`. Unfinished work lives in `versions/.<id>.<pid>-<n>.download` and `.unpack`, its own for each attempt (a cancelled one runs on until its next progress report), and is removed when the attempt ends. A body that takes over 30 minutes fails. Progress comes back on `Sub::Download`; dropping the subscription cancels the download.
- **The host form** offers the releases kept and those GitHub lists, in one list by publish date, newest first (prereleases only with "Show prereleases", a checkbox next to the list; one kept stays offered), and "Local build…" with a path field and Check (`--version`). It starts on the release last hosted with. Opening the room with a release not yet kept downloads it first, with progress; the build can't be changed meanwhile, and the room opens on that release when it is kept. A local build's `--version` runs again each time the host form or join prompt opens, since the build at a path may have been rebuilt.
- **Joining:** the game's row shows its build. A release the guest has: Join. A release it lacks: "Download and join"; when GitHub's list from earlier this session lacks it, GitHub is asked again once before the lobby says it is gone. A host on a local build: Join opens the join prompt, which asks for the path of a local build, runs its `--version` and joins only if the label is the host's; the path is remembered.
- **Settings** lists the releases kept, with Remove (refused for the release of the current room).
- **After the MVP:** release signatures beyond GitHub's digest (for example the digests signed by the maintainer's npub); removing old releases automatically.
