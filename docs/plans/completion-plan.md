# Completion plan (reviewed 2026-12-10, build 2f6fe7a)

The main gap is proof, not features: most of the app has only run on generated data.

## Where each plan stands

| Plan | State | Still relevant |
|---|---|---|
| guided-steps | Built | Only the decision to retire the Moves page |
| tools-page | Built (the file still says "nothing built") | Retiring old pages; Media savings estimate |
| search-and-sort | Built and committed (the file says not) | Extra sort options: only if missed in use |
| folder-duplicates | Built | Real-archive run |
| duplicate-triage | Built, including new-since-last-scan | Real-archive run; its "Later" list is optional |
| reencode | Built (its status section is out of date) | Real-footage test |
| hyper | Done | Run on the NAS |
| load-and-caching | Done; the item left out is covered by hyper | Close |
| project-slimming | Built | Real library test |
| organize | Stage 1 built; the agent can read the table | Stage 2, buckets for loose files |
| no-conflicts | Built | Minor items listed in the plan |
| index-phases (docs/) | Built | Close; per-folder project exclusions only if wanted |
| performance-and-lists (docs/) | Old handoff note | Delete |
| known-issues (docs/) | Three fixes | Confirm on the NAS |

## Steps, in order

### 1. Prove it on the NAS (needs you)
Pause, replace the program, Resume. No full re-index.
- Time opening Files, Tools and Duplicates; collect any `slow request:` log lines.
- Confirm the three known-issues fixes.
- Re-encode three test clips of different formats and play the results.
- On a copy of one Final Cut library and one Logic project: slim, open, play.

Done when: pages open in a few seconds and both project copies open cleanly.

### 2. First real move (needs you)
Take a snapshot. On a copy of one folder: allow moves, dry run, move, check, undo.
Done when: undo returns the copy to exactly how it was.

### 3. Safety gaps (done 2026-12-10, not yet tried on real files)
- Skip a project library that looks open when slimming and moving.
- The collision popup after a re-index.
- Treat differently encoded accented names as the same name.
- Bulk actions ask about collisions once.

Done when: each has a test.

### 4. Organize stage 2 (build, medium)
Suggest buckets by type and year for loose files and unnamed dumps, including loose projects.
Suggestions only. This is the largest missing piece of the original goal.

Done when: after one pass, what is left in Source on a real folder is short enough to finish by hand.

### 5. Tidy up (build, small)
- Retire old pages, one at a time, each only with your OK. No layout is removed.
- Update or archive the finished plan files.
- Media savings estimate.

## Only if wanted
Per-folder project exclusions, extra sort options, Compare's old bar, a list of files held back for
a missing original, re-encode name clashes shown before encoding (today the file fails safely and is
listed), and the duplicate-triage "Later" list.
