# Plan: organize everything into buckets, and projects by year and date

Status: stage 1 (the project table) built, not yet run on a real archive. Stages 2 and 3 not built.
(The agent can already read the table.)

Goal: move disorganized drops and system backups into a few clear folders, file every editing
project under its year, and name each project folder `YYYY-MM-DD_Name`. You and an agent can both
make the changes; nothing moves on disk until Apply.

## Already works
- By hand: drag, rename, new folder, type a destination. All of it is planned first, with undo.
- Suggestions: computer and drive backups to `Drive-Backups/`, folders that already start with a
  date to `YYYY/YYYY-MM-DD_Name`, and music, stock, graphics, templates and font folders to
  `Library/`. All inside the sorted folder.
- Agent: move or rename, or save a snapshot, edit the `planned` column for thousands of rows and
  upload it. The result is a branch you accept or discard.
- Apply moves files when the server runs with `--allow-moves` on a writable folder.

## Missing
1. Projects whose folder has no date get no suggestion.
2. Loose files and unnamed dumps get no bucket.
3. Nowhere to see and correct all proposed project names at once.

## Proposed layout
```
Sorted/
  Projects/2023/2023-04-21_Launch/
  Footage/2023/2023-04-21_Name/     camera cards with no project
  Photos/2023/
  Library/{Music,Stock,Graphics,Templates,Fonts}/
  Documents/2023/
  Backups/<drive or computer>/
  Unsorted/                         only if you ask; by default unknown items stay put
```

## Dating a project
The earliest "created" date of the media in the project folder, plus media the project uses from
elsewhere. Music, stock, graphics and template folders do not count. A row is flagged to check
when files were modified before that date (a sign they were copied), when the folder name says a
different date, or when there is no media or no created date.

The name after the date is the folder's current name, tidied: old date removed, spaces to dashes.

## Stages
1. **Project table.** One row per project: current folder, proposed date, its source, proposed
   name, year. Edit date or name in place; accept rows one at a time or all that are certain.
2. **Buckets for loose files** by type and year, as suggestions only.
3. **Agent support.** The same table for the agent: read it, propose dates and names, and say why.
   Its proposals arrive on a branch.

## Safety
- A project folder moves whole; its footage inside moves with it.
- Footage outside a project folder that the project uses is kept together or left for you.
- Editors that store full paths may ask to relink after a move. Try a few projects and open them
  before moving a whole year.
- Apply on a copy of one folder first.
