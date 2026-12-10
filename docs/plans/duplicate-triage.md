# Faster duplicate decisions

Status: phases 0 to 4 built and tested on generated data, not yet run on a real archive. Follows [folder-duplicates.md](folder-duplicates.md).

Goal: decide far more space with far fewer clicks, on a NAS with little memory and millions of
files. Prefer work that is cheap to run and useful at once.

## Order

Load and effort are estimates; none are measured.

| Phase | Item | NAS load | Effort |
|---|---|---|---|
| 0 | Close the marking gap | none | small |
| 1 | Protected folders | almost none | small |
| 1 | One button for regenerable files | almost none | small |
| 1 | Size filter and biggest first, for folder cards too | almost none | small |
| 1 | Collapse the obvious sets | almost none | small |
| 2 | Keeper rules with preview | light | medium |
| 2 | Apply to all like this | light | medium |
| 3 | Folder match percentage, with repeated card imports | medium, once per scan | large |
| 4 | Empty folders, empty files, "copy" twins | light | small |
| 4 | New since the last scan | light plus the scan | medium |

Each phase is usable alone.

## Phase 0: close the marking gap
"Keep only this" and "Keep this folder" skip files a project uses and files inside packages, but
can mark files that are private, verified or marked Keep. Folder cards and "Apply all
suggestions" already refuse these.

One function answers "may a bulk action mark this?", used by every bulk path, including those
added below. The result says how many were left alone and why.

## Phase 1
**Protected folders.** A list under Setup, also set from a folder's menu. Nothing inside is ever
marked by a bulk action or a suggestion, and a copy inside is preferred as the keeper. Marking one
item by hand still works, after a confirmation.

**Regenerable files.** A button on Deletes: "Mark everything that can be made again", showing the
count and size first. Covers what `slim` finds plus editing caches, previews and peak files. The
list is sorted biggest first. One undo step.

**Size filter and order.** The existing minimum size filter also applies to folder cards. Add a
choice to sort all folder cards by space to save instead of by kind. Both are remembered.

**Collapse the obvious.** A set shows as one line ("keep X, remove 2, 40 GB") when names match,
no project uses any copy and nothing is blocked. It opens to the full card. Sets that differ in
names, dates or project use stay open.

## Phase 2
**Keeper rules.** An ordered list, such as: protected folder, then sorted folder, then a chosen
folder, then oldest, then shortest path. Preview shows sets, files and bytes per rule before
anything is marked. A rule only decides sets that nothing has marked yet. One run is one undo
step. Applies to file sets and folder cards, with the same safety checks. Projects that differ are
never decided by a rule.

**Apply to all like this.** After a choice, find the other sets with the same pair of folders
(kept from here, removed from there) and offer them: "212 more like this, 380 GB". Nothing is
marked without a yes.

## Phase 3: match percentage
For folders that are not fully contained: "98% of this is already in the library", with the other
2% listed. Computed in the "Compare whole folders" step and saved, so browsing does no work. Show
only above a threshold (90% by default). Never offers to remove the folder whole while anything in
it has no other copy.

Repeated card imports are mostly caught already, as identical or contained folders. The
percentage covers the rest; flag those with matching camera file names.

Before building: time it and measure memory on generated data.

## Phase 4
**Leftovers.** List empty folders, empty files, and "clip (1)" or "clip copy" beside an identical
original. Offered, never marked automatically. Empty folders inside packages are left alone.

**New since the last scan.** A list of what appeared, noting "you already have this". Needs the
scan each file was first seen in, a new column; files already indexed count as old.

## Rules for all of it
- Nothing is deleted: marked items move to the trash folder at Apply, and can be undone.
- Files a project uses stay.
- Every batch is one undo step.
- At least one copy of everything is left.
- Work happens during indexing or on request, not while browsing.
- Ideas may come from GPL or AGPL tools (rmlint, dupeGuru, Immich tools); their code may not, as
  this project is MIT.

## Decided
- **Full hash before Apply:** skipped by default. Apply never requires it and does not stop to
  ask; "Verify full hash" stays available on any set.

## Later, if wanted
Backup drive sweep (show only what exists nowhere else), saved filter views, keyboard triage, an
agent proposing keeper rules on a branch, a visible reason for each suggested keeper, showing only
what differs between copies, unpacked archives beside their folder, orphaned sidecar files, top
100 largest files, folders untouched for years, proxy and export listing, nightly update scan,
weekly summary, remembered rules for new files.

## Not planned
Matching similar (not identical) video or images, as decoding is too heavy for a small NAS;
full-hashing everything; learned selection.
