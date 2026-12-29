# btm-lobby design

The decisions are in [#1](https://github.com/ozgb/btm-lobby/issues/1). This file is the contract between the crates, and between the lobby and btm ([ozgb/btm#237](https://github.com/ozgb/btm/issues/237)). Change it in the same commit as the code that changes it.

MVP: internet play, friends, room chat, direct messages (2.6), mods (7). Not in the MVP: logging in with an existing Nostr account, skill matchmaking, a UDP relay.

## 1. Files

- Config directory: `dirs::config_dir()/btm-lobby` (`~/.config/btm-lobby` on Linux). `BTM_LOBBY_CONFIG_DIR` replaces it, so two lobbies can run on one machine for tests.
- `identity.nsec`: the player's Nostr secret key, bech32 `nsec1…`, one line. Made on first run; mode 0600 on Unix. Never logged. The settings page shows it when the player asks (5). An import keeps the key it replaces beside it, in `identity-<npub>.nsec`, with the same mode.
- `settings.toml`: `name` (shown in btm, at most 12 characters), `game_dir`, `relays` (list of `ws://` or `wss://` URLs), `local_btm` (the local build last used, 6), `show_prereleases`, `blossom_servers` (list of URLs where mods are looked for too, 7.4; empty by default and only set in the file), `check_updates` (an installed lobby asks for a newer one at its start, 8; on by default), `check_btm` (the lobby looks for newer releases of btm while it runs, 6; on by default), `world` (the landscape and colours of the window, by name; empty, the default, for one at random at each start), `count_downloads` (says in public which mods the player downloads, 7.10; on by default), `notifications` (desktop notifications, 5; on by default), `muted_notifications` (what not to notify of, 5: any of `message`, `hosting`, `request`, `joined`, `suggested`, `accepted`, `mod-update` and `new-btm`; empty by default, and what isn't one is left out), `recent_colors` (the last 12 colours of the player's own, six hex digits each, the newest first; what isn't a colour is left out), `blocked` (the keys of the players this one blocked, 2.7), `nsec_viewed` (the key of the account whose nsec the player has seen, 5; a new account is warned about again), `blocked_before_import` (keys of `blocked` until the follows of an imported account are known, 5), `mod_settings` (the player's own values of mods' client settings, one table per mod by its name, 7.8). `BTM_LOBBY_RELAYS` (comma-separated) replaces `relays`. An older file's `btm` (the path of `btm-playtest`) is read as `local_btm`. There is no default build: each room says which build it runs (6).
- `runs/<game id>/`: the `--net-out` directory of each match. A guest's also has `rejoin.json` while it may come back into the match (3.10).
- `packs/<pubkey, hex>/`: mod packs (7.11). `recent_mods.json`: the mods of the last matches (7.11).
- `opened.json`: the signed note that the player has opened the lobby (2.8).
- `dm-read.json`: the ids of the direct messages the player has read (2.6), at most the last 400 from each key. Never the messages.
- Data directory: `dirs::data_dir()/btm-lobby` (`~/.local/share/btm-lobby` on Linux, `$XDG_DATA_HOME`). `BTM_LOBBY_DATA_DIR` replaces it. `versions/<release id>/` holds one downloaded release (6): `btm-playtest` (`btm-playtest.exe` on Windows) and the archive's `LICENSE*` files from the archive, and `published`, the release's publish date (RFC 3339), which the lobby writes to sort by. `logs/` holds what btm printed in the last matches (3.8).
- An installed lobby (8): its program, menu entry, icon and command, in the player's own XDG folders. `BTM_LOBBY_DATA_DIR` doesn't move them.
- btm's own settings, `dirs::config_dir()/btm/btm-config.toml` (3.5). The settings page shows and writes them. The first-run page offers the file's `game_dir` as the default when it has one, else it looks for the game (5). `BTM_LOBBY_CONFIG_DIR` doesn't move this file: btm reads it where it is (3.5), so two lobbies on one machine share it.
- btm's mod store (7.1).

## 2. Nostr protocol (lobby-core)

**Connecting** waits for every relay, up to 5 s, but once one has connected only 1 s more, so that a relay that is down doesn't keep the list of games back. Subscriptions start then and reach the others as they connect. Whatever is asked or published once still waits for every relay until the 5 s are over, so that it goes to the same relays, and a list that replaces another isn't made without the one of a slower relay that connects within them.

Constants live in `lobby_core::protocol`. All JSON has `"v": 1`; an unknown `v` or `type` is ignored.

Text another player wrote (seat and `join` names, titles, maps, chat, profile names) loses its control, format and bidi characters (`lobby_core::text`) and is cut to its limit when it is parsed: names 12 characters, titles and maps 64, chat 500, direct messages 1000, profile names 32. A direct message keeps its line ends and tabs, but no empty lines. The host cleans its own title, map and names the same way.

A relay can send any signed event to any question. Where one that doesn't match it (by kind, author or tags) would do harm, it is not used: the date of a mod listing, profiles, Blossom server lists, who a player follows and another player's followers.

### 2.1 Game listing: kind 30777 (addressable), signed by the host

- Tags: `["d", <game id: 16 random lowercase hex digits>]`, `["t", "btm-lobby"]`, `["expiration", <now + 120 s>]` (NIP-40).
- Content: `{"v":1, "title", "map", "commander_death": 0|1, "options"?, "ask": 0|1, "btm": <the room's build, below>, "seats": [{"slot", "kind": "open"|"human"|"ai", "name"?, "pubkey"? (hex), "side": "ARM"|"CORE", "color": 0-9, "rgb"?, "team": 0-4, "computer"?}], "state": "open"|"started"|"closed", "mods"?, "mods_rev"?, "watch"?}`.
- `btm`: the build the room runs (6). A release is its release id: the tag (`v0.2.0`); 1 to 64 of `A-Z a-z 0-9 . _ -`, starting with a letter or digit. A local build is `local ` and its version label (3.4): `local 0.2.0 (5da2922+dirty)`. A lobby that can't read the field shows the game but can't join it.
- `rgb`: six hex digits of red, green and blue, the colour every player sees that seat in. The seat keeps its `color`, which btm still needs, and a lobby from before `rgb` shows that one.
- `computer`: `{"mod": <mod digest>, "name": <name>}`, only on a seat of kind `ai`: the AI that plays it, one that a mod of the room offers (7.15). `name` is 1 to 32 of `a-z 0-9 _ -`. Without it btm's own AI plays. Anything else there makes the listing or `room` an error, as a bad colour does. A lobby from before it ignores the field and shows "Computer".
- `options`: the game's other match options, `{"random_starts": 0|1, "mapped": 0|1, "sight": "true"|"circular"|"permanent", "difficulty": "easy"|"medium"|"hard", "metal", "energy"}`. A missing field has the value btm uses when it isn't told: 0, 0, `true`, `medium`, 1000 and 1000, and `options` is left out when all of them do. `metal` and `energy` are what every player starts with, and a reader brings them within 200 to 10000. Any other word there makes the listing or `room` an error. `difficulty` is of btm's own computer players. A lobby from before it ignores the field and plays the same match, since only the host's btm is given the options (3.1), but doesn't show them. The games list shows the ones that differ, except `difficulty`.
- `ask`: 1 when some keys must ask the host before they get a seat (2.5), that is when the room's join rule isn't Everyone. A listing without it is read as 0. The games list shows "Ask to join" on its rows.
- `mods`: the room's mods in load order, `[{"digest": <mod digest, 7>, "settings"?: {<name>: <value as text>}, "bans"?: [<unit>]}]` (`bans`: 7.9). At most 64, no digest twice, setting names and values at most 64 characters, 16 KiB of JSON in all. Without it the room plays the base game. `mods_rev` (0 without it) counts the changes of `mods`. A lobby that can't read `mods` shows the game but can't join it. The games list shows how many mods and banned units a room has.
- The game id names a directory on disk (`runs/<game id>/`), so a listing or message (2.2) whose id is anything else is an error.
- A reader drops a listing that has no `expiration`, one more than 150 s (the 120 s plus 30 s of slack) after its `created_at`, or a `created_at` more than 300 s ahead of the reader's clock; and one whose `title` or `map` is over 64 characters or a seat `name` over 12. The games board keeps at most 3 listings per host and 500 in all, the newest by `created_at`.
- `watch`: 1 on a `started` listing whose match may be watched (3.11), left out otherwise. It says nothing of who may: the host answers that. A lobby from before it ignores the field and shows the game as one it can't join.
- **No IP address or port, ever.**
- Republished every 30 s while open or with `watch`, and once on every change. Closing publishes `"state": "closed"` with a short expiration.

### 2.2 Private messages: NIP-59 gift wrap, rumor kind 7790

Every message between lobbies is a rumor of kind 7790 (not 14, which is for direct messages (2.6), so room traffic stays out of other clients' DM inboxes), sealed (kind 13) and gift-wrapped (kind 1059) to each recipient with NIP-44, with `["expiration", <now + 1 h>]` on the wrap (from the real send time, not the backdated `created_at`). Lobbies answer NIP-42 AUTH, since relays such as strfry serve kind 1059 only to its authenticated recipient. Content is one JSON object with `"v":1`, `"type"` and `"game"` (the game id):

| type | from | fields | meaning |
| --- | --- | --- | --- |
| `join` | guest | `name`, `btm` (the guest's build, as in 2.1), `can_ready` (0 or 1; missing means 0) | ask for a seat. `can_ready`: my lobby can send `ready` (2.4). No address: an `addr` field from an older lobby is ignored |
| `waiting` | host | | the `join` is on the host's request list (2.5) |
| `accept` | host | `slot`, `invite` (btm invite code) | seat given |
| `refuse` | host | `reason`: `full`, `started`, `build` (reserved; never sent), `kicked`, `declined` (the host turned the request down) or `addr` (reserved; older hosts sent it) | not let in |
| `room` | host | `seats`, `mods`, `mods_rev` (as in 2.1), `map`, `commander_death`, `options`? (as in 2.1), `seq`, `invite`, `started` (0 or 1), `own_colors` (0 or 1; missing means 0), `suggest` (0 or 1; missing means 0), `rejoin`? (seconds, 0 to 3600), `watch`? (seconds, 0 to 600) | the room changed; sent to every seated guest. `seq` counts up per room; a guest ignores a `room` whose `seq` isn't above the last. `invite` is the btm invite code as it is now, which replaces the one from `accept`. `own_colors`: the room's btm knows `--player-colors` (3.1), so the host takes an `rgb` in `seat`; a guest offers one only then. `suggest`: the host's lobby takes `suggest`; a guest offers to send one only then. `rejoin`: how long a player who drops out of the match can come back for, 0 for not at all; missing when the host's lobby or btm can't keep a seat (3.10). `watch`: people may watch the match, that far behind the players; missing when nobody may (3.11) |
| `seat` | guest | `side`?, `color`?, `rgb`?, `team`? | change my own seat. A `color` without `rgb` takes the seat's `rgb` away. An `rgb` another taken seat has is refused, as is a `color` that another taken seat without `rgb` has. One with `rgb` gives its `color` up for another, as nobody sees it |
| `addr` | guest | `addr` ("ip:port", the guest's outside UDP address), `lan`? ("ip:port") | my outside address, and my address on my own network when the invite has my outside IP: sent right after `accept` and again when it moves, never before `accept`; once the match runs, also from a guest on its way back (3.10); ignored from a key that isn't seated, and unless it is an IPv4 `ip:port` with a port that isn't 0 |
| `mods_ready` | guest | `rev` | I have every file of the room's mods at that `mods_rev`, and my btm can play them (7.8). Sent for each `mods_rev`, and again every 20 s while seated, since a relay can lose it; not sent when the room has no mods; ignored from a key that isn't seated, and when `rev` isn't the room's current one |
| `ready` | guest | `rev`, `on` (0 or 1), `seq` | I am ready to play, or no longer am, as asked with that `rev` in my seat (2.4). `seq` counts up with each change of mind. When `rev` isn't my seat's current one, `seq` isn't above the last that counted, or nothing changes, only the sender gets a `room` back |
| `suggest` | guest | `map` (its name) or `mod` (its digest) | please play this (2.4). The host relays one it takes to the other guests (`from` field: the original pubkey) |
| `answer` | host | `map` or `mod` as in `suggest`, `by` (the pubkeys of the guests who made it), `accepted` (0 or 1) | what became of a suggestion, sent to every seated guest (2.4) |
| `leave` | guest | `why`? (at most 200 chars) | I left; `why` says why my btm never played, for the host to show |
| `kick` | host | | you were removed |
| `chat` | anyone | `text` (at most 500 chars) | room chat; the host relays a guest's chat to the other guests (`from` field: the original pubkey) |
| `launch` | host | `lan`? ("ip:port") | start btm now (2.4); `lan` is the host's address on its own network, sent only to a guest whose `addr` has the host's outside IP |
| `closed` | host | | the host closed the room |
| `watch` | watcher | `name`, `btm` (as in `join`) | let me watch your running match (3.11) |
| `watching` | host | `invite`, `map`, `commander_death`, `mods`, `mods_rev` (as in `room`), `delay` (seconds) | you may watch; sent only to a key the host's rule lets in |

A message from a pubkey that isn't the host (for guests) or a seated guest (for the host) is dropped, except a `join`, a `leave` from a requester (2.5), and a `watch`, `addr` or `leave` of a watcher (3.11). A lobby from before `watch` and `watching` ignores them, so asking an older host gets no answer. The host takes `join`, `seat`, `addr`, `ready`, `suggest` and `chat` messages from one key at most 10 at once, then one a second (a token bucket per key), and drops the rest without an answer; `leave` is never dropped, nor is `mods_ready`, which is answered with nothing. One message in makes at most one `room` per guest.

### 2.3 Profiles and friends

Names and pictures: kind 0. The lobby publishes the player's name each time it connects, on top of the newest kind 0 it finds: every other field and the tags stay, as other Nostr apps set them. When none is found, one is published only if every relay is connected and answered, since a new one would replace a profile that a missing relay has. The lobby shows `name` before `display_name`, which it leaves alone. Following: the player's own follow list, kind 3 (NIP-02). A follow or unfollow builds on the newest list the lobby has seen or published and keeps every tag and the content it doesn't manage (other clients' petnames, relay hints), and they are made one at a time, so that two at once don't start from the same list; it is refused unless at least one relay answered the query for the list (EOSE, or a list found), since otherwise "no list" can't be told from "couldn't ask" and publishing would wipe the list. Followers: the authors of kind 3 lists that tag the player (a `#p` query, up to 500). Kind 3 is replaceable and a relay can keep a stale copy that still tags the player after an unfollow, so an author counts only while its newest list across all relays still names the player. Friends: keys that are both, followed and following back.

Another key's profile page (5) reads that key's newest kind 3, and its followers in the same way as the player's own, but only the first 100 keys of each: the lists come from relays and can be any length. When a list is cut, or may be, the page says so. A list no relay answered for is an error, not an empty list. The page can only say what the relays asked know.

The games list shows friends' games first, then those of keys the player follows, then the rest.

### 2.4 Room and launch

The host's room is a pure state machine (`lobby_core::room`): seats, joins, join requests (2.5), seat changes, kicks, start checks (at least two seats taken; not everyone on one team; every seated guest has sent a usable `addr`, and, in a room with mods, `mods_ready` for the current `mods_rev`; every guest that is asked is ready), and the `LaunchPlan` it produces for lobby-net (map, commander_death, options, and per btm slot: kind host/guest/ai, name, pubkey, the guest's `addr`, side, color, rgb, team, a computer's AI (7.15); and the mods). On start the host drops open seats, numbers the rest from 0 and sends a last `room`; a guest's btm `--slot` is its seat's `slot` in that `room`. Start sequence:

1. Host lobby: punches from its port to every guest's `addr` (lobby-net), releases the port, starts btm as host (3), then sends `launch` to every guest. A guest picks its own `addr`, so the host punches only to public unicast addresses: not loopback, private, link-local, shared (100.64/10), documentation, benchmarking, multicast, reserved, broadcast or unspecified ones. In loopback mode (4) every address is punched to. It also punches to a guest's `lan` that passes the test in step 2, which opens the host's own firewall to it. The guest's lobby sends nothing to the host's address; its btm connects to the address in the invite.
2. Guest lobby, on `launch`: decodes the host address from the invite code and refuses to start btm, with a notice and a `leave` to the host, unless it is a public unicast IPv4 address with a port that isn't 0 (the same test as the host's punch filter), or the lobby is in loopback mode. It refuses the same way when it hasn't sent `mods_ready` for the room's mods. Otherwise it releases its port and starts btm as guest (3).

   Many routers don't send a packet for their own outside address back inside, so a guest behind the host's router can't use the invite as it is. When `launch` has a `lan`, the guest puts that address in the invite code in place of the outside one, but only if it is a private address with a port of 1024 or above, in the guest's own /24 and not the guest's own address, and the invite's outside IP is the guest's own too. Otherwise it is ignored and the invite used unchanged. When btm exits with 2 there, the guest starts it once more with the invite unchanged, since two homes behind a carrier's NAT can share an outside IP and a /24. Both lobbies read their LAN address again with the outside one, so a change of network is noticed.

   A shared outside IP proves nothing, as each side can read the other's and claim it. So a dishonest peer can learn the other's LAN address, and can aim join or punch packets at an unprivileged port of another machine in the other's /24. It can't choose what they hold.
3. Each lobby waits for btm to exit and shows the outcome (exit code, 3.3). A guest whose btm never played (it didn't start, or exited with 1 or 2) tells the host with `leave` and a `why`: btm's `lockstep.txt` after exit code 2, else a fixed sentence, since other errors can name paths on the guest's machine. The host shows it when its own btm was stopped for that `leave`. A guest that played sends nothing.
4. btm has no timeout while waiting for players, so the host lobby stops its btm when a seated guest sends `leave` while that btm runs, and when the host cancels. When the host's btm exits, the host sends `closed` and closes the listing.

A guest sends `join` again every 5 s until the host answers, and gives up after 6 tries. `waiting` is an answer: the guest stops sending `join` and waits up to 10 minutes for `accept` or `refuse`, then gives up and sends `leave`. The host's start button stays off, saying whose address it is waiting for, until every seated guest has sent a usable `addr`, and then whose mods, until each has sent `mods_ready`, and last who isn't ready.

**Ready.** Each guest says when it is ready to play, and the match can't start before all have. The host says it with the start button, so its seat has no `ready`.

- A seat in `room` has `ready`, `{"rev", "on": 0|1, "seq"}`, when the host waits for that guest: when its `join` had `can_ready`. `on` and `seq` are those of the guest's last `ready` that counted, or 0 before the first. The host doesn't wait for a guest on a lobby from before this, which has no way to say it, and a guest whose own seat comes without `ready` is in the room of such a host and isn't asked. Listings leave `ready` out, or each click would publish the listing again.
- The host asks a guest anew, with a `rev` that no seat had before and `on` and `seq` 0, when it seats the guest, on each `join` from it, and, for every guest, when it changes the map, the commander rule, the match options or the mods: they agreed to another match. A `ready` with another `rev` doesn't count, so neither does one that was on its way during the change, or one from an earlier stay in the room. The guest's room page says that the match has changed.
- Seats, sides, colours, teams and computer players can change without asking again. Otherwise each player who joins would undo what the others said.
- A guest that is ready can't change its own side, colour or team: its lobby shows them greyed out until it takes its `ready` back or the host asks anew. The host doesn't refuse a `seat` from a ready guest, as a relay can pass on a `seat` after the `ready` that followed it.
- A guest can say it is ready only once it has sent `mods_ready`, in a room with mods.
- A relay can pass on two `ready`s in the wrong order, so the host ignores one whose `seq` isn't above the last that counted. A relay can also lose a `ready`, or the `room` that answers it or asks anew. So a seated guest sends its last `ready` again, with the same `rev` and `seq`, every 20 s while it is ready or its seat in the last `room` has something else. A seated guest that no `room` has reached yet doesn't know whether it is asked, so it sends one with `rev`, `on` and `seq` 0, which never counts. The host answers each one with a `room`, so `ready` has the rate limit (2.2).
- The start settles it. The last `room` has `started` 1; from then on a guest's `ready` changes nothing, and its room page says that the match is starting in place of the button. A guest that took its `ready` back too late for the host to know can still leave.
- Nothing starts a match over a guest that never readies up; the host can kick it.

**Suggestions** (`btm_lobby::lobby::suggestions`). A seated guest can suggest a map, from the map picker, and a published mod, from the mods page that "Suggest a mod" under the room's rules and mods opens, to the host until the start. Nothing changes until the host accepts.

- Each is a line in everyone's room chat, on a ground of its own, and the host's has a tick (accept) and a cross (dismiss) until it is answered. Such a line stays in the host's chat however much is said after it. An answered one stays as a line with a grey tick or cross for everyone, which the host tells with `answer`, until its guest suggests the same again, which moves the line to the end.
- Accept sets the map, or adds the mod as "Add" on the mods page does: one that isn't installed goes through the download prompt (7.6) first, and keeps its buttons when that is cancelled. A map that the host's game and the room's mods don't have can't be accepted, and the line says why. A mod carries the marker of 7.5, and the line says when it takes the place of another version in the room.
- The host keeps each map and mod once, with all the guests who suggest it, and the last 5 of each guest. What the room plays already isn't added, and is accepted when the host chooses it in another way. A suggestion loses its buttons without an answer when the last of its guests leaves or is kicked, and all of them at the start.
- A dismissed one from the same guests isn't listed again; another guest can still suggest it. A `suggest` of what was dismissed or is played already gets an `answer` to its sender alone, as it may have crossed the first one or come from a guest that joined anew.

btm's host seats any peer that presents the session secret, so when the host kicks a guest from an open room it makes a new secret, and the `room` that tells the guests left carries the new invite code; the kicked guest gets only `kick`. When the host's outside address moves, the new code goes out in a `room` too. A guest that leaves on its own was never denied a seat, so the secret stays.

### 2.5 Asking to join

The host picks who joins without asking when it opens a room, and can change it in the room: Friends (2.3, the default), Following (keys the host follows, friends included), Everyone, or Nobody. The rule lives in the host's lobby for the room's life and isn't saved. The room doesn't know about follows: the lobby hands it the keys the rule lets in (`Admit::Keys`, or `Admit::Everyone`), again whenever the follow lists change.

A `join` from a key the rule lets in is answered as before: `accept`, or a `refuse`. A `join` from any other key, when the room is open and has a free seat, goes on the room's request list and is answered with `waiting`; a key asking again keeps one place, with its new name. The list keeps at most 20 requests; past that the oldest is dropped without an answer, and its guest gives up when its wait runs out. The `join` rate limit applies as before. The host's room page shows each request with the key's profile name (cleaned, 2) if known, else its short npub, a "follows you" marker when the key follows the host, and the name from the `join` as secondary text; with Accept and Decline:

- While the host is on a page that doesn't show the list, the oldest request lies over that page, with Accept and Decline and how many more there are. The desktop is asked to point at the window for each new one.
- Accept seats the guest exactly as a `join` the rule lets in would (`accept`, then `room` to everyone). With no seat open the request stays and the host is told.
- Decline sends `refuse` with `declined`. The key may ask again, and goes back on the list even if the rule would now let it in; the host's row shows how often it was declined. The third decline adds the key to the room's kicked set, so a later `join` from it gets `declined` straight away.

A `leave` from a requester takes its request off the list. Changing the rule leaves requests already made on the list. When the room closes the requesters get `closed`, and when the match starts they get `refuse` with `started`; the list is emptied either way.

Why three: a host can misclick Decline, and a guest who was declined by mistake shouldn't need a new room; three also caps how often one key can ask the host.

Why: the invite code carries the host's IP address and `addr` the guest's. Neither goes to the other side until the host has accepted (the host's `accept` carries the invite) and the guest has chosen to join (it sends `addr` only after `accept`), so a stranger can't learn a host's address by sending `join`, and a guest's address goes only to a host it is seated with.

### 2.6 Direct messages: NIP-17, rumor kind 14

A message from one player to another (`lobby_core::dm`) is a rumor of kind 14 with one `p` tag, the receiver, and the text as its content. It is sealed and gift-wrapped as in 2.2, but with no expiration, first to the receiver and, once a relay has taken that, to the sender too. Only so does the sender's copy, when it comes back, mean that the message was sent. When no relay takes the copy, in three tries, the lobby says that the message will be missing after a restart. So the relays keep both sides of a conversation, a player who is offline gets the message later, and the lobby keeps no message on disk. How long they are kept is up to the relays.

- Both wraps go to the player's own relays, as everything else does. The lobby doesn't read or publish NIP-17's relay lists (kind 10050), so two players need a relay in common, and a message to or from another Nostr client arrives only when they have one.
- The rumor's id names the message. It is the same in both wraps and when a message that failed is sent again, so whoever gets a message twice shows it once. A new message is dated after the last one in its conversation, so that the same words twice in a second are two messages. One from a clock ahead of the reader's counts as written when it is read from the relay, or it would stay the newest.
- Read on connecting: a subscription for the last two days (a wrap can be dated back that far) and what comes, and a paged query for all that the relays have. The query has pages because the wraps of rooms, which a relay can't tell apart, may fill the first. When a relay doesn't answer it, or not in full, the messages page says that older messages may be missing, and the lobby asks again when a relay comes back.
- Dropped: a message with more than one other player (a group), one to oneself, one with nothing to show.
- Contacts are the player's friends (2.3) and the keys it has written to. Anybody can write to anybody, so a conversation that someone else began is a request: it is listed apart, isn't counted beside the page's tab and doesn't ask for attention. It stops being one when the player answers or the two become friends. Until the followers are known, everyone the player follows counts as a friend. A new message from someone who is only followed asks for the followers again, as they may have followed back. The other side isn't told that it is a request. A contact's new message does, unless btm runs; until the relays have answered about older messages, only one at most 120 s old counts as new.
- A message is unread until its conversation has been on the screen in a window that has the focus. That goes by id and not by time, since a message sent again, or from a clock behind, sorts before ones already read. On another computer everything starts unread.
- The lobby keeps the newest 200 messages of a conversation and 100 conversations; past that strangers' go first, then those of keys only followed, then the oldest. Until the follows and followers are known it keeps up to 1000, since friends can't be told from strangers yet.

### 2.7 Blocking

Block, on a profile and on a message request, keeps a player away from this one (`btm_lobby::lobby::block`); Unblock is on the profile and on the friends page, which lists who is blocked. The list is `blocked` in `settings.toml`. It is never published, not as a NIP-51 mute list either, so it doesn't follow the player to another computer.

- Blocking also unfollows, or does so once the follow list is known. A blocked key can't be followed or written to until it is unblocked, and unblocking doesn't follow it again.
- Their direct messages are dropped as they come, and the conversation goes. Unblocking asks the relays for older messages again, so what they still have comes back.
- In a room this player hosts, their request and any `join` get `refuse` with `declined`, whatever the join rule, and for as long as that room lasts even after an unblock. A guest in an open room is kicked (2.4). Once the match has started they stay, since the others are playing with them.
- Their games, their room chat and their comments (7.13) aren't shown. Replies by others to their comment stay, below a line that says it is hidden. Their mods and votes are as before.
- The blocked player isn't told, but can still read what this one publishes, and a new key gets around it.

### 2.8 Who uses the lobby: kind 30781 (addressable), signed by the player

Any Nostr client can write a direct message or a comment, so spam can come from keys that never saw the lobby. Each time the lobby connects it makes sure that the relays have a note that this player has opened it (`lobby_core::users`): `["d", "btm-lobby"]`, `["t", "btm-lobby"]` and the content `{"v":1}`.

- The note is signed once and kept in `opened.json` (1). Each time the lobby connects, and when a relay comes back, it sends the same event again, which brings it to relays that lack it and doesn't tell anyone when the lobby was opened last. It does tell that the key uses the lobby, and since when. On another computer the lobby takes the note from the relays, and signs a new one only when they give none.
- The lobby asks for the notes of strangers who write to the player, of those who comment on a mod whose page is open, and of the player whose profile is open. A key without one counts as never having opened the lobby only when every relay of the player's is connected and gave its whole answer; until then nothing is hidden or said of it. Only one question is out at a time, and those who come meanwhile wait for the next, so that a burst of new keys doesn't use up what a relay allows.
- Such a player is marked on their profile, in the conversation with them and on their comments. Requests from them (2.6) are left out and not counted on the tab; "Show hidden messages" lists them below the others, under a warning that they are likely spam. Their comments (7.13) are left out in the same way. Friends, and all whom the player follows, are never marked or hidden, since a relay can lose a note. What the rest of the player's circle (7.10) or the mod's author writes is never hidden either.
- Someone who last used a lobby from before this note counts as never having opened it until they open a newer one.
- It is a filter against spam that isn't aimed at the lobby, not proof: any key can sign the note.

## 3. btm launch contract (ozgb/btm#237)

The lobby supports btm from [v0.2.0](https://github.com/ozgb/btm/releases/tag/v0.2.0) on, with no fallback for older builds.

btm only takes input. The lobby has done STUN, port mapping and the punch, and built the invite code; btm returns an exit code.

### 3.1 Host

```
btm-playtest --game DIR --host --port P --advertise IP --no-stun --secret - \
    --map NAME --players N --sides ARM,CORE,... --teams 1,2,... --colors 0,1,... \
    [--player-colors RRGGBB,-,...] [--ai 2,3] [--computers -,-,1:hard,2:swarm] \
    --commander-death 0|1 [--start-positions fixed|random --mapping mapped|unmapped \
    --line-of-sight true|circular|permanent --difficulty easy|medium|hard --start-metal N --start-energy N] \
    --auto-start --name NAME --net-out DIR [--rejoin-secs N] [--watchers N --watch-delay SECS] [mods]
```

- `--secret -`: the first line of stdin is the session secret, 10 hex digits.
- `--players N`: every seat, people and computers (2 to 10). Slot 0 is the host.
- `--sides`, `--teams` (0 = no team, 1 to 4), `--colors` (0 to 9, all different): one value per slot, in slot order.
- `--player-colors`: the `rgb` of each slot in slot order, or `-` for one without; left out when no seat has one. btm v0.3.1 and older end with an error on it, so when a room is made the lobby runs its btm with `--player-colors - --game . --headless`: without `--host` every btm refuses that, an older one with `unknown argument`. Until the answer is in, and when it can't be read, the room takes no `rgb`.
- `--ai`: the slots of computer players. `--auto-start` begins the match when every seat that isn't a computer has a person.
- `--computers`: for each slot in slot order, the AI that plays it (7.15) as `M:NAME`, or `-` for a person or btm's own AI. `M` is the place of the AI's mod in `--mod-set`, from 1. Left out when no seat has one, since a btm from before [ozgb/btm#515](https://github.com/ozgb/btm/issues/515) refuses the flag.
- `--start-positions` to `--start-energy`: the room's `options` (2.1), all six or none. Left out for a btm that doesn't know them, which the lobby asks about `--mapping` as for `--player-colors`; the host can't change the options then, and its room page says why.
- `--rejoin-secs N` (0 to 3600, 0: off): how long btm keeps the seat of a player whose link goes. Left out for a btm that doesn't know it, which the lobby asks as for `--player-colors` (3.10). btm's own default is 300, so a room set to Off passes 0.
- `--watchers 8 --watch-delay SECS`: only when the room lets people watch (3.11).
- After the secret, stdin stays open: each further line is a reply code (`Invite::encode` of a newcomer's outside address and the session's secret), which has btm punch to it (3.10).
- `[mods]`, in a room with mods and the same for host and guest: `--mod-set D1,D2,...` (mod digests in load order), one `--mod-setting N:NAME=VALUE` per setting (`N`: the mod's place in `--mod-set`, from 1), and `--mod-store DIR` (7.1). Each player's own btm also gets one `--client-setting DIGEST:NAME=VALUE` per client setting they changed (7.8).

### 3.2 Guest

```
btm-playtest --game DIR --join --port Q --no-stun --slot S --name NAME --net-out DIR [mods] [--rejoin]
```

`--rejoin` comes back into the match that DIR has the ticket of (3.10). A watcher's btm is started with `--join --watch` and no `--slot` (3.11). The invite code is the first line of stdin (`--join` with no value reads it). `--no-stun`: no reply code is made; the lobby has done the punch.

### 3.3 Exit codes

| code | meaning |
| --- | --- |
| 0 | the match ended normally (decided, or a player or the host left) |
| 1 | an error before or outside a match (arguments, game directory, …) |
| 2 | the match never started: the join was refused or got no answer, or the players never all arrived; with `--rejoin`, the return was refused |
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

### 3.5 btm's settings

`btm-playtest --config-schema` prints JSON and exits 0: `{"schema": 1, "settings": [{"key", "label", "help", "type": "bool"|"size"|"choice"|"dir", "default", "min"?, "max"?, "choices"?}]}`. The lobby knows no setting by name but the two that shaders need, below: the settings page asks the room's btm in a room, else the single-player form's, else the newest release kept, else the local build, and shows what it answers. A setting of another type than `bool`, `size` or `choice` (a string, one of `choices`) isn't shown: btm's `game_dir` (a `dir`) has no effect in a room, since the lobby passes its own `--game`; another `schema` number is an error.

The values are in btm's `btm-config.toml` (1), one top-level key each. btm reads the file itself, so the lobby passes none of them on the command line. Saving changes only the keys the player changed: comments, other keys and a symlink stay, and the new file replaces the old one in one step. "Reset to default" takes the key's line out of the file, so the setting follows btm's default from then on; like any change it waits for Save. A file that isn't TOML is an error and is left alone.

**Shaders.** btm runs the shaders of mods only with both `gpu_renderer` and `mod_shaders` on, which are off by default; without them such a mod loads and does nothing to see. So the lobby warns, in the host form, the single-player form and a room, for the host and for each guest by their own file, when one of the mods has a `shader` part and either setting is off. It names the mods and what to turn on, and says that a faulty shader can hang the graphics adapter; "Turn on" saves what is off as the settings page would. A btm started during a save starts once it is done, so that it reads the new values. The warning keeps nobody from playing. A `shader` part whose `when` names a switch that is off doesn't count: in the single-player form by the value given there, in the host form and a room by the player's own (7.8). A mod that isn't installed can't be told. The two values are read from the file alone, so that a player without a btm yet is warned too: when a form opens, when a room's mods change and after each save. A missing file, and one btm couldn't read, count as both off.

A room has a Settings page too, until the match starts. There the page has only btm's settings, which btm reads when it starts; the lobby's own (name, game directory, relays) can't be changed in a room, since the room depends on them.

### 3.6 Mods support

btm plays mods only when it is built with its `mods` feature, as its releases are, and builds differ in what a mod may ask of them (spec 4.19). The lobby asks the room's btm, never a list of its own:

- `btm-playtest --mod-interfaces`: JSON with the manifest's keys, the versions of `requires`, the options and their limits, the hooks, the imports of a handler module, and the base modules a mod may replace. Asked once per room, and only when the room has mods. The lobby compares each manifest with it, which names what is missing without starting btm again. A `schema` other than 1 isn't guessed at: the room says the lobby is too old.
- `btm-playtest --check-mods --mod-set ... --mod-store ... --json`: btm resolves and loads the set as for a match and answers `ok`, or not and the `error`. A `match_text` warning, a set too long for a match between people, counts as a refusal too. Run for the host and for each guest, once every file is there and nothing above is wrong, and again after each change of the mods. What btm says decides (7.8). It gets 60 s, since btm compiles its modules on the first run, and one check runs at a time: when the mods change meanwhile, the next starts after it. Quitting the lobby stops it.

A local build without the feature refuses `--mod-interfaces` as an `unknown argument`: on it, a room with mods can't start, and the room says so.

A release publishes the output of `--mod-interfaces` beside each archive, as `<archive's name without its ending>-mods.json`. When the host form has mods and a release that isn't kept, the lobby reads that file, checked against its GitHub digest and at most 256 KiB, and doesn't download a build that would refuse the mods; a download asked for meanwhile waits for the answer. A release without the file, or one that can't be read, is not held back: the room asks the build itself. It is read once per release, and again after Refresh if it failed.

Code: `lobby_net::{btm_mods, btm_check_mods}` and `btm_lobby::interfaces`.

### 3.7 Development knob

Not part of the contract. `BTM_LOBBY_EXTRA_ARGS` (whitespace-separated) is appended to btm's command line by both launch builders, so automated runs can play a match that ends by itself, for example `--headless --realtime --frames 900`.

### 3.8 btm's log

Not part of the contract. The lobby keeps what btm prints, stdout and stderr in the order they came, in `logs/btm-<UTC date and time>.log` under its data directory (1), one file per run of btm, and keeps the newest 20. btm no longer prints to the terminal the lobby was started from.

- btm writes to a file, not a pipe: btm never waits for the lobby, and doesn't fail at its next line when the lobby is gone. The lobby removes that file's name before btm starts, and copies from it into the log while btm runs and once more after it ends, so a btm that crashed or was stopped has all its lines in the log. When the lobby itself is killed, the log stops there. A log over 16 MiB has its middle left out, with a line that says so; its lines still count.
- A host's btm prints the invite code. The copy replaces every invite or reply code with `BTM-[hidden]`, and the invite code and the secret the lobby gave btm with `[hidden]`. The log still has the players' names and addresses.
- The outcome page shows how many lines are errors and warnings, and the log's path. btm has no log levels, so the lobby goes by how its lines read (`lobby_net::btm_log`). A line is a *warning* when it has the word `warning:` (any case), or says that a player's order was dropped or refused. Else it is an *error* when it starts with `btm-playtest:` (what btm ends with exit code 1 for), `mods:` or `engine:` (both print only failures), `crash: fault`, or btm's words for a desync or for a window or graphics adapter it can't use; when it is a Rust panic or stack overflow; or when it has the word `error:` (graphics drivers). What a client mod prints is not told apart from its errors, so neither counts.
- A log that can't be written is no reason not to play: btm starts anyway, and the outcome page says there is no log.

### 3.9 Single player

```
btm-playtest --game DIR --net-out DIR [mods]
```

With no `--host` or `--join` btm opens its own menus, and the player picks a campaign or a skirmish there; the mods and their settings hold for every match started from them. `[mods]` has here, besides the flags of 3.1, one `--client-setting DIGEST:NAME=VALUE` per setting of scope `client` the player changed. `--net-out` only matters when the player uses btm's own multiplayer menu. The lobby writes nothing to stdin.

btm says why it refuses a mod set only in what it prints, so before it starts one with mods the lobby asks it, as for a room (3.6: `--mod-interfaces`, then `--check-mods`), and shows the reason. A `match_text` warning is no reason here, and the 16 KiB a room's mods may take (2.1) don't count, since nothing is sent.

### 3.10 Coming back into a match

The host's room has "Players who drop can come back for": Off, 2, 5 (the default) or 10 minutes. It is shown once the room's btm has said that it knows `--rejoin-secs`: the lobby runs it with `--rejoin-secs 0 --game . --headless`, which every btm refuses without `--host`, an older one with `unknown argument`. Guests see it from `room`. Until the answer is in, the room passes no flag.

A guest's btm writes `<net-out>/rejoin.txt` once it is in a match of a host that keeps seats, and removes it when the match ended for good. Lines: `btm-rejoin 1`, `slot S`, `secs N`, `ticket HEX`. The lobby reads only the first three; it never reads, logs or sends the ticket. A join of its own removes a `rejoin.txt` an earlier run left.

**The offer.** When a guest's btm ends in any way but with exit code 0, and `rejoin.txt` is there, the outcome page and the games page offer "Rejoin the match" for `secs` from the moment btm ended. It starts btm again with the same build, mods, settings, slot, port and `--net-out`, plus `--rejoin`, and the invite code on stdin. A refused try (exit 2, or btm failing) shows its reason, and the time still runs from the drop. A drop after btm got back in starts the time anew. The offer ends when the time is over, when the room closes (a `closed`, or a closed listing), and when the player hosts or joins another room.

**After a restart.** While a guest's btm runs, the lobby writes `runs/<game id>/rejoin.json` every few seconds: the host's key, the title and map, what btm was started with, the invite code among it, and when btm was last seen. It is mode 0600 on Unix. At its start the lobby reads it, and `rejoin.txt` beside it, and offers the newest seat whose time isn't over: from when btm was last seen, so a computer that lost power counts from then. It removes both files once the time is over. The invite code is kept, and not asked for again, since the host's lobby then needs no new message, and the file has the same protection as the other private files.

**Through another router.** The guest's lobby binds the same port, asks its outside address again, sends it to the host's lobby as `addr` (again a few times, as a relay may lose it) and starts btm. The host's lobby, while its btm runs, writes to btm's stdin a reply code for that address, and one for the `lan` address when it is near (2.4), so that btm punches there. Only a seated guest's `addr` counts, through the sender limit of 2.2 and the address test of 2.4. A guest on its way back never sends `leave`, which would have the host stop its btm.

### 3.11 Watching a match

The host's room has "Watching": "Let people watch" (off by default), who may (Friends, the default, People I follow or Everyone, by the same follow lists as the join rule, 2.5) and how far behind the players they are (none, 1, 2 (the default), 5 or 10 minutes), said in words. It is shown once the room's btm has said that it knows `--watchers`, asked as in 3.10. The rule and delay are fixed when the match starts; who is in the lists follows changes to them. Guests read from `room` that people may watch, and the delay; a guest with an older lobby isn't told.

The games list keeps a running match with `watch` (2.1), marked "match running", with "Watch". The watcher gets the host's build as for a join (6), then sends `watch`. The host's room answers `watching` when the match runs, watching is on, the key is let in by the rule and was never declined, blocked or removed, and fewer than 32 keys watch (btm itself takes 8 at once); else `refuse` with `declined`, `kicked`, `full` or `other`. Nothing with an address goes to a key that isn't let in, and no listing has one.

The watcher's lobby shows "Watching", gets the mods as for a room (7.8), and once it has them and its btm takes them sends `addr` (every 3 s until answered, then gives up). The host's lobby writes the reply code to its btm's stdin and answers `launch` to that watcher, with `lan` when it is near. The watcher's btm starts:

```
btm-playtest --game DIR --join --watch --port Q --no-stun --name NAME --net-out DIR [mods]
```

and reads the invite code from stdin. A watcher has no seat: it is never waited for, its `leave` (sent when its btm ends) stops nothing, and the match it watched isn't kept among the played ones, offered again with its mods, or offered to rejoin. `closed` reaches watchers as guests.

## 4. Network setup (lobby-net)

- Built on `btm-net` (git dependency on ozgb/btm, `net/`) for the STUN, NAT-PMP/UPnP and invite code formats. Socket code may be ported from btm's `netplay/src` (MIT, same project).
- `Endpoint`: binds a UDP port and keeps it while the player is in a room. `discover()` asks STUN servers (default `stun.l.google.com:19302`, `stun.cloudflare.com:3478`) and, on the host, the router (NAT-PMP, then UPnP) → `Outside { addr, symmetric, forwarded }`. Re-asks STUN every 5 s to keep the router's mapping alive. `punch(targets, duration)` sends small datagrams from the port. `release()` closes the socket and returns the port and any `PortMapping` handle, which keeps renewing the router's lease until dropped (the lobby keeps it until btm exits).
- Loopback mode (`BTM_LOBBY_NET=loopback`): no STUN, no router; the outside address is `127.0.0.1:<port>`, so two lobbies and two btms can play on one machine.
- Invite: `btm_net::invite::Invite` with the host's outside address, a random 5-byte secret (made anew when the host kicks a guest, 2.4), and the `symmetric` and `forwarded` bits.
- Launch: builders for 3.1 and 3.2 that write the secret or the code to stdin, a `wait` that maps the exit code to an `Outcome` (3.3), and what asks a btm about itself: `btm_version` (3.4), `btm_config_schema` (3.5) `btm_mods` and `btm_check_mods` (3.6).

## 5. The app (btm-lobby)

iced (0.14). Background work maps onto iced: Nostr streams become `Subscription`s, lobby-net calls and launching btm become `Task`s. Screens: first run (name, game directory), games (friends' first, then others; host a game; single player), room (seats, map, options, how long a dropped player's seat is kept (3.10), watching (3.11), join rule and requests, chat, start), map picker and banned units picker (over the host form and the hosted room), join prompt (a local build for a host on one, 6), match running, outcome (with "Rejoin the match" while the seat is kept, also on the games page, 3.10), watching (3.11), mods (7.5, publishing 7.7), a mod's README (7.5, over the mods page, a profile and the mods of a room or a form), the download prompt (7.6, over the mods page, the room and a profile), friends, messages (2.6), a person's profile, settings (relays, the releases kept, btm's settings, updates of the lobby). The games page also offers to install or update the lobby (8). Friends: three lists, each key in exactly one: Friends (followed both ways; Unfollow), Following (followed, not following back; Unfollow) and Followers (following the player, not followed; Follow back). Follow by npub; names from profiles, else a short npub. Followers are fetched on connecting and each time the Friends tab opens, not subscribed to: an unfollow publishes a list without the player's `p` tag, which a `#p` subscription never sees. The first-run page, when btm's settings name no game directory, and "Find it" on that page and the settings page look for the game (`btm_lobby::find_game`) on a blocking thread: `$TA_DIR`, `~/.ta`, every Steam library, GOG's registry key and usual directories, what Heroic installed, `CAVEDOG\TOTALA`, the Wine prefixes of Steam, Lutris, Heroic, Bottles, PlayOnLinux and CrossOver, and GOG's Mac app. When none of these has it and the player has given no directory, the lobby goes on by itself through the home directory and the other disks (`find_game::search`: at most 60 seconds and nine directories deep, links not followed, caches passed over). A directory counts when it has `totala1.hpi` and `rev31.gp3` (the 3.1 patch), ignoring case. The first copy found fills an empty field; the others, or all when the field has something in it, are listed to choose from. Maps come from the player's own game directory, as btm's skirmish screen reads them (`btm_lobby::maps`): every `maps\*.ota` with a network schema, its `GlobalHeader` for the details, and the minimap of its `.tnt` in the colours of `palettes\palette.pal`, cut to the part the map fills. They are read once on a blocking thread when the game directory is set or changes, or on "Reload maps". Picking shows only these maps, those whose `numplayers` lists the number of seats of the room or the host form first and the others in a section underneath, which can be picked too; one whose name the room would clean or cut (2.1) is shown greyed out and can't be picked. With none, the host types a name. The player colours are read with them (`btm_lobby::colors`), as btm's `Draw.color` does: the middle pixel of frame `color` of `radlogo` in `anims\fx.gaf`, through `palettes\palette.pal`. Without those files the lobby uses the standard game's ten colours, which it carries as numbers. Every taken seat shows its colour; one the player can change has a list of its own and the colours no other taken seat has. The names are the standard game's. In a room whose btm shows them (3.1) the list ends with Custom…, which opens a picker over the room: hue, saturation and lightness sliders, a field for the six hex digits, and the player's recent colours (`recent_colors`, 1), each used with one press. A picked colour that is exactly one of the game's is sent as that `color`, so that no two seats look the same. Two colours less than 25 apart in CIELAB (ΔE*ab, CIE 1976; the standard game's nearest two are 35 apart) are hard to tell apart: the picker warns of the nearest such seat, and the room of every two taken seats, but neither is refused. "Fix colours" beside the room's warning moves the two apart and away from all the others, to about 50 where there is room and always past 25: guests' seats too. Only the host has it. A guest sees the room's map from its own data, or a warning when it doesn't have it. Pictures are not shown: fetching the URL a profile names would tell any server a stranger picks the player's IP address. A game in the list shows its host as the host key's profile name, else its short npub, never a name the listing carries: the seat-0 name is the host's to choose, so it is shown only as secondary text. The friend or following marker is a widget of its own, never part of a string from the listing.

Single player is a form like the host form with only the build, as in 6, and the mods with their settings, as in 7.8. It needs no relay, except to download mods. Play starts btm (3.9); the form is still there when btm exits, and btm's exit is shown only when it failed. While the form is open, the settings page shows the settings of its btm (3.5).

**Backup of the nsec** (`btm_lobby::lobby::backup`): the games page, where the lobby starts, has a warning that leads to the settings until the player has seen their nsec; nothing else dismisses it. The settings page keeps the key hidden. "Backup nsec" opens a window that says what the key is and that losing it loses the account, and only "View nsec" there reads the key and shows it, to copy. Closing the window forgets it. `Nsec` leaves the key out of its debug output, since messages are logged by the driver.

**Importing an nsec**, from the first-run page or the settings (not in a room): the key is checked and stored, then the lobby starts anew inside the same window as that account, with new `Services`. Messages carry the number of the start they belong to, so an answer to the old account is dropped. An import is refused while settings are unsaved and while something is being published, sent, downloaded or installed, which starting anew would cut short. The settings stay, the blocked players among them (`blocked_before_import`), but whom the imported account follows is unblocked once its follows are known, so an import never changes its follow list. Mod packs saved under the old key show as another author's. The player isn't warned to backup a key they just imported.

**Links to websites** (`btm_lobby::lobby::links`): pressing any link, a README's, a mod's repository or nostr.org in the settings, opens a window over the page. It warns that the link leads to an external site and shows the host and the whole address, and only its "Open in browser" opens it. Only `http` and `https` addresses without a user name open; for others the window says so. It takes no answer for the first half second, so that a double click on a link can't open it. It closes when the page changes, as when a match starts.

**Profiles** (`btm_lobby::lobby::profile`): a person's name opens their profile wherever the lobby knows the key: friends, a game's host, seats, join requests, chat, a mod's author. It shows the profile name, the npub, whether each follows the other, Follow or Unfollow and Message (not on the player's own), the mods the key published (at most 50, marked and warned about as in 7.5), and whom it follows and is followed by (2.3), whose names lead on to their profiles. It says which of these the relays are still being asked for, which failed, and which are empty.

- It lies over the page it was opened on, which stays as it was: a room goes on, and what was typed and the scroll position are kept. Back goes to the profile before, through at most 16, then to that page, or to the games when its room has ended. A match that starts closes it.
- Each opening has a token, which its answers carry, so an answer for one profile never shows on another.
- A name is plain coloured text with no box, so it can't pass for a friend or following marker.
- The download prompt opened from a profile shows on that profile; once the player has left the profile, on the mods page or in the room.

**Messages** (`btm_lobby::lobby::dms`): the conversations, the newest first, beside the open one; in a narrow window one or the other. Two tabs above the list choose between the messages and the requests (2.6), with the number of requests that have something new. Message, on a profile and beside each person on the friends page, opens one. What was typed is kept for each conversation until it is sent. A message that no relay took says so, with "Send again". In a room the page is reached from a profile, or from the room's top when there are unread messages; a start shows the match over it.

**Notifications** (`btm_lobby::lobby::notify`): while its window lacks the focus and btm doesn't run, the lobby shows a desktop notification when a contact writes (2.6), somebody asks to join the hosted room, joins it or suggests something there (2.4), the host lets the player in, a friend opens a game the player can join, a newer version of an installed mod comes out (7.5), or a newer btm does (6). One checkbox in the settings turns them all off (`notifications`), and while it is on, one for each kind mutes that kind (`muted_notifications`). The same person causes the same one at most every 30 s, and so do all strangers together when they join, ask to or suggest something, as keys are free to make. A friend's game is announced once, also when its listings stopped for a while. A window that never said whether it has the focus counts as without it here, since one that opens behind another may not say. A notification names the person by their profile or npub, not by the name they chose in the room, but never shows a message's text, which the desktop may keep in a history or show on a locked screen. The name is in the title, since desktops read markup in the body. They are shown by the binary (`notify.rs`), so tests show none. On macOS there are none, and no checkbox: the lobby isn't an app bundle there, and its notifications would show as another app's.

**Text to copy:** what a player may want to quote or paste can be selected with the mouse and copied with Ctrl+C (Cmd+C on macOS): errors and warnings, what differed and the exit code after a match, paths, addresses, digests, versions, the npub, chat, messages, comments, code in a README and a README shown as it is written. A drag takes characters, a double click all up to the next space without the punctuation around it (so a whole path, address or code), a third one the line, Shift and a press moves the end, and Ctrl+A takes the rest of the same text. One text is selected at a time, and a selection ends when its text changes. The other paragraphs of a README, whose links can be pressed, and the words of buttons can't be selected.

- `btm_lobby::lobby`: the state machine. `Lobby::update(Msg) -> Vec<Effect>`, `Lobby::subscriptions() -> Vec<Sub>`; no I/O, no clock (time comes in `Msg::Tick`).
- `btm_lobby::services`: runs each `Effect` as a future whose result is a `Msg`, and builds each `Sub`'s stream. Blocking lobby-net calls run on blocking threads. Relay writes (messages and the listing) go out in the order the state machine made them.
- `btm_lobby::driver`: the same loop without a window, for tests. The iced binary maps effects to `Task`s and subs to `Subscription`s.
- `worlds.rs`, in the binary: the worlds, each a landscape along the bottom of the window and the colours that go with it. One is picked at random at each start unless the settings name one (`world`). The pictures (`art/`, 1280 by 76, indexed PNG) are the lobby's own and have nothing of the game in them. The top of a picture dissolves into the page's colour in an ordered dither. Its pixels cover two of the window's each way whatever the window's size, so it stays a low skyline in a large one. It takes at most 24% of the window's height, has the same place and height on every page that shows it, and is left out of the settings and of a window too low for it.
- `theme.rs`, in the binary: the look, which is dark whatever the system prefers. It holds the iced themes made from each world's colours, the styles and the small widgets of the pages; its tests keep text at a contrast of at least 4.5:1 in every world. A page is a column of strips as wide as the window, one of which can be light (`theme::light`): what is selected, or the player's own seat. Pages use its `button`, `quiet`, `text_input`, `pick_list` and `checkbox` in place of iced's, and `badge` for what the lobby itself says of a player or a mod. Names and titles are in Btm Lobby Display, which is Jersey 15 with the figure 1 of Pixelify Sans (both under the SIL Open Font License; `fonts/make_display_font.py` makes it), built into the program.
- `shots.rs`, in the binary's tests: draws the pages with made-up data, for the screenshots of a pull request.
- The host holds an `Endpoint` (`Role::Host`) while its room is open; a guest holds one (`Role::Guest`) from joining until `launch`, waiting included, sends `addr` once accepted, and again when the keepalive sees its outside address move. A guest whose own outside address has port 0 doesn't send `join`. The `PortMapping` from `release` is kept until btm exits.

## 6. btm builds

The host chooses btm when it opens a room: a release from [btm's releases page](https://github.com/ozgb/btm/releases), which the lobby downloads and keeps, or a local build (a path to a `btm-playtest` the player built). btm doesn't install itself. Code: `btm_lobby::builds`.

- **Releases:** `GET https://api.github.com/repos/ozgb/btm/releases?per_page=100`, unauthenticated. Offered: version tags from `v0.2.0` (`builds::OLDEST`) on, `v<major>.<minor>.<patch>`, and as prereleases their release candidates (`v0.3.0-rc.1`) and the builds of manual runs (`btm-playtest-<commit>`, 7 to 40 hex digits). A manual run's tag has no version, so it is offered when published no earlier than `v0.2.0` was (`builds::OLDEST_PUBLISHED`); one made later from an older commit is offered too. Any other tag, such as `nightly`, a draft, and a release without a publish date are hidden. A kept release that is older or has another tag isn't offered or listed either. Releases are sorted by publish date, newest first. The asset for this platform ends in `-linux-x86_64.tar.gz`, `-macos-universal.tar.gz` or `-windows-x86_64.zip`; one without a `sha256:` `digest` isn't offered. Beside it may be the build's `-mods.json` (3.6).
- **When GitHub is asked for btm:** only when the player opens the host or single-player form or presses Refresh next to its list, joins a game on a release it lacks, or presses "Download now" (below) or "Download the newest btm" on the settings page; and, unasked, to tell of a newer btm (below). Talking to GitHub tells GitHub the player's IP address. The only other request the lobby makes unasked is for its own new version, once at the start of an installed lobby. Each has a setting that turns it off (`check_btm`; `check_updates`, 8).
- **A newer btm:** a lobby that keeps a release looks at the releases page at its start and every hour, or 10 minutes after a look that failed, which it doesn't report; not while btm runs, and not with `check_btm` off. When a release is newer than every one kept, by its date and its version, has an archive for this computer and is no prerelease (unless "Show prereleases" is on), the games page says so, with "Release notes", which opens its page on GitHub after the usual question about links, and "Download now", which keeps it as the settings page's button does. Nothing is downloaded before that. One that comes out while the lobby runs is a desktop notification too (5), once, whichever request found it. A look doesn't change the list or the choice of an open form.
- **Downloading:** over `https://` only, redirects included, at most 256 MiB, checked against the asset's digest, unpacked (`.tar.gz` or `.zip`) keeping only `btm-playtest` and `LICENSE*` from the archive's top folder, made executable, `com.apple.quarantine` cleared on macOS, then renamed into `versions/<id>/`. Unfinished work lives in `versions/.<id>.<pid>-<n>.download` and `.unpack`, its own for each attempt (a cancelled one runs on until its next progress report), and is removed when the attempt ends. A body that takes over 30 minutes fails. Progress comes back on `Sub::Download`; dropping the subscription cancels the download.
- **The host form** offers the releases kept and those GitHub lists, in one list by publish date, newest first (prereleases only with "Show prereleases", a checkbox next to the list; one kept stays offered), and "Local build…" with a path field and Check (`--version`). It starts on the newest release offered: the newest kept until GitHub answers, then the newest of all, and on the last local build when there is no release. What the player picks stays, and typing in the local build's field picks it. The single-player form does the same. Opening the room with a release not yet kept downloads it first, with progress; the build can't be changed meanwhile, and the room opens on that release when it is kept. A local build's `--version` runs again each time the host form or join prompt opens, since the build at a path may have been rebuilt.
- **Joining:** the game's row shows its build. A release the guest has: Join. A release it lacks: "Download and join"; when GitHub's list from earlier this session lacks it, GitHub is asked again once before the lobby says it is gone. A host on a local build: Join opens the join prompt, which asks for the path of a local build, runs its `--version` and joins only if the label is the host's; the path is remembered.
- **Settings** lists the releases kept, with Remove (refused for the release of the current room), and "Download the newest btm", which asks GitHub and keeps the first release the host form would offer, without opening a room. Unless "Show prereleases" is on, it passes over a kept prerelease, and so does the host form when it picks the newest. A player who has it is told so. The player can host and join meanwhile: a game that needs the same release takes over its download, one that needs another replaces it, and hosting or joining before GitHub answers means the newest isn't downloaded.
- **After the MVP:** release signatures beyond GitHub's digest (for example the digests signed by the maintainer's npub); removing old releases automatically.

## 7. Mods

btm's side is [specs/mods.md](https://github.com/ozgb/btm/blob/v0.2.0/specs/mods.md) (ozgb/btm#249): btm reads mods only from a local store, by digest, and never fetches one. Finding, fetching and publishing mods, and choosing a match's mods and their order, are the lobby's. Code: `lobby_core::mods` (the events), `btm_lobby::store`, `btm_lobby::manifest` (btm's manifest rules), `btm_lobby::fetch` and `btm_lobby::lobby::mods`.

A **digest** is what the spec calls one: the SHA-256 of a file's bytes, 64 lowercase hex digits. The same hash names a file in NIP-94's `x` tag, on a Blossom server and in a GitHub release asset's `digest` (`sha256:<hex>`), so one name finds a file in all three. A mod is one manifest file; the **mod digest** is the manifest's digest, and the manifest names every other file of the mod, its **parts**, by digest. Where a file can be downloaded is never in the manifest: moving a file would change the mod digest.

Every file the lobby downloads is checked against its digest before it is kept. One that doesn't match counts as not found at that source, and the next source is tried. A source is only a hint: a wrong or hostile one costs a download, never a wrong file.

### 7.1 The store

The lobby writes to the store btm reads by default (spec 4.2: `BTM_MOD_STORE`, else `$XDG_DATA_HOME/btm/store` and so on), and always passes it to btm as `--mod-store`. A file with digest D is at `blobs/<first 2 digits of D>/<D>`. A download goes to `tmp/<D>.<pid>-<n>.download` in the store, its own for each attempt, and is renamed into place once its digest checks; btm ignores everything but `blobs/`. A mod's manifest is kept after all its parts, so a manifest in the store usually means the whole mod is there. A mod counts as downloaded only when its manifest is valid (7.4) and every part is there and matches its digest.

**Which files were checked** is kept from run to run, so that a store of gigabytes is read only once: `lobby-checked` in the store's folder (not the config folder, as it belongs to the store's files; btm reads only `blobs/`). It has a first line naming the format, then per file the digest, length, modification time and, on Unix, the change time, as they were when its bytes had the digest, or when a download that hashed them was renamed into place. A file that looks the same isn't read again; times are compared for equality only, so a moved clock makes no old check count. A part whose bytes changed while length and times stayed (a failing disk, a program that sets the time back; on Unix that also changes the change time) is therefore not noticed by the lobby, in this run or a later one: btm hashes every file it loads and refuses the set, and when its `--check-mods` refuses one (3.6), the lobby drops those mods' entries, so the next start or look at the store hashes them again. Manifests are read and hashed every time. The file only saves work: it is written as a whole through `tmp/` and renamed (of two lobbies the last wins), and one that is missing, of another format or damaged in any line is ignored and written anew. A look at the store opens the small files to find the manifests, and asks for the lengths and times of a large mod's parts, up to 8 at a time: the system takes longest over that.

Uninstalling a mod, on the mods screen and after a question, deletes its manifest and those of its other versions the lobby knows, then the parts that no other manifest in the store names. Any small JSON file counts as one that may name them, so a manifest of a later btm keeps its files. The question says when nobody publishes the mod, as it can't be downloaded again. A mod of the host form isn't uninstalled.

The mods screen shows as many mods as fit over the landscape, in pages; a narrow window scrolls instead. Filters: all, installed (whoever published them, or nobody), and the topics (7.2) of the mods listed; and a search in names and descriptions. Installed mods of one name that nobody is known to publish (a modder's own builds) share a row, and are uninstalled together after a question that says how many they are, apart from one the player's game uses. As they share it by name alone, that waits until every connected relay has said that nobody publishes them; one that someone does publish leaves the row. The lobby asks the relays about installed mods it knows nothing of when that filter or the host form is open. When choosing mods for a game, only the three newest copies of each version nobody publishes are offered.

### 7.2 Mod version: kind 1063 (NIP-94), signed by the author

One event per version of a mod, never replaced. Publishing the same manifest again, to correct the listing (7.3), adds another.

- `["x", <mod digest>]`, `["m", "application/json"]`, `["size", <the manifest's bytes>]`, `["url", <the manifest's URL>]`, and any number of `["fallback", <URL>]` (NIP-94).
- `["t", "btm-mod"]`.
- Topics, which the lobby shows as the mod's tags: at most three `["t", "btm-mod:<topic>"]`, of `units`, `gameplay`, `maps`, `interface`, `graphics`, `sound` and `conversion`. The list is fixed, so that mods of one kind are found together and no author can make up a word that misleads. A reader passes over any other and takes the first three in this order.
- `["a", "30778:<author pubkey>:<mod id>"]`: the mod's listing (7.3). An `a` that names another key's listing is ignored.
- `["name", <the manifest's name>]` and `["version", <the manifest's version>]`, so a mod can be shown without fetching its manifest. When the manifest is fetched and either differs from it, the event is dropped.
- Part sources (7.4), any of: `["base", <URL ending in />]`; `["github", "<owner>/<repo>", <tag>]`; and any number of `["part", <part digest>, <URL>]`.
- Content: the mod's description, cleaned and cut to 500 characters (2).
- A reader takes at most 16 `fallback`s and 256 `part`s, and ignores a URL over 2048 bytes or with a user name in it.

Any key may publish a 1063 for a digest it didn't write (a mirror). The lobby takes sources from every 1063 with the mod's `x`, but shows the mod under each publishing key separately, and 7.5 judges each key on its own.

### 7.3 Mod listing: kind 30778 (addressable), signed by the author

- Tags: `["d", <mod id: 1 to 64 of a-z 0-9 _ ->]`, `["t", "btm-mod"]`, `["x", <the latest version's mod digest>]`, `["e", <the id of that version's 1063>]`, `["name", <its name>]`, and the topics of 7.2.
- Content: the mod's whole README, in Markdown, with `["summary", <the mod's description, as in 7.2>]`, as a NIP-23 article has them. A mod without a README has no `summary`, and its description is the content.
- A README is at most 32 KiB of UTF-8, and at most 60 KiB as a JSON string, where a line end, a quote mark and a backslash take two bytes each. With the tags that keeps the event's JSON under the 65536 bytes strfry and many other relays take. The lobby checks the finished event too, and publishes neither event when it is too large. It never cuts a README.
- A reader ignores a README over 32 KiB, and removes the characters it removes from names (2), except line ends and tabs.

A mod that its author took down (7.7) has a listing with the tags `d`, `["t", "btm-mod"]` and `["withdrawn", "1"]`, and no content. Its versions are then shown in no list and as no update, though the relays still have them. A listing without the tag `withdrawn` needs an `x` and an `e`.

The author republishes it for each new version. As with kind 3 (2.3), the newest across all relays counts. Publishing the version it already names again replaces only the README and the description. A version finds its listing through its `a` tag; the listing's older versions are the author's 1063s with that `a` (an `#a` query). When the listing's `x` isn't a digest the player has, the lobby shows "Update to <version>" on the mod. It never updates anything by itself: rooms name digests, and to btm a new version is another mod. The player is told of newer versions as in 7.5.

A list of mods asks for up to 500 listings and as many versions, from each relay. With a README of a few KB each that is a few MB, but strangers could make it 32 MB. So the lobby closes a relay's answer after 8 MiB and keeps what came: relays send the newest first, and one relay's flood doesn't cut off another's answer. The followed authors' mods are asked for apart, so a flood by others can't crowd them out, and when no relay finishes the answer about everyone's mods in time, what came is shown.

### 7.4 Fetching

The manifest comes first, from `url`, then each `fallback`, then Blossom (step 4 below). It is checked with the rules of spec 2 that are the same in every btm. A manifest that breaks one isn't installed, and the message names the rule. What depends on the build (3.6) is not asked here: a mod for another btm can be installed, and the room says when its btm can't play it. Then each part, with digest D, comes from the first source that has it:

1. a `part` tag for D;
2. the `github` release: `GET https://api.github.com/repos/<owner>/<repo>/releases/tags/<tag>`, once per mod and unauthenticated (as in 6); the asset whose `digest` is `sha256:<D>`, from its `browser_download_url`;
3. `base` followed by the part's `path` (`data` parts) or `name` (`lua`, `shader` and `module` parts), with every byte outside `A-Z a-z 0-9 - . _ ~ /` percent-encoded;
4. Blossom: `GET <server>/<D>` on each server of the author's kind 10063 list (BUD-03), then on each of the player's `blossom_servers` (1).

When the `github` release has a file `parts.zip` and at least half of the mod's parts, and more than one, are missing, that is downloaded first, whatever the order above. It holds the parts by their `path` or `name`, as they lie in the mod's folder, or in one folder around them. Each file is kept only when its digest is that of a part of that name, so an archive can leave parts out and can't bring a wrong one; the parts it doesn't bring, and all of them when it can't be read or is too large, come as above. When a part has no source of its own, the archives not read yet are the last resort. At most 512 MB is read out of an archive, and 4 files of one name. A lobby up to 0.3.1 doesn't look for it, so a mod's parts should be there one by one too.

A release can also hold the originals its maps were first given out as: game archives (`.ufo`, `.hpi`, `.ccx`, `.gp3`), or installers (`.exe`) that hold one, whole or compressed as Wise installers do (`btm_lobby::originals`). Cavedog's terms let anyone pass on its untouched installers, but not their contents, so such a mod publishes only a manifest. They are the very last resort, for data parts that no source and no `parts.zip` has: a part comes from the file at its path (folded) when the digest is right. The lobby never runs them, and looks in at most 64 of them, of 64 MB each and 512 MB together.

Every request says that gzip is taken, which makes `raw.githubusercontent.com` send text at about a third of its size.

So a Lua-only mod needs no release, only a commit: `base` is `https://raw.githubusercontent.com/<owner>/<repo>/<commit>/` and the manifest sits under it. Modules and large data files can go in a GitHub release, named by `github`. GitHub lists every asset's SHA-256, so the lobby finds each part by its digest without a URL per part.

- URLs are `https://` only, redirects included (`http://` too in loopback mode, 4, for tests).
- Limits: a manifest 1 MiB, a part 64 MiB, a mod 512 MiB in all, and the sources of at most 8 publishing keys per mod: the key whose mod the player picked in the list, then those the player follows, then others at random, since anyone can publish for any digest with any date. Only files kept count towards the mod's size. Up to 3 mods are fetched at the same time, and up to 6 files of each; a file still tries its sources one after another, and one that no source has stops the rest of its mod. A body that takes over 30 minutes fails, and one that brings under 32 KiB in 30 s counts as not found at that source. Progress and cancelling work as in 6. No room can be opened or joined while mods download.
- A tag can move, an asset can be replaced and a branch moves on every push. Each makes a source lose the file, never hand over the wrong bytes.
- **When:** only after the player confirms the download prompt (7.6), never to show a list. Every source learns the player's IP address (as in 6), so nothing is fetched just to show a mod; the events (7.2, 7.3) hold what the list shows.

### 7.5 Which mods are shown

A mod's author is the key that signed its 1063 or 30778. The mod list shows only mods by authors the player follows (2.3), and the player's own, which count as followed everywhere below. It shows the latest version of each listing, and the newest version of each mod whose listing the relays don't have, or whose listing was cut off (7.3), without a README. When the relays have a listing but not the version it names, the newest version they have is shown.

Below the list, a checkbox "Show mods from authors you don't follow", off at every start and not saved. Next to it, always visible, a warning: "Anyone can publish a mod under any name, including the name of a mod you know. A mod changes the game and runs its code in it. Only install mods from people you trust."

A mod in the list or on a profile opens its own page over that one when it is pressed (`btm_lobby::lobby::readme`): its name, author and what can be done with it, its description, topics, versions and, once installed, the names of its settings, its votes (7.10), then its README and the comments (7.13). So does a mod of the host form, the single-player form or a room, over the list of its mods (7.8). All but the comments, which are asked for when the page opens, is there already, except for a mod of a game (7.8). The README is a stranger's text, so:

- What the lobby says of the mod, its author and the marker below stays above it and doesn't scroll away. The README is in a frame unlike anything else in the lobby.
- An image is never loaded, since that would show its host who reads the README. Its alternative text and a link are there instead. HTML isn't shown.
- Pressing a link, the repository's too, opens the window about links (5).
- Characters that Markdown spells out, such as `&#x202E;`, are removed too.
- A README nested over 24 deep, with over 4000 blocks and table cells or with over 200 struck out pieces is shown as it is written, since laying it out could stop or crash the lobby.

Under the author is a link to the mod's GitHub repository, with GitHub's mark, when it is published from one: `<owner>/<repo>` of the newest 1063 by this author for this digest, from the first of its `url` and `fallback`s that is in a repository (`raw.githubusercontent.com`, or `github.com/<owner>/<repo>/raw/` or `/releases/`), else from its `github` tag, else from its `base`. That is the publisher's word, as all of a 1063 is; the lobby doesn't ask GitHub.

Every mod by an author the player doesn't follow carries a warning marker and "Not from someone you follow", wherever it is shown: the mod list, a README, a profile, a room, the download prompt. The marker is a widget of its own, never part of a string from an event. An author is shown as their profile name, else their short npub, never a name from the mod's events. The one exception is a mod of the store that nobody publishes, by the word of every connected relay, and that never came through the download prompt: the player's own build. `downloaded-mods` in the config folder has the digests that did, since relays can lose a stranger's event.

**Newer versions of installed mods** (`btm_lobby::lobby::updates`): once online, with the follow list known and the store read, the lobby asks the relays who published the installed mods and then for the listing and versions of each, and again every hour. What got no answer, or for the publishers not a whole one, it asks for again after 5 minutes, then each time after twice as long. The follow list, when it couldn't be read, is asked for again in the same way. The mods page's tab shows how many have a newer version, the games page names them with a button that leads to them, and under Installed they come first, each with "Update to <version>". Above the list "Update all" gets every such version through one download prompt (7.6). The mods of a game being set up have the same button (7.8). One that comes out while the lobby runs is also a desktop notification (5), once.

- A mod counts as published by the player's own key when that published it, else by the only followed key that did, else by the only key that did, once every connected relay has told all it knows, which is asked in each round and again when a relay is back. When several strangers did, no update is shown, so nobody can announce an "update" of another's mod by publishing a copy of it. What a mod pack says of whose version it names doesn't count here.
- The listing's version counts only when it came out after the newest version in the store, each by its oldest 1063, so an author who goes back to an older one, or a relay that is behind, causes nothing.
- The answers hold no more than the mod list does. Nothing is downloaded until the player presses Update and confirms the prompt (7.6).

A room's mods (7.8) are shown whoever published them, since the host chose them. A digest is from someone the guest follows when any key the guest follows has a 1063 for it; otherwise it carries the marker. A mod in the store is named by its manifest. A digest with no 1063 the lobby can find, and not in the store, shows as "Unknown mod <short digest>": it can't be downloaded, so a guest can play it only if the store already has every file of the mod.

### 7.6 The download prompt

Every download goes through one prompt, whether it comes from Install on the mods screen or from Download mods in a room (7.8). It lists each mod to fetch with its name, version, short digest, author and the 7.5 marker, and under it every source the lobby may contact for it, in the order of 7.4:

- the manifest's `url` and each `fallback`, and each `part` URL, in full;
- `base`, in full, with "and the files under it";
- a `github` release as `<owner>/<repo>` and its tag, with "api.github.com, github.com, and GitHub's download hosts objects.githubusercontent.com and release-assets.githubusercontent.com", where a release asset's download redirects to;
- each Blossom server.

A `github.com` URL (`/raw/<commit>/` or `/releases/download/`) always redirects, so its line also names raw.githubusercontent.com and the two download hosts, and it may lead there.

Each source shows its host name first and most visibly, since the host is what learns the player's address. Mods already in the store are listed as "Already downloaded" and fetch nothing. When any mod carries the 7.5 marker, the prompt shows the 7.5 warning too.

Download fetches the listed mods, with progress per mod, and Cancel fetches nothing. The prompt is a promise: the lobby contacts only the hosts it listed. The parts aren't known until the manifest is in, so a part that none of the listed sources has fails, naming the mod and the part's short digest, and the lobby never tries another host for it. A redirect to a host the prompt didn't list for that source isn't followed: that source counts as not having the file.

### 7.7 Publishing

The guide for mod authors is [MOD_AUTHORS.md](MOD_AUTHORS.md).

"Publish mod", on the mods screen, asks for a link to the manifest on GitHub, as copied from the browser, and "Look up" fills in the rest (`btm_lobby::fetch::GithubLink`):

- **A file in a repository** (`github.com/.../blob/` or `/raw/`, or `raw.githubusercontent.com`): a branch, tag or short commit becomes the commit it names now (`GET /repos/<owner>/<repo>/commits?sha=<ref>`). A branch's name can have slashes, so up to 4 places to split the link are tried, until one has the file. `url` is the raw URL at that commit and `base` its folder. Of the repository's 30 newest releases, the one with the most of the manifest's parts by digest becomes `github`, if any has one, but before all others one that has this very manifest and a `parts.zip` (7.4); when they can't be listed the form says so and goes on without.
- **A release** (`/releases/download/<tag>/<file>`, or its page `/releases/tag/<tag>`, where the manifest is `mod.json` or else the only JSON file): `url` is the file's download URL and `github` the release. Parts are matched by digest, and those the release doesn't have are named, unless it has a `parts.zip`, which the check before publishing reads; the form can't go on until they are attached, or the player gives their folder by hand.

The mod id is the one the player last published a mod of that name under, else made from the name, with a number when another of the player's mods has it. Until a relay has answered which mods the player published, the form doesn't publish under an id it suggested. The form says what the id does (a new mod, or an update of which one), with a button to change it. The description is the manifest's `description`, which the form shows as text; a mod without one gets that of the player's last version of it, in an optional field. The player can change both, and a later look-up doesn't replace what the player typed. The look-up reads the manifest, its README and GitHub's API only, and downloads no parts.

The manifest's optional key `readme` is the path of the mod's README in its folder, such as `README.md`, with the rules of a `data` part's path. It isn't a part: it has no digest, isn't downloaded with the mod and isn't in the store, so its text can change without making another mod. The look-up and the check read it from beside the manifest: at the same commit, in `base` (by hand, without a `base`, in the folder of the manifest's URL), or for a manifest in a release, the release's file of that name, without the folders of its path. GitHub changes some characters of a file's name when it is attached, so in a release the name may have only `A-Z a-z 0-9 - _ .`, with no dot at either end. The rules for URLs and redirects are those of 7.4. A README that isn't there, isn't UTF-8, is empty or is over the limits of 7.3 stops both, and the message says which. The form says that the whole README is published and can show it as players will see it. A btm that doesn't know the key refuses the mod (3.6), and 0.2.0 doesn't.

"Enter by hand" shows every field instead: the manifest's URL, a mod id, a description, and optionally `base` (offered as the manifest URL's folder) and a GitHub release (`owner/repo` and a tag). It is the way for mods that aren't on GitHub.

Before signing, the lobby does all a player's lobby would. It fetches the manifest and checks it (7.4), finds its README and every part from the given sources alone, without Blossom, and checks every digest. It refuses a `raw.githubusercontent.com` or `github.com/.../raw/` URL whose ref isn't a 40-digit commit, since a branch breaks on the next push. Then it publishes the 1063, then the 30778 that points at it. Publishing a new manifest under a mod id the author already has is an update. When the last manifest the author published with the same mod id and `version` is another one, the form warns after the look-up, and still publishes. By hand, the manifest is first read by the check, so the warning comes with "Mod published".

**Taking a mod down.** The page of a mod that the player published has "Take down", which asks first. The lobby then publishes a newer 30778 with the same `d` that says the mod is withdrawn (7.3). It replaces the listing on the relays like any update, so it needs no relay to honour deletions. The question names the mod id, and the player's own mods have a row for each id, since the same files can be published under two. The 1063s stay, and are found by their digest as before: a room keeps the exact mods its host chose, and its guests, or a player who installs a mod pack, may still have to download them. Publishing under the same mod id lists the mod again; the form says so, and suggests such an id only when the player has no listed mod of that name. A lobby up to 0.4.4 doesn't know the tag. It passes over the listing and shows the mod's newest version without a README, as it does for one whose listing was lost.

### 7.8 Rooms

- A room's mods are `mods` and `mods_rev` of 2.1.
- The host chooses the mods in the host form and can change them in the room at any time before the start: add a mod (from those installed, or on the mods screen, which a room opens too: there each mod has an Add in place of Uninstall, one that isn't installed goes through the download prompt first, and one with a newer version than the installed has an Add for both), remove one, change the order and the settings, from each manifest's `settings` (spec 4.7). Every change adds 1 to `mods_rev` and goes out in `room` (2.2) and in the listing. A setting left at the manifest's default isn't sent.
- A mod of the host form, the single-player form or, for the host, an open room that has a newer version (by the rules of 7.5) has "Update to <version>", and above the list "Update all" does it for every such mod. Versions that aren't in the store go through one download prompt (7.6) first, and nothing changes until all of them are there. The new version takes the old one's place in the order with the settings it still takes; the lobby names those it doesn't. In a room it is one change of `mods_rev`. An older version of the mod stays in the store.
- Settings of scope `client` are each player's own: host and guest each set theirs in the room, under the shared ones, once the mod is installed. A room's `mods` never hold them, so a change isn't sent, adds nothing to `mods_rev` and asks nobody to be ready again. The lobby keeps them in `mod_settings` (1) for the next room, the host form and the single-player form. They are kept by the mod's name, so they outlast its versions; two mods of the same name share them. A kept value that the installed version doesn't take is passed over. One set to the default is kept too, as another version may have another default.
- A guest joins without having the mods. In the room it sees the mods in order, each marked "Downloaded" or "Missing"; when any is missing, Download mods opens the download prompt (7.6) for the missing ones. Before telling the host it is ready, a guest checks the settings against the manifests, as btm would, and when btm would refuse them it says what is wrong and doesn't send `mods_ready`. It says so too when its btm can't play mods or one of these (3.6), and when two of the mods replace the same btm module. Last, its btm checks the set itself (`--check-mods`), and the guest is ready only when btm takes it. The host's start button stays off for the same reasons on its own side. When btm refuses the set, the lobby reads the store again, so that a mod with a damaged file (7.1) shows as missing and can be downloaded (by a guest from the room, by the host from the mods page), and asks btm anew once it is back.
- Each mod of a room or a form has its description under it, as in the mod list: its start, and all of it under the pointer. It is the publisher's, or else the manifest's once the mod is installed.
- Pressing a mod of a room or a form opens its page (7.5), for guests too, at the very version the game plays with, whichever others are installed or newer. A room only names digests, so the lobby may know nothing else of the mod: when the page opens, or once the relays have said who published the mod, it asks for the listing, which has the README, and for the votes, unless it has them. When they can't be asked, the page says so and has "Try again". The page closes with the list below it, and when that version leaves the game.
- A guest sends `mods_ready` (2.2) when it is seated and the last file is in, and again for each `room` with a new `mods_rev` whose files it already has.
- The start check (2.4) needs every seated guest to have sent `mods_ready` for the current `mods_rev`. As with `addr`, the start button stays off, saying whose mods it is waiting for. The host can't check the claim, but btm compares the mod-set digest itself and refuses a mismatch (spec 4.11).
- Launch: the `[mods]` flags of 3.1, with the player's own `--client-setting`s.
- A computer player's seat with btm's own AI says "Computer (mod)" when a mod of the room changes how every computer plays, by its manifest: a handler of `AllowComputerPlay` or of a hook named `AI…` (btm's `specs/hooks.md`), a module that replaces `ai`, or a file `ai/default.txt`. A player who hasn't downloaded the mod yet sees "Computer".

### 7.9 Banned units

The host can ban units, in the host form and in the room until the start. Nobody can build a banned unit, computer players included, and btm greys out its build button.

btm has no option for this, so the lobby makes a mod of the list, and every btm plays it like any other mod. For each unit it has a synced `data` part at `units/<unit>.FBI`, all with the same bytes: a unit file with `Version=9`. btm leaves a unit out of the match when its file is from a later version than 3.1 (btm's specs/units.md, `LoadUnitTypes`, step 2). The mod-set digest covers the mod, so btm refuses a player who has another list or none.

- The mod is the last entry of the room's `mods`, with the units in `bans`: the base names of their files, 1 to 31 of `A-Z 0-9 _ -`, sorted, none twice. It has no settings. Last in the load order, it also bans a unit that another mod changes. (The manifest's `hides` can't do that: it only leaves out the game's own files.) A room's `mods` that break this can't be read (2.1).
- Nobody publishes or downloads this mod: each lobby writes it to its store from `bans`. So every lobby must make the same bytes; `btm_lobby::units::ban_manifest` says which, and a test holds the digest of one list. When the digest isn't the one in the room, the guest isn't ready and the room says why.
- The store keeps the 32 newest of these mods besides the room's own, and a list has at most 1000 units, so that a host can't fill a guest's disk.
- A lobby from before this ignores `bans` and shows an unknown mod it can't download, so its player is never ready.
- The picker lists the units of the player's game directory (`units\*.fbi`), each with its picture there (`unitpics\<UnitName>.pcx`, at most 512 pixels a side), but not the commanders that `gamedata\sidedata.tdf` names, since btm can't start a match without them. Units that only a mod adds aren't in it. When one of the room's mods brings its own `sidedata.tdf` and a commander it names is banned, the room says so and can't start. The list goes out once, when the host presses "Use this list". A guest sees the names from its own game files, or else the ids.
- Everything else is as for other mods: `mods_rev`, `mods_ready`, btm's check and the launch (7.8). A btm built without mods can't play a room with banned units.

Code: `btm_lobby::units` and `btm_lobby::lobby::bans`.

### 7.10 Downloads and votes: kind 30779 (addressable), signed by the player

There is no server to count, so each player says it in public. One event for each player and mod, so that nobody counts twice and what was said can be taken back:

- Tags: `["d", <the listing's address: 30778:<author's hex key>:<mod id>>]`, `["a", <the same>]`, `["t", "btm-mod"]`, and `["mark", "downloaded"]`, and `["mark", "liked"]` (thumbs up) or `["mark", "disliked"]` (thumbs down) for what holds. With both votes there is none. The content is empty. An address in any other spelling is ignored.
- The lobby changes its own by reading the newest first and keeping the other mark, and refuses when it knows of none and not every connected relay has answered, since the new event replaces the old one everywhere.
- **Downloaded** is said once a mod is fetched through the download prompt, unless `count_downloads` is off in the settings (it is on by default). The prompt says that it will be. It stays when the mod is uninstalled. It shows anyone which mods a key downloaded.
- **A vote** is said only when the player presses it on the mod's page. Each player has one per mod: the other one replaces it, and it can be taken back. An older lobby knows only `liked`, and drops a thumbs down when it changes the mark.
- **A mod pack** that is public (7.11) has votes in the same way, on its page: its address, `30780:<author's hex key>:<pack id>`, is in `d` and `a`, and the `t` is `btm-modpack`. It has no downloads. An older lobby ignores these.
- The author's own marks don't count.
- Keys cost nothing, so a total can be made up. Each count is therefore shown twice: of everyone, and of the player's circle, which is whom the player follows and whom the player's friends (2.3) follow, by their newest kind 3 (at most 1000 keys of each). The marks of the circle are asked for apart, so that a flood can't crowd them out.
- The lobby asks each relay for older marks until it has no more, at most ten times per 100 mods. It asks by name for the marks of at most 1000 players of the circle, those the player follows first.
- The mods list shows the total and, except under Installed, puts the most downloaded first. Whether a mod is listed at all, and its marker (7.5), don't depend on any count.

Code: `lobby_core::marks` and `btm_lobby::lobby::marks`.

### 7.11 Mod packs

A pack is a saved list of mods: their digests, order and settings, and the banned units (7.9). It holds no files. Saved packs are in `packs/<author's pubkey, hex>/<pack id>.json` in the config directory: `{"v":1, "name", "description", "topics", "mods", "events"}`, with `mods` as in a room (2.1). Keys the lobby doesn't know stay when it saves over a pack. The id is made from the name, with a number when another pack of the player's has it, or had it on the relays: the votes and comments on a deleted pack (7.10, 7.13) must not show on a new one.

**Private and public.** A pack is private until its author publishes it, and saving one never does. A private pack is only a file on the player's computer: no relay gets it, not even encrypted, so it isn't on the player's other computers either. Each of the player's own packs is marked "Private" or "Public", with one button for the other:

- **Make public** is publishing, below. Saving a public pack again changes only the player's copy: the pack then says "Changes not published", with a button to publish them.
- **Make private** withdraws the pack, after a question, and keeps the player's copy. The lobby publishes a newer 30780 with the same `d`, `["t", "btm-modpack"]` and the content `{"v":1, "withdrawn":1}`, with no name, topics or mods. It replaces the pack on the relays like any update, so it needs no relay to honour deletions, and a reader that finds it newest doesn't list the pack. The question says that this can't take back what others have: installed copies stay, and a relay may keep the old event. When no relay takes the new event the pack stays public. Once one has, `created_at` and `published` (below) are removed from the player's copy, which makes it private; so they are when the newest event the relays have for one of the player's own packs is a withdrawal made on another computer. Publishing it again later is an update like any other, with a `created_at` above the withdrawal's.

Private is about the pack, not about playing it: the mods of an open room are in its listing (2.1), whatever pack they came from. The pack's name and description never are.

**Saved packs.** Copies of other authors' packs are kept too, each under its author's key. The file gets two more keys, which only a copy of a published pack has: `created_at`, that of its event, and `published`, the SHA-256 of the copy's name, description, topics and mods when it was published or installed, with the client settings the copy keeps. One of the player's own packs without `created_at` is private, and one whose contents no longer have the hash in `published` has changes that aren't published.

- "Bookmark", with a ribbon, makes a private pack of the mods in the host form, the single-player form, a room (guests too), the outcome of a match, a recent match (below) or a game in the games list, whose listing has them (2.1). It opens a window with the name filled in, which is the room's title, else "Mods of" and the date. A bookmark never replaces a pack: when the player has one of that name, a number goes after it, as the window says. It needs no relay and downloads nothing. The name can be changed later, as can the description and the tags, and the id stays. When one of the player's packs has the same list, the button says "Bookmarked" instead and names it, above the mods of a form or a room only under the pointer.
- "Save as pack", above the mods of a form or a room, opens a window for the name to save them under. With the name of a pack of the player's that is there, whatever its case, the window says that this replaces its mods, and its button says "Replace pack".
- `events` is filled in on every save: the id of the 1063 (7.2) each mod was taken from, by mod digest. A mod that came from a loaded pack keeps that pack's event, or the chosen version's; any other has the 1063 of the key the player installed it from, while the lobby runs, else the one the lobby knows by the player or by the only key they follow that published it, and else none until the pack is published.
- A name with no letter or digit an id can have gives the id `pack`, with a number when it is taken. When the player installs their own published pack from another computer, and a pack here that isn't a copy of it has its id, the one here gets a new number first: nobody else knows a private pack's id.
- A pack from the single-player form keeps the client settings its mods were given there or by a pack, which only that form takes from a pack. The player's own that it goes by otherwise (7.8) aren't part of the list, so they neither get into a pack nor make two lists differ. A client setting at its default isn't named, so the player's own holds when the pack is loaded. The 16 KiB of a room's mods (2.1) don't hold for saved packs and recent matches, as they don't for single player (3.9): they are checked when a pack is loaded into the host form or a room, and when it is published. The other limits of 2.1 always hold.
- "Fork", on the page of a saved pack, copies it as a new private pack of the player's own, with its name (and a number when another of theirs has it), description, tags, mods and `events`. An update of the original doesn't reach it. The file's `forked_from` names the original by its address (`30780:<pubkey, hex>:<pack id>`). A fork of a private pack doesn't name it, since publishing the fork would give it away; it takes over the private pack's own `forked_from`, if any.
- Changing another author's pack and saving it makes a pack of the player's own. Any saved pack can be deleted from the mods screen, after a question; a public one is withdrawn first, and stays when that fails.

**Playing the same mods again.** The lobby keeps the mods of the last matches by itself, so nobody has to save a pack before playing. When btm exits after a match with mods or banned units, hosted, joined or single player, the lobby puts them in `recent_mods.json` in the config directory: `{"v":1, "recent": [{"played_at", "title", "map", "host"?, "mods", "events"}]}`, newest first, with `mods` and `events` as in a saved pack, client settings included. `host` is the host's key, left out for the player's own matches; `title` and `map` are empty for single player, where the map is picked in btm (3.9). A match that never played (2.4), or whose btm the lobby stopped, isn't kept.

- The 20 newest are kept, each list of mods once: playing one again moves it to the top. Lists are the same when their digests, order, settings and banned units are.
- "Play again with these mods", on the outcome of a room's match, opens the host form with them. After a single-player match the form is still there with its mods (5). A guest has it too, and so can host the mods of somebody else's room.
- "Play the same mods as…", next to the mods of the host form, the single-player form and, for the host, an open room, lists them without going through "Load pack". Each row shows the room's title, its host, the map, the date and the names of the mods, and the pack's name when a saved pack has the same list. One press loads the row at the versions that were played, without the choice of versions; the rest of "Loading" below holds, so it asks before it replaces mods, and missing ones go through the download prompt. The button is there only when there is a recent match.
- "Load pack" lists them too, under "Recent", for a player who wants other versions. When every mod is still in the store this needs no relay.
- A recent match drops off the list in time; a bookmark stays. Each can be removed, and so can all at once. They are never published as they are.

They come from the lobby's own copy of the room, not from its listing: a listing expires two minutes after it was last published (2.1), so relays needn't have it afterwards, and a single-player match never had one.

Only the mods come back. The map, seats and btm build are the form's own, and btm checks the mods against that build as always (7.8).

**Published: kind 30780 (addressable), signed by the pack's author.**

- Tags: `["d", <pack id, as a mod id in 7.3>]`, `["t", "btm-modpack"]`, `["name", <at most 64 characters>]`, at most three topics as in 7.2 (`["t", "btm-mod:<topic>"]`, from the same fixed list), which the lobby shows as the pack's tags, and one `["e", <the id of a 1063>]` for each mod but the banned units. A fork also has `["a", <the address of the pack it was copied from>]`.
- Content: `{"v":1, "description", "mods"}`. The description is cleaned and cut as in 7.2. The mods' client settings are left out. Which event is the newest is settled first, by `created_at` alone; then a withdrawn pack isn't listed, and neither is one whose content is over 32 KiB or whose `mods` can't be read. An older event never takes the place of either.
- An `e` belongs to the mod whose digest is that event's `x`; one that matches no mod of the pack is ignored. It names the publisher the pack's author took the mod from, so events by others for the same digest can't crowd it out. When no relay has it, the mod is looked for by its digest, as in a room.
- The newest across all relays counts, and an older version of a pack is lost once relays replace it. Nothing breaks: a room names mods, never a pack, and a player who installed the older one has a copy.

**Tags.** The pack's author ticks up to three, when saving or publishing it. They are the author's own choice, never worked out from the mods: a pack with one sound mod in it isn't a sound pack. An update starts with the last version's ticked.

**Publishing.** Every mod but the banned units must have a 1063 on the relays; the form names those that don't. The one in the pack's `events` is used when a relay has it, so that a mirror doesn't take the place of the mod's author. Otherwise, when several keys have published the digest, the player's own is taken, then that of the only key the player follows among them; else the form asks which. Then btm must take the set (`--check-mods`), so every mod must be in the store. Publishing under a pack id the author already has is an update and replaces the published pack, so the rules for mod ids (7.7) hold: the form says whether it is a new pack or an update of which one, a suggested id that another published pack has gets a number, and until a relay has answered which packs the player published, the form doesn't publish under an id it suggested. When a mod of the player's own pack has a newer version, the pack says so; it changes only when the player saves it again.

**Browsing and installing.** The mods screen lists packs apart from mods, by the rule of 7.5, with the same checkbox and warning. The player's own packs are always listed, private ones included. Each row shows the pack's tags, and the filters are those of the mods (7.1), with one more for the player's own: all, installed, mine, and the topics of the packs listed; and a search in names and descriptions. Following a pack's author says nothing about its mods: each keeps its own marker, and the pack's row says how many have it. Mod names come from the mods' own events or manifests, never from the pack. Install saves a copy, then opens the download prompt (7.6) once for all the mods that are missing. A newer version of an installed pack shows as "Update", never applied by itself. For one of the player's own, published from another computer, the pack here isn't published over it until it is updated; changes here that weren't published are then kept as a private pack. The lobby looks up the names of at most 1000 mods of the packs listed, those of the player's packs and of followed authors' first, and of the others when a pack is opened. Uninstalling a mod deletes its other versions too (7.1), so the question names every saved pack that has any of the digests it would delete, and says how many recent matches do.

**Forks.** A pack's page says what it was forked from, and lists its forks: the packs whose newest event has its address in an `a` tag, asked of the relays when the page opens. They are listed by the rule of the mods screen, so those of strangers only with its checkbox. After finding them by that tag the lobby asks for each fork by its own address, as a withdrawal has no `a` and a relay that missed it would bring the fork back. The tag is the fork's author's word, and the page says so; the original's author has no part in it. The page of a private pack has no such list.

**Votes and comments.** A public pack's page has both, as a mod's has (7.10, 7.13). They belong to the author and pack id, so a fork starts without any.

**Loading.** "Load pack", in the host form, the single-player form and for the host of an open room, shows the pack's mods and which version of each to play:

- **Pack's version**, the default: the digest in the pack.
- **Latest**: the one the mod's listing (7.3) points at.
- **Any other version** that key published for the same listing, newest first, older than the pack's included.

"Use pack's versions" and "Use latest versions" set them all at once, and each can then be changed alone. A version other than the pack's is marked, since the pack's author may never have tried it with the rest.

- Versions come only from the key whose 1063 the pack names, through that event's `a`. Another key's listing never counts, whatever its name. A mod with no listing, or whose 1063 no relay has, offers only the pack's version. When no relay answers, the screen says that newer versions can't be looked up, and the pack's can still be loaded.
- When the form or room has mods or banned units already, the player picks "Add", the default, or "Replace", which drops them all. Chosen versions that aren't in the store go through the download prompt first; cancelling it changes nothing. In a room it is one change of `mods_rev`.
- The pack's settings go to the chosen version. One that version's manifest doesn't have, or whose value it doesn't allow, is left at its default, and the lobby names it. This is known only once the manifest is in the store, so it is said after the download.
- Until the last missing mod is in, nothing changes; closing the form drops the list with its prompt. The single-player form has no banned units, so there the pack's are left out, and the lobby says so.
- The mods' client settings are used in the single-player form, where the player's own (7.8) stand in for those the pack doesn't name. The host form and a room drop them, without a word, and keep to the player's own.
- Two entries of one pack that come to the same digest can't be loaded; the screen names them.
- btm checks the result as it does any room's mods (7.8). When it refuses, the room shows why and the host can load again with other versions.
- "Latest" is looked up once, when the pack is loaded. The room then has fixed digests, so an author who publishes during it changes nothing, and every player has the same mods. The pack isn't changed either; a bookmark, or "Save as pack", keeps the chosen versions.

**Several packs.** The player can tick several packs in "Load pack", which are loaded in the order they were ticked (the screen numbers them), or add one after another. Both give the same list:

- The mods already there come first, in their order, then each pack's new ones in its order. The player can change the order afterwards, as with any mods (7.8), and the lobby shows which of them are in each other's way (7.12).
- A mod is there once. When a pack brings one that is there already, at the same digest or as another version of the same listing (the `a` of the 1063 its `events` name), it keeps its place, version and settings. The screen names each whose version or settings differ, with both, and the player can take the pack's instead. Two mods without a common listing count as different mods, even under one name.
- The banned units are those of all the packs together, as one list, last in the load order (7.9).
- The result must keep the limits of a room's mods (2.1, 7.9), but for the 16 KiB in the single-player form. When it doesn't, nothing is loaded and the screen says which limit it breaks.
- The missing mods of all the packs go through one download prompt, and in a room it is all one change of `mods_rev`. btm checks the whole set: packs that work alone may not work together, for example when two mods replace the same btm module, and the room then says why (7.8).

The result is a plain list, which doesn't remember its packs: a pack can't be taken out again as one, only its mods. A bookmark of it is one new pack. "Play the same mods as…" always replaces, since adding wouldn't give the same mods.

Rooms (7.8) don't know about packs: guests see and download the room's mods as before, so an older lobby can join.

Code: `lobby_core::packs` (the events), `btm_lobby::packs` (the files) and `btm_lobby::lobby::packs` (the state).

### 7.12 Conflicts

Under the mods of the host form and of a room, the lobby says which get in each other's way, from their manifests alone (`btm_lobby::conflicts`). It never refuses a list, which is btm's to do.

- Both replace the same btm module: btm refuses them.
- Two mods of one name: most likely two versions of one.
- Files at the same path (folded, spec 4.4) with other content: the later mod's is used. It says how many of the earlier mod's files are lost, and when only unsynced ones are involved, that only what a player sees and hears changes. When the earlier mod loses at least half of its files, and the later one would lose a smaller share the other way round, "Fix order" puts the earlier one right after it.

### 7.13 Comments: kind 1111 (NIP-22), signed by the player

Players comment on a mod, through all its versions, at the end of its page (7.5), reply to comments and vote on them. A public mod pack (7.11) has comments in the same way: below, its address stands for the listing's, 30780 for 30778 and "PA" ("Pack Author") for "MA". A private pack has none, as nobody else knows of it; when a pack is made private, what was said of it stays on the relays and shows again once it is public.

- Tags: `["A", <the listing's address, as in 7.10>]`, `["K", "30778"]`, `["P", <the mod's author>]`, then what it is to. A comment on the mod has the same as `a`, `k` and `p`; a reply has `["e", <the comment's id>]`, `["k", "1111"]`, `["p", <who wrote that>]`. The content is plain text. The lobby leaves out NIP-22's `e` tag with the id of the listing's event, which changes with each version.
- A comment is shown as one paragraph: line ends and runs of spaces become one space, hidden characters go (2), and it is cut to 1000 characters. Links are plain text. Who wrote it stands above it as elsewhere, by profile name, else short npub, with the friend or following marker as a widget of its own, and "MA" when it is the mod's author, which says "Mod Author" under the pointer. One dated over 300 s ahead is dropped.
- Replies are one step further in than the comment on the mod that they come from, the oldest first; one to another reply names who that was by. The first 3 are shown until the player asks for all. When what they are below was deleted or isn't found, they stay, below a line that says so.
- At most 300 are read, replies included, and up to 100 more that those reply to. Those by the player, the mod's author and the player's circle (7.10; at most 1000 keys, those the player follows first) are asked for by name, and a comment they wrote or replied to is shown first, so that a flood by strangers can't crowd them out; the newest come first in each group.
- Comments by players who never opened the lobby (2.8) are left out, and out of the count. "Show hidden comments" at the end lists them there, the newest first, below a warning that they are likely spam. One that somebody else replied to stays, with its mark.
- **A vote** on a comment is a kind 30779 event like the one of 7.10, one for each player and comment: `["d", <the comment's id>]`, `["e", <the same>]`, and `["mark", "liked"]` or `["mark", "disliked"]`, or neither once it is taken back. The author's own doesn't count. The number is of everyone, with that of the player's circle after it when there is one. Votes don't change the order.
- A player can delete their own comments, after a question: a deletion request (NIP-09, kind 5). The lobby also asks for the requests about the comments it read, and leaves out those their own author took back, since a relay can have missed the request. Nobody else can delete a comment, the mod's author included.
- They are asked for each time the page opens, and when it turns out whom the player's friends follow; there is no subscription. They show at once. What they reply to, the deletions and the votes are asked for after that, so that a slow relay doesn't hold them up. When not every relay answered in full, the answer is added to what the page had.

Code: `lobby_core::comments` and `btm_lobby::lobby::comments`.

### 7.14 Maps from mods

A match mod can bring maps, as `data` parts at `maps/<name>.ota` and `.tnt`, and can hide the game's own. btm's host takes its maps from the game directory with the mods over it, so the map picker does too (`btm_lobby::maps::scan_with`).

- The list is read again when the mods of the room or the host form that change maps are others, in another order, or have been downloaded. Meanwhile the game's own maps are shown. Of two mods with a file at one path the later one's is used.
- The picker groups the maps by where they come from: each mod, then Total Annihilation, The Core Contingency and Battle Tactics (told by the names of their archives), then any other archive with several maps by its file name, and last the single maps the player added. Its search finds maps by those names too.
- A room can't start on a map that is in neither the host's game nor its mods, such as when the map's mod was removed, nor while the maps are being read, since a mod may hide the one chosen.
- A mod is a stranger's: its name and its maps' texts are cleaned and cut, pictures are at most 256 pixels a side, and one list keeps at most 128 MiB of them.
- A guest who hasn't downloaded the mods yet sees the map's name and that it doesn't have it.

### 7.15 AIs from mods

A mod can offer AIs beside btm's own ([ozgb/btm#515](https://github.com/ozgb/btm/issues/515)): 1 to 16 in its manifest's `computers`, each with a `name` (1 to 32 of `a-z 0-9 _ -`, different in the mod) and a `title` (1 to 64 bytes from 0x20 to 0x7e). Such a mod has a handler of the hook `ComputerTurn`, and only such a mod has one; the lobby refuses a manifest that breaks this, as btm does. The host picks the AI of each computer player.

- A computer's seat has a list with "Computer", btm's own, and every AI of the room's mods by its title. Only the host has it, until the start, and only when a mod of the room offers an AI and the room's btm has `computers` in the `keys` of `--mod-interfaces` (3.6). A new computer starts with btm's own.
- The choice is the seat's `computer` (2.1). It names the mod by its digest, so another load order or other settings don't change it. When the mod leaves the room, the seat goes back to btm's own AI. When another version takes the mod's place, by the same author under the same mod id, the seat keeps its AI if that version has one of the same name.
- An AI can also have a `color`, six hex digits, and its seat starts with that colour when the host picks it. The host can change it like any computer's. The colour goes with the AI, unless the host has given the seat another. A seat keeps the colour it has when another player has the AI's, and with a btm that shows only the game's own colours (3.1).
- An AI's `player`, 1 to 20 bytes from 0x20 to 0x7e with no space at its ends, is the name its players have in the match. btm gives it to them; the lobby only checks it. `--mod-interfaces` has `computers.player` and `computers.color` in its `keys` when btm takes the two, and an older btm refuses a mod that uses one.
- A choice of AI doesn't ask the guests to ready up again (2.4), like other changes of the computers.
- Everyone else sees the title on the seat, or the name until they have the mod, with "computer" beside it as a widget of its own, since a mod can title its AI like a player. The title loses its spaces at both ends, and one with nothing else gives way to the name. AIs of the room with the same title, in upper or lower case, and one titled like btm's own, have the mod and the name after it: `Hard (Raider: hard)`. While two labels are still the same, they also get the mod's version, `Hard (Raider 1.2: hard)`, and then the start of its digest, `Hard (0123456789ab Raider 1.2: hard)`, so that no two AIs of a room look alike. An AI whose mod a guest doesn't have is told apart from the others there in the same way.
- A btm that doesn't know `computers` refuses the mod itself, so the room can't start and says why, as for any mod its btm can't play (7.8). The seat isn't reset for that. Taking the mod out does it.
- btm writes a line of the match text for each such computer, and `--check-mods` counts only the lines of the mods. So the lobby counts both, and the lines of the match options (2.1), as btm writes them, and the start is refused when they take more than the 4096 bytes a match between people may have. The rest of the text (map, seats, names, colours) isn't counted, here or by `--check-mods`, so a room just under the limit can still pass and have the host's btm end at the launch.
- Launch: `--computers` of 3.1. The place of each mod is counted in the very list that `--mod-set` gets, with the banned units (7.9) last. A guest's btm gets the choice from the host's.

Code: `btm_lobby::lobby::computers`.

### 7.16 Later

Counting the games played with a mod ([#43](https://github.com/ozgb/btm-lobby/issues/43)); a pack's name in the room; taking a loaded pack out again as one; a guest suggesting a pack or recent mods to the host; a README for packs; the player's private packs on all their computers (encrypted to their own key); sharing a pack by link without listing it; choosing another version than the newest of a mod already in a room; client mods (`--client-mod`, spec 4.16) and the host's `client_mod_policy`; sending a missing file between seated players over the room's connection; dependencies between mods; uploading to Blossom from the lobby; removing files no mod the player keeps uses.

## 8. Installing and updating the lobby

Linux and Windows: on macOS the lobby offers neither. Code: `btm_lobby::install` and `btm_lobby::lobby::install`; the download is that of 6 (`btm_lobby::builds`).

- **Installing:** the games page has an Install button while the running copy isn't the installed one. On Linux it copies the running program to `$XDG_DATA_HOME/btm-lobby/app/btm-lobby`, links it as `~/.local/bin/btm-lobby` (`$XDG_BIN_HOME` when set), and writes the menu entry `$XDG_DATA_HOME/applications/btm-lobby.desktop` and the icon `$XDG_DATA_HOME/icons/hicolor/scalable/apps/btm-lobby.svg`. Afterwards the player can go on in the installed copy with one press.
- **Installing on Windows:** the program goes to `%LOCALAPPDATA%\Programs\btm-lobby\btm-lobby.exe`, with a shortcut to it, `btm-lobby.lnk`, in the player's Start menu (the folder Windows gives for its programs, by default `%APPDATA%\Microsoft\Windows\Start Menu\Programs`). There is no command and no icon file: the icon is in the program (`assets/btm-lobby.ico`, embedded by `build.rs`). It is for this player only, needs no administrator, and writes nothing to the registry, so Windows doesn't list the lobby among the installed apps. `BTM_LOBBY_INSTALL_DIR` puts both in that folder instead, for tests.
- **Files of others:** the menu entry and the icon carry the text "Written by btm-lobby", and the link and the shortcut point at the program. Anything else at those places is left as it is, and the lobby says so. One of them that can't be written doesn't stop the rest. An installed copy is replaced only after the button has said which version it is, and never by an older release.
- **PATH:** when the link's folder isn't on `PATH`, the lobby shows the line to add to `~/.profile`. It never edits a shell's files.
- **Which copy is updated:** only the installed one, and only when it is a final release (`0.2.1`; not `0.2.1-dev` or `0.3.0-rc.1`).
- **When GitHub is asked:** once at each start of such a copy, unless `check_updates` is off, and when the player presses "Check now" in the settings; never on a timer. `GET https://api.github.com/repos/ozgb/btm-lobby/releases?per_page=100`, unauthenticated. A check at the start that fails shows only in the settings.
- **What is offered:** the highest `v<major>.<minor>.<patch>` above the running version that isn't a draft or a prerelease and has this platform's archive with a `sha256:` digest.
- **Updating:** nothing is downloaded or replaced until the player presses Update. The archive is downloaded, checked and unpacked as in 6, next to the installed program. The new program must then run and answer `--version` with the release's version, so one that can't start on this computer (an older glibc, say) is refused. If the installed program is by now that release or a newer one, as when a second lobby updated it, it stays. Otherwise a rename replaces it in one step. Until that rename the old version is untouched, whatever fails, and Cancel still works. Windows doesn't let a running program be replaced, only renamed: there the old one is first renamed to `btm-lobby.old-<process>-<n>.exe` in the same folder, and gets its name back if the new one can't take it. Each start of a lobby deletes the ones that no longer run, and puts the newest back if an update was cut off and left no program in its place.
- **Restarting:** Restart sends the relay messages still waiting (for at most 5 s), then replaces the process with the installed program; on Windows it starts the installed program and ends itself. It is off while the player is in a room, btm runs, btm or mods download, or a mod is being published. An update and a download of btm are independent: both can run at once, and cancelling one leaves the other.
