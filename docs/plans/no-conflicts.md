# Plan: a plan can never hold a conflict

Status (2026-12-10): partly built. Done: the check in `apply_as` and `flip` (`src/clash.rs`), the
Rename / Skip / Undo all popup, Conflicts moved to All tools, and Move files leaving colliding items
behind with the reason and a button that renames them all.
Not built: re-encode extension clashes; a popup after re-indexing; comparing Unicode forms; offering
to rename the folder around an editing project; asking once for bulk loops; checking whether a
refused merge leaves you on the other plan.

## Rule
No change that would put two things at one path is ever saved. It is refused whole, and a popup
asks what to do. This holds on every page and tool, and for every kind of change.

## First
Take Conflicts out of the Plan section of the sidebar; keep it only under the hidden All tools.
(`planning()` in `web/app.js` feeds both, so it needs to differ between them.)

## Where the check goes
- Every plan change already goes through `Model::apply_as` (`src/plan.rs`), and `after()` updates
  the `conflict` flags (`src/tree.rs`). Check there, inside the transaction: if a change adds a
  clash, roll back and return the list. One place covers drag, move, rename, new folder, the
  tools, filing projects, suggestions, rules, "apply to all like this", put back, and merges.
- Check these too, which do not simply pass through it:
  - Undo and redo (`flip`).
  - Re-encode marks and profile changes. A new extension (`.mxf` or `.avi` to `.mov`, `.wav` to
    `.m4a`) can land on an existing name. Count the name the new file will have.
  - The agent's queued branch edits: refuse, and tell the agent which paths clash.
  - Switching or creating a version that copies decisions.
- A clash means: same path ignoring letter case and Unicode form, a file where a folder must go,
  or a folder moved into itself. Merging two folders is fine; only clashing files count.
- Count only new clashes, so an old one never blocks unrelated work.

## The popup
One shared handler in `web/core.js`, so no page writes its own.

> **3 files would collide**
> `Sorted/Gala/clip.mov` is already there (and 2 more)
> [Rename]  [Skip these]  [Undo all]

| Choice | What happens |
|---|---|
| Rename | Everything applies; the incoming files get ` (2)`, ` (3)`, before the extension. The list of new names shows first. |
| Skip these | Everything else applies; the clashing items stay where they were. |
| Undo all | Nothing applies. Escape does the same. |

- The server writes nothing until a choice is sent: the same request again with
  `on_clash: "rename"` or `"skip"`.
- One choice covers the whole action, and the action is one undo step. Bulk actions that now loop
  over many calls (for example "Remove all" over folder sets) must ask once, not once per call.
- Inside a Final Cut or Logic package, or a project folder moved whole, never rename a file:
  offer to rename the folder, or skip.

## What can still clash without you doing anything
- **A re-index** can find new files where the plan wants to put others. After indexing, show the
  same popup once: Rename, or Leave in Source.
- **Plans that already hold conflicts**: the same popup when the plan is opened.
- **Disk changes after indexing**: Move files keeps its own check and still never overwrites.
  Change its message, which now says "Fix them under Conflicts".

## Tests
Each route that changes a plan, with a clash: nothing saved; then rename, skip and cancel. Case
only and accent form differences. Re-encode extension clash. Undo into a taken name. A bulk
action with several clashes asks once.

## Cost
The check reads only the folders a change touches. Measure a bulk action on 100,000 files.
