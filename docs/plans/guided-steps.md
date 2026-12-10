# Steps built on versions and branches

## The rule everything follows
There is one **active version** (a plan or a branch). Every page reads it and writes to
it. Change it on any page and that page, Files and the counts all change with it.

Nothing on disk moves until the last step.

## Where every plan opens: the Files page
Two windows, never more:

| Left: **Source** | Right: one of **Sorted** (default), **Deleted**, **Re-encode** |
|---|---|
| The original folders, holding only what is not yet sorted or deleted | Switched by three tabs that show each one's file count and size |

The `sorted`, `_deleted` and re-encode folders (whatever they are set to) never show in
Source. A new plan starts with everything in Source. The tabs are also drop targets.

**Source cannot be rearranged.** Nothing can be moved, renamed or created inside it.
Things only leave it or come back to it, always at their original path.

| You | Source | Sorted | Deleted | Re-encode |
|---|---|---|---|---|
| Drag a file to Sorted | gone | there, new path | | |
| Delete it | gone | | there, original path | |
| Mark it re-encode, not sorted yet | stays, badged | | | |
| Then drag it to Sorted | gone | ghost: new path, estimated size | ghost: original path, full size | there, under its new sorted path |
| Drag any of them back to Source | back at original path | removed | removed | removed |

- A ghost is a file that will be there after the re-encode phase runs. Ghosts in Sorted
  can be clicked, previewed, moved and renamed like any file.
- Re-encode follows Sorted: move or rename the ghost and its path there changes too.
- Deleted keeps the original folder structure and cannot be rearranged.
- A folder partly moved shows only what remains in Source.
- A file back in Source keeps its re-encode mark; **Keep** clears it.

## Words
| Button | What it does | Touches disk |
|---|---|---|
| **Apply** | Puts the picked items' change into the active version | No |
| **Apply all** | The same for everything the page's filters match, not only what is loaded | No |
| **Move files** (last step, called Apply today) | Moves files to match the version | Yes |

## On every page
- **Version bar** at the top: active version dropdown, new branch, new plan, undo, redo.
- **Hide decided**, ticked by default, with the number hidden. You land where you left off.
- **Apply** and **Apply all**. Apply all first says how many items, how much space and
  which version, then makes one undo step.
- Kept, private and protected items are always left alone, and the result says how many.

**Decided** means you answered it in this version: Apply, Keep or Reject. A suggestion
the app made that you have not answered is still undecided, and stays in the list.

## The steps
| Step | Apply does | Decided when |
|---|---|---|
| 1 Clear out: duplicates | Keeps the suggested copy, marks the others | A copy is kept or the set is marked "keep all" |
| 1 Clear out: suggested deletes | Marks for Trash | Marked or kept |
| 1 Clear out: leftovers | Marks for Trash | Marked or kept |
| 2 File projects | Moves into `sorted/Projects/YYYY/YYYY-MM-DD_Name` | Filed or skipped |
| 3 Sort the rest | Moves into the bucket you pick or drag onto | Moved, or marked "leave here" |
| 4 Review | Lists every change against the files on disk, with Put back | |
| 5 Move files | Dry run, then move | |

Sort the rest is the Files page: what is left in Source, and the buckets as folders in
Sorted, ready to drop onto. Buckets can be added and renamed.

Every change shows on the Files page at once, in the active version. Today's Files page
stays under **All tools**.

Step 5 moves from a plan only. On a branch it offers to merge into the plan first.

## Re-encoding
| | The three built-in profiles will | Today |
|---|---|---|
| File name | Keep it | Keeps it |
| Container and extension | Keep it (`.mov` stays `.mov`, `.mp4` stays `.mp4`) | Always `.mp4`, audio always `.m4a` |
| Resolution | Keep it | Low shrinks to 720p |
| Frame rate | Keep it | Kept |
| Audio tracks, timecode, 10-bit colour | Keep them | Not guaranteed; software encoding drops to 8-bit |

- The extension changes only when the container cannot hold the new video (for example
  `.mxf` or `.avi` become `.mov`; `.wav` and `.aiff` become `.m4a`). The list says so
  before you choose.
- Camera raw that ffmpeg cannot read (for example BRAW, R3D) cannot be marked.
- Size estimates come from finished encodes or short sample tests. With neither, the
  page says "not measured yet" and offers to run a sample.
- On disk, **Move files** puts the original in the re-encode folder under its new sorted
  path. The re-encode phase writes the new file into `sorted`, checks it, and only then
  moves the original to `_deleted` at its original path. If encoding fails, the original
  stays in the re-encode folder. (Today the new file is written beside the original.)
- Profiles you have edited yourself are left as you wrote them.

## Layouts
Nothing is removed. The steps are added to the sidebar, and every current page stays
under **All tools**: Files, Side by side, Diff, Manage plans, Conflicts, Moves, Deletes,
Duplicates, Projects, File projects, Leftovers, Re-encode, Trash, Connect Agent.

The step pages and the tool pages are the same pages, so each gets the version bar,
Hide decided and both buttons.

Could be retired later, only if you say so: **Moves** (Review covers it).

## Where it stands today
| | Today | Needed |
|---|---|---|
| Version dropdown | Review tool pages only | Every page |
| Hide decided | "Undecided only", off by default, not on Leftovers | On by default everywhere |
| Apply all | One "Apply all suggestions" for the whole index | One per page |
| New plan | The first one already holds every suggestion | Starts empty |

None of this needs a re-index. Your current Plan 1 keeps what is in it, with the app's
unanswered suggestions counted as undecided. Make a new plan to start clean.

## Build order
1. The Files page, new plans starting empty, and the version bar on every page.
2. Re-encoding: keep name, container, resolution and frame rate; ghosts and the new disk order.
3. Hide decided by default, including answers like "keep all" and "leave here".
4. Apply and Apply all on each page.
5. The steps, with Review and Sort the rest.

Built in a separate copy with throwaway files, shown to you after stage 1 and again
after each later stage. The main app changes only when you say so.
