# Publishing a mod

This guide takes a mod that works on your computer and makes it one that other players can find and download in btm-lobby. To make the mod itself, start with [Making a mod](https://github.com/ozgb/btm/blob/v0.2.0/USER_GUIDE.md#making-a-mod) in btm's user guide. You need btm 0.2.0 or later.

btm-lobby doesn't host files. You put the mod on the web, for example in a GitHub repository, and the lobby publishes a signed note that says where it is.

## 1. Lay out the folder

Keep each mod in its own folder, with the manifest and every file it names:

```
my-mod/
  mod.json
  main.lua              a lua or module part: its "name"
  units/ARMCOM.FBI      a data part: its "path"
```

- Give each file exactly the name or path in the manifest, with the same upper and lower case. Windows doesn't mind a difference, but web servers do.
- Set `name` and `version` to what players should see. Change `version` for every release.
- List in `requires` the btm interfaces you use, such as `{"hooks": 1, "lua": 1}`. A btm without them then says what is missing.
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

The store's path here is for Linux; the user guide has [the others](https://github.com/ozgb/btm/blob/v0.2.0/USER_GUIDE.md#the-mod-store).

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

This is enough for scripts and small files. Commit the folder, push it, and copy the full commit:

```sh
git rev-parse HEAD
```

The manifest's URL is then:

```
https://raw.githubusercontent.com/OWNER/REPO/COMMIT/my-mod/mod.json
```

`COMMIT` must be all 40 digits. The lobby refuses a branch or a tag here, since both can move. The repository must be public.

### In a GitHub release

Use this for modules and large files. Attach the parts to a release. The lobby finds each one by its digest, so their file names don't matter. `mod.json` can stay in the repository, as above, or be attached too; its URL is then:

```
https://github.com/OWNER/REPO/releases/download/TAG/mod.json
```

You can use both: the lobby looks for each part in the release first, then in the folder.

### Limits

| What | At most |
| --- | --- |
| The manifest | 1 MiB |
| One part | 64 MiB |
| The whole mod | 512 MiB |

## 5. Publish

In btm-lobby, open **Mods** and press **Publish mod**.

| Field | What to enter |
| --- | --- |
| URL of the manifest | The URL from step 4 |
| Mod id | A short name that stays the same for every version, such as `my-mod`: 1 to 64 of `a-z`, `0-9`, `_` and `-` |
| Description | What the mod does, in up to 500 characters |
| Folder of the mod's files | Filled in from the manifest's URL. Clear it when every part is in a release |
| GitHub release, and its tag | `OWNER/REPO` and the tag, when parts are in a release. Otherwise leave both empty |

**Check and publish** first downloads the whole mod from those places, as a player would, and checks every digest. If anything is wrong it says so and publishes nothing.

The mod is published under your lobby identity. Players see mods by people they follow; others have to tick "Show mods from authors you don't follow", and see a warning. So tell players your npub. Keep a backup of `identity.nsec` from the lobby's settings folder (`~/.config/btm-lobby` on Linux) and never share it: without it you can't update your mods.

## 6. Update

1. Make the change and raise `version`.
2. Run `mod_store.py --fix` and test again.
3. Push a new commit, or make a new release with a new tag.
4. Publish with the new URL and **the same mod id**.

Players who have the mod then see "Update to" the new version. Nothing updates by itself, and a room keeps the exact version its host chose. So leave old versions where they are: don't delete the repository, rewrite its history or replace a release's files.

The lobby can't withdraw a published mod.

## If publishing fails

- **A digest doesn't match, or a part isn't found**: run `mod_store.py --fix`, then commit and push again. If it still fails, look at `.gitattributes` (step 2), upper and lower case in file names, and whether you gave the URL of the new commit.
- **The URL must name a commit by its 40 digits**: the URL has a branch or a tag. Use the output of `git rev-parse HEAD`.
- **A key or path in the manifest is refused**: the message names it. The rules are in [mods.md](https://github.com/ozgb/btm/blob/v0.2.0/specs/mods.md), section 2.
- **Not connected to a relay**: check the relays in the lobby's settings.
