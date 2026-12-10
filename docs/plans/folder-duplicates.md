# Folder and project duplicates

Status: built (all three stages). Not yet run on a real archive.

## Problem
Duplicates are listed file by file. A folder copied whole, or a second copy of a Final Cut library,
shows as thousands of separate sets, and you decide each file. Folder headings with
"Keep this folder" help, but never say that a whole folder is a copy.

## Result
Duplicates shows the biggest units first:

| Order | Card | Meaning | Action |
|---|---|---|---|
| 1 | Identical folders | Same names, layout and content | Keep one, throw out the others whole |
| 2 | Contained folder | Everything in B also exists inside A | Throw out B |
| 3 | Same media, different project | Originals match, the rest differs | Compare; you choose |
| 4 | Files | What is left | As today |

`.fcpbundle` and `.logicx` are single items in 1-3. Files inside them never appear in 4.

## What counts as the same
Uses only the index; no file is read again.

- A file's content is its `sample_hash`. A non-empty file without one has no copy anywhere, so no
  folder holding it can be contained in another. Empty files all match.
- Ignored on both sides: `.DS_Store`, `._*`, and the regenerable folders listed by `slim.rs`
  (render, analysis, proxy, optimized, cache). One rendered copy and one not rendered still match.
  Proxy or optimized media without its original is not regenerable and does count.
- Links match only if they have the same name and target. The target is read from disk during the
  task.
- A folder with anything skipped or unreadable under it (see `issues`) is never offered for
  deletion. It is shown with the reason. The ignored names above are the exception.
- Hard links to one file free no space and are not counted as savings.
- With comparing part done, fewer folders match; a missing hash never makes a wrong match.

## Task
A new "folders" step in Suggestions, after `slim` and before `moves`.

1. Walk the tree from the bottom up. For each folder keep: file count, size, whether every file
   has a copy, and a fingerprint of (name, kind, content) for its children.
2. **Identical:** group folders by fingerprint. Report only the highest ones: skip a group when the
   parents are already identical.
3. **Contained:** for each folder where every file has a copy, take its rarest file, treat the
   folders above that file's copies as candidates, and test that each of the other contents is
   there too. Stop at the first miss. Report the highest contained folder, against the deepest
   folder that holds it all. A folder never counts as contained in its own parent or child.
4. **Same media:** among packages not matched above, group those whose original media are the same.

A folder that only wraps another is not listed separately. A part copy of two identical folders
is one "contained" card, not one card per subfolder.

Results go in new tables (`folder_sets`, `folder_members`, `covered`), rebuilt by the task. Nothing else in
the index changes, so an existing index only needs this one step run.

## Marking
- Throwing out a folder is one decision on the folder, so Apply moves it in one rename.
- Before marking, check again against the open plan: every content inside must have a copy outside
  that is not marked. This stops A and B each being thrown out because the other exists. If the
  check fails, nothing is marked and the card says which files would be lost.
- Not offered when a project outside the folder uses a file in it, or when it holds anything
  private, verified, or something you decided to keep.
- Suggested keeper: the copy a project uses, then the one in the sorted folder, then the shortest
  path. You can pick another.
- "Suggestions from the index" handles folders first, then file sets for what is left, so the two
  never pick different keepers.
- All of it can be undone, as now.

## Proof
Sampled hashes mean "likely". Each card has **Verify full hash**, which reads every byte of both
sides as a job. A card shows "Verified identical" only when every file matched. As today, Apply
does not require it; the card says which kind of match it is.

## Screens
- Duplicates: sections for Folders, Projects and Files, each with its count and space to save.
  Sorted by space to save.
- A folder card shows both paths, file count, size, dates, what A has that B does not, and the
  match kind.
- A file set whose copies are all covered by a folder card is left out of Files.
- The agent gets the same lists through MCP.

## Build order
1. Identical folders and packages: task, cards, marking with the safety check.
2. Contained folders.
3. Same-media projects.

Each stage is usable alone.

## Tests
- Identical trees give one card at the top level, none for subfolders.
- A tree with one extra or one changed file is not identical; the smaller one is contained.
- A and B containing each other: marking one blocks marking the other.
- A skipped item, an unmatched link, or a locked file blocks the offer.
- Two libraries differing only in render files are identical.
- Mark, apply, verify, undo moves the folder as one step.

## Limits
- A Final Cut library that has only been opened may differ in its databases, so it shows as "same
  media", not identical. The databases are never opened.
- Re-wrapped or re-encoded copies of a clip are different content and are not matched.
- Generated data, 750,000 files on the development Mac: comparing folders 1.5 s, "Apply all
  suggestions" 7 s, comparing used about 320 MB of memory. A NAS will be slower; real archives have not been timed.
