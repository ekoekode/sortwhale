# Plan: one Tools page, built on the tree and the sunburst

Status: proposal, nothing built.

## Starting point
- The Files page already has a Tools menu with seven jobs (`src/tools.rs`, `web/home.js`):
  Duplicates, Junk files, Project cleanup, Leftovers, Media, Projects, Suggested moves.
  This plan reorganizes those; their rules stay.
- The Files page reads every file under the open folder on each open, and totals three sides
  (`side_list` in `src/home.rs`). That will not hold up at millions of files.
- The Files page draws its charts with its own code (`homeChart`), so it lacks the instant
  opening and gliding of `drawChart`.

## Four tools
| Tool | Replaces | The two-tone shows |
|---|---|---|
| Duplicates | Duplicates page and tool, folder sets | files that have a copy elsewhere |
| Clean up | Deletes, Junk files, Project cleanup, Leftovers | files suggested for removal |
| Organize | Projects, File projects, Moves, Suggested moves | files with a suggested home |
| Media | Media tool | files worth re-encoding |

## One layout
```
Files
Tools   [Duplicates 41 GB] [Clean up 12 GB] [Organize 214] [Media 380 GB]
+-------------------------------+--------------------------------+
| sunburst / treemap, two-tone  | decisions for the picked folder|
| folder tree with split bars   | Keep / Remove / Move           |
|   Shoots      ██████░░  312/401 | search, sort, show decided    |
+-------------------------------+--------------------------------+
```
- Left is the same in every tool. Picking a folder narrows the right side.
- Rows: a split bar and "312 of 401". Sunburst: each wedge fills from the inside out by the
  same share. Treemap: fills from the bottom. A Files / Space switch changes what the share means.
- One set of words, one selection bar, one undo, in every tool.
- Legend: a colour block beside a one or two word key, never the colour's name:
  Duplicated, Removable, To move, To encode, and Savings on Media.
- One colour per tool, from `COLORS` in `web/core.js`: Duplicates violet (duplicate), Clean up
  coral (deleted), Organize sage (moved), Media blue (recode).
- Media: yellow inside the blue is the estimated space saved. Estimates come from finished or
  sample encodes; without one, no yellow and "not measured yet". Media opens on Space.
- "Keep all" and the tool's bulk action sit at the top right of the decisions side.
- A folder with nothing to do is dimmed, and can be hidden.

## Cost
Count once, save, read many times.
- A saved total per folder: files, bytes, and for each tool the files and bytes it flags.
- Built after indexing; on a decision, only the folders above the changed items are updated.
- Opening a folder then reads its saved rows only. No file is re-read from disk.
- Size: one small row per folder per side. Build time is not measured: test on a generated
  archive of 1 million files or more first, and on the NAS before relying on it.

## Stages
1. **Saved folder totals**, and the Files page reads them. Measure before and after.
2. **One chart and tree component** for Files and Tools, with the two-tone fill.
3. **Tools page with Duplicates.** Judge the design here before the rest.
4. Clean up, then Organize, then Media.
5. Retire the old pages, only after you say so for each.

## Kept as they are
Review, Move files, the Re-encode run page, Manage plans, Side by side and Diff, Conflicts,
Connect Agent, Index, Setup.

## Safety
Nothing moves on disk from a tool. Kept, private and protected items are left alone. At least
one copy of a duplicate always stays.

## To decide
1. Duplicates two-tone: all files that have a copy (as asked), or only the removable extras?
2. Tools as its own sidebar page (as asked), replacing the Tools menu inside Files?
