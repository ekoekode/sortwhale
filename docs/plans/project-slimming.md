# Plan: slim Final Cut and Logic projects

Built, tested only on made-up libraries.

## How it works
- Index task **Mark project render files** (Suggestions) marks what the apps can make again as suggested deletes. Review them under Deletes (reason "Project render and proxy files"), then confirm.
- Apply does every delete first, so a project with deletes inside still moves as one rename. Undo puts the project back, then its files.

## What the reference project does
[channelramble/fcp-storage-manager](https://github.com/channelramble/fcp-storage-manager) (MIT):
- It never edits a library database. It removes whole folders and leaves `CurrentVersion.flexolibrary`, `CurrentVersion.fcpevent` and `Settings.plist` alone.
- An event is a folder holding `CurrentVersion.fcpevent`. Its `Render Files`, `Transcoded Media` and `Analysis Files` are what it calls safe to remove. `Original Media` is footage.
- It reads the databases (from a temporary copy) only to export one project with its media. We do not need that.
- It has nothing for Logic.

So no database code is needed. This is a set of strict path rules.

## What may be removed

### Final Cut (inside `.fcpbundle`)
Only folders directly inside an event or project folder (one holding `CurrentVersion.fcpevent`).

| Item | Default | Condition |
|---|---|---|
| `Render Files` | on | |
| `Analysis Files` | on | |
| `Transcoded Media/Proxy Media` | on | every file has its original (below) |
| `Transcoded Media/High Quality Media` (optimized) | on | every file has its original (below) |
| `*.fcpcache` folders outside the library | on | |

**The original check.** Optimized or proxy media can be the only copy left when the original is gone. A transcoded file may go only if `Original Media` in the same event has a file with the same base name, and, if that is a link, its target is a file the index can see. Links to a path on a Mac drive cannot be checked from a server, so they count as missing. A file that fails stays, and is listed.

### Logic (inside `.logicx`, or a Logic project folder)
| Item | Default | Why |
|---|---|---|
| `Freeze Files` | **off** (Index > Rules) | Logic can render them again only if the plug-ins used are still installed. For an old project the freeze file may be the last way to hear that track. |
| `Undo Data` | never | Only undo history, but not confirmed safe. |
| Everything else (`Audio Files`, `Samples`, bounces, `Project File Backups`, `ProjectData`) | never | Work that cannot be remade. |

Logic has no proxy or optimized media, so there is much less to gain than with Final Cut.

Anything not named in these tables is left alone.

A Final Cut library that looks open (`-wal` or `-journal` beside a database) is not slimmed or moved.
Not tried on a real library. Logic has no such sign, so close projects before applying.

## Not built
- A suggested folder for loose projects (`Projects/Final Cut/<year>/`, `Projects/Logic/<year>/`). Projects move only if you or another rule moves them.
- A list before marking of what was held back for a missing original.

## Needed before real use
- Try one copy each of a real Final Cut library and Logic project: slim, open, play, regenerate.
- Applying on a server needs the share mounted writable and `--allow-moves`.
