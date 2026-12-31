# Publishing a mod

This guide takes a mod that works on your computer and makes it one that other players can find and download in btm-lobby. To make the mod itself, start with [Making mods](https://github.com/ozgb/btm/blob/main/docs/modding.md) in btm's docs. You need btm 0.2.0 or later.

btm-lobby doesn't host files. You put the mod on the web, for example in a GitHub repository, and the lobby publishes a signed note that says where it is.

## 1. Lay out the folder

Keep each mod in its own folder, with the manifest and every file it names:

```
my-mod/
  mod.json
  README.md             optional: its "readme"
  main.lua              a lua, shader or module part: its "name"
  units/ARMCOM.FBI      a data part: its "path"
```

- Give each file exactly the name or path in the manifest, with the same upper and lower case. Windows doesn't mind a difference, but web servers do.
- Set `name` and `version` to what players should see. Change `version` for every release.
- Say what the mod does in `description`, in one line of up to 500 characters. **btm 0.2.0 refuses a mod with this key**; later versions take it. To support 0.2.0, leave it out and type the description when you publish.
- Explain the mod in a README, in Markdown, and name it in `mod.json`: `"readme": "README.md"`. The path is relative to `mod.json`. The lobby publishes the whole text, up to 32 KiB, and players read it in the lobby. It has no digest, so you can correct it later without a new version (step 6). The lobby shows no images and no HTML, and opens only full `https://` or `http://` links. **btm 0.2.0 refuses a mod with this key**, as with `description`. To support 0.2.0, leave it out; the mod then has no README in the lobby.
- List in `requires` the btm interfaces you use, such as `{"hooks": 1, "lua": 1}`. A btm without them then says what is missing.
- A mod with shaders needs btm 0.5.0, and `"shaders": 1` in `requires`. They run only for players who turned on **GPU renderer** and **Mod shaders** in btm's settings, so say so in the description.
- A mod can offer AIs for computer players. List them in `computers`, 1 to 16 of them, and handle the hook `ComputerTurn`; btm refuses a mod that has only one of the two. The host then picks one for each computer player in the room, so AIs of several mods can play in one match:

  ```json
  "computers": [
    {"name": "easy", "title": "Raider (Easy)"},
    {"name": "hard", "title": "Raider (Hard)"}
  ]
  ```

  `title` is what players see: 1 to 64 plain ASCII characters, and short ones fit the list better. `name` is 1 to 32 of `a-z`, `0-9`, `_` and `-`. Keep an AI's `name` the same in every version: a room that updates your mod then keeps the AI the host chose. This needs a btm that knows `computers` ([ozgb/btm#515](https://github.com/ozgb/btm/issues/515)); earlier ones refuse the mod. A mod that takes over every computer player with `AllowComputerPlay` still works, but can't be picked for one of them.
- Include only files you may share. Don't include the game's own files.

## 2. Keep git from changing your files

Every file is known by its digest, the SHA-256 of its exact bytes. Git on Windows can change line endings, and then the digest no longer matches. Put this in `.gitattributes` at the top of the repository before you add the mod:

```
* -text
```

Don't use Git LFS for the mod's files: the raw link of such a file gives a pointer, not the file. Put large files in a release instead (step 4).

## 3. Fill in the digests and test

`mod_store.py` is in btm's source ("Source code" on [its release page](https://github.com/ozgb/btm/releases)). Run it in that folder with Python 3. It writes the digests into `mod.json`, copies the mod to your mod store and prints the mod's digest:

```sh
python3 -I tools/mod_store.py --fix ~/.local/share/btm/store path/to/my-mod
```

The store's path here is for Linux; btm's modding guide has [the others](https://github.com/ozgb/btm/blob/main/docs/modding.md#5-put-it-in-the-mod-store).

Then ask btm whether it takes the mod:

```sh
./btm-playtest --check-mods --mod-set DIGEST
```

Do this even though the lobby checks the mod again when you publish. The lobby checks the manifest and the files, but not whether btm has the hooks and options you ask for, or whether your modules load.

Last, play it. The mod is in your store, so you can add it to a room in the lobby before it is published. Other players can't download it yet.

Run `mod_store.py --fix` again after every change to any file. **Changing anything, even a space in `mod.json`, makes a different mod with a different digest.**

## 4. Put it on the web

Links must be `https://` and must keep giving the same bytes for as long as people play that version.

### In a GitHub repository

This is enough for scripts and small files. Commit the folder and push it. The repository must be public. Then open `mod.json` on GitHub and copy the address:

```
https://github.com/OWNER/REPO/blob/main/my-mod/mod.json
```

The lobby publishes the commit the branch is at when you look the link up, so later pushes don't change what players get.

### In a GitHub release

Use this for modules and large files. Attach the parts to a release. The lobby finds each one by its digest, so their file names don't matter. `mod.json` can stay in the repository, as above, or be attached too; then copy its link from the release:

```
https://github.com/OWNER/REPO/releases/download/TAG/mod.json
```

If `mod.json` is attached and names a README, attach that too, under the same file name. A release has no folders, so `docs/README.md` is attached as `README.md`. Use only `A-Z`, `a-z`, `0-9`, `-`, `_` and `.` in its name: GitHub changes other characters, such as spaces, and the lobby then can't find it.

You can use both: the lobby looks for each part in the release first, then in the folder.

### Faster downloads

A mod with many files, or with large ones, downloads much faster from one compressed file. Zip the mod's folder as `parts.zip` and attach it to the release together with `mod.json`, then copy the link of either `mod.json`:

```
cd my-mod
zip -r parts.zip . -x '.git/*' parts.zip
```

The name must be `parts.zip`. Keep the files in the repository or the release as well: lobbies up to 0.3.1 don't know about `parts.zip`, and a player who is missing only a few files gets those one by one.

### Maps you may only pass on unchanged

Some maps, such as Cavedog's bonus maps, may be shared only as the file they came in. Attach those files to the release as they are (`.exe` installers, `.ufo`, `.hpi`, `.ccx` or `.gp3`), with `mod.json` and any notice their terms ask for, and don't attach or commit the unpacked maps. Each player's lobby takes the maps out of the originals. Lobbies up to 0.4.0 can't, so say in the description that a later one is needed.

### Limits

| What | At most |
| --- | --- |
| The manifest | 1 MiB |
| One part | 64 MiB |
| The whole mod | 512 MiB |
| The README | 32 KiB of UTF-8 text, and 60 KiB when every line end, `"` and `\` counts twice |

## 5. Publish

In btm-lobby, open **Mods** and press **Publish a mod**. Paste the link from step 4 and press **Look up**. The lobby reads the manifest, finds the files and fills in the rest:

- **Mod id**: made from the mod's name, or the one you published it under before. It stays the same for every version.
- **Description**: the `description` in `mod.json`. Without one there, the last version's; you can also type one, or leave it empty.
- **README**: the file that `readme` in `mod.json` names, from the same commit or release. **Preview** shows it as players will see it.
- **Tags**: tick up to three of Units, Gameplay, Maps, Interface, Graphics, Sound and Conversion. Players can show only the mods with one of them. The last version's are ticked already.

Change the id or the description if you like, then press **Check and publish**. If a file isn't in the release you linked, the form names it.

### By hand

For a mod that isn't on GitHub, or whose files are somewhere else, press **Enter by hand**:

| Field | What to enter |
| --- | --- |
| URL of the manifest | Where `mod.json` itself is. For a file in a GitHub repository: `https://raw.githubusercontent.com/OWNER/REPO/COMMIT/my-mod/mod.json`, where `COMMIT` is all 40 digits that `git rev-parse HEAD` prints |
| Mod id | A short name that stays the same for every version, such as `my-mod`: 1 to 64 of `a-z`, `0-9`, `_` and `-` |
| Description | What the mod does, in up to 500 characters |
| Folder of the mod's files | Filled in from the manifest's URL. Clear it when every part is in a release |
| GitHub release, and its tag | `OWNER/REPO` and the tag, when parts are in a release. Otherwise leave both empty |

A README that `mod.json` names is read from the folder of the mod's files, or without one from the folder of the manifest's URL.

### What happens then

**Check and publish** first downloads the whole mod from those places, as a player would, and checks every digest. If anything is wrong it says so and publishes nothing.

A mod published from GitHub has a link to its repository at the top of its page. It comes from the addresses you publish, so there is nothing to fill in.

The mod is published under your lobby identity. Players see mods by people they follow; others have to tick "Show mods from authors you don't follow", and see a warning. So tell players your npub. Keep a backup of `identity.nsec` from the lobby's settings folder (`~/.config/btm-lobby` on Linux) and never share it: without it you can't update your mods.

## 6. Update

1. Make the change and raise `version`.
2. Run `mod_store.py --fix` and test again.
3. Push a new commit, or make a new release with a new tag.
4. Look up the new link and publish. The form says "This updates your mod"; if it doesn't, for example because you changed the mod's name, enter **the same mod id** as before. If it warns that the version is already published, you forgot to raise `version`.

Players who have the mod then see "Update to" the new version. Nothing updates by itself, and a room keeps the exact version its host chose. So leave old versions where they are: don't delete the repository, rewrite its history or replace a release's files, apart from the README.

### Take it down

Open your mod's page in the lobby and press **Take down**. After a question it is gone from every player's list of mods, and nobody is offered an update to it.

It can't take back what others have. Players who installed the mod keep it, and a game or a mod pack that uses it still works, also for a player who has to download it first, for as long as the files are where you published them. Lobbies up to 0.4.4 still list the mod. To bring it back, publish it again with the same mod id.

If you gave your mod a new name and published it under a new mod id, both are listed: take the old one down.

### Votes and comments

Players can give your mod a thumbs up or a thumbs down, and comment on it at the end of its page. Players can also reply to a comment and vote on it. You can answer there too: "MA", for mod author, stands next to your name. A public mod pack has the same on its page, with "PA". All of it is public, belongs to the mod through all its versions, and can only be taken back by whoever made it.

### Correct the README

You don't need a new version for this, as long as `mod.json` stays exactly as it is:

1. Change the README and push it, or replace it in the release.
2. Look up the link again and publish. The form says "Updates your mod". If your link names a commit instead of a branch, copy the new one.

Players see the new text the next time their lobby lists mods. The mod keeps its digest, so nobody has to download it again.

## If publishing fails

- **A digest doesn't match, or a part isn't found**: run `mod_store.py --fix`, then commit and push again. If it still fails, look at `.gitattributes` (step 2), upper and lower case in file names, and whether you looked the link up again after the push.
- **The release has no file with the digest of a part**: attach the exact file that `mod_store.py --fix` read, and look up again.
- **Can't find the link's branch, tag or commit**: check that the repository is public. GitHub also answers only 60 questions an hour from one address; the message then says HTTP 403 or 429, so try again later.
- **The URL must name a commit by its 40 digits**: a URL entered by hand has a branch or a tag. Use the link instead, or the output of `git rev-parse HEAD`.
- **A key or path in the manifest is refused**: the message names it. The rules are in [mods.md](https://github.com/ozgb/btm/blob/main/specs/mods.md), section 2.
- **Its README can't be published**: the message says why. Check that the file is where `readme` says, with the same upper and lower case, and pushed or attached; that it is saved as UTF-8; and that it is within the limits of step 4.
- **Not connected to a relay**: check the relays in the lobby's settings.
