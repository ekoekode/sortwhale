# Index phases: plan

Goal: the Index page becomes four clickable phases (Folders, Duplicates, Suggestions, View).
Each phase can be switched off, lists its tasks, and each task can be re-run on its own.
What counts as a system file, cache, backup or project type becomes a list you can edit.
A live "indexed so far" size is shown at the top.

## How indexing works today (read from the code)

One background job, `jobs.rs: work()`, runs everything in order. Mode `run` re-reads all
hashes, `update` keeps them. Pause is a stop; Resume is `update`.

| Phase | Code | Resumable | Fixed rules in code |
|---|---|---|---|
| 1 Folders | `scan::scan`: queue of folders, one transaction per folder. Marks files not seen as gone when finished. | Yes (open scan row, queue table) | Skips `@*`, `#recycle`, `#snapshot`, other filesystems, names in Settings |
| 2 Duplicates | `scan::hash_candidates`: pass 1 reads 64 KB at both ends of files with the same size; pass 2 reads five 128 KB samples of files whose ends match. `scan::verify` reads whole files, on demand only. | Yes (a file with a hash is skipped) | Piece sizes, sample points |
| 3 Suggestions | `projects::read` (opens `.prproj`, `.fcpxml`; other project types are listed as unreadable), `analyze::find_candidates` (junk, caches, backups, downloads, installers, system, applications, duplicates, unused footage), `groups::build`, `analyze::propose` (backup folders, dated event folders, library folders) | No: projects are all re-read, candidates and proposals rebuilt (fast) | Every name list: `JUNK`, `CACHE_DIRS`, `CACHE_EXT`, `INSTALLER_EXT`, `library()`, `PROJECT_EXT`, `PACKAGE_EXT`, `FOOTAGE`, backup detection, date pattern |
| 4 View | `Model::new().seed()` builds the plan tree | Yes (rebuild) | none |

Safety facts that stay true: scanning only reads; suggestions never touch files; a file a
project uses is never suggested for deletion; a project that cannot be read protects its media.

Gaps this plan closes: no per-phase control, no per-task re-run, every rule is hard-coded,
a restart needs a manual Index press, "indexed so far" bytes are not tracked live.

## Design

### 1. Tasks, not one blob
Each phase is a list of tasks with a stable id:

- folders: `scan` (read folders), `prune` (mark gone files)
- duplicates: `ends`, `samples`, `verify` (on demand)
- suggestions: `projects` (read project files), `candidates` (system, caches, duplicates, unused), `groups`, `moves` (suggested folders)
- view: `build`

Stored per task in the database (`tasks` table): enabled, last run time, how long, counts,
status (never, done, partial, outdated, failed). "Outdated" is set when an earlier task
re-ran after this one, so the page can say what needs re-running.

Run order is fixed; a disabled phase is skipped and anything after it that needs its output
shows "outdated". One job at a time. Buttons: Run all enabled, Run this phase, Run this task.
Pause stops at a safe point (nothing half-written); Resume continues the same task list.
After a restart the job shows "Interrupted" with one Resume button (it never starts by itself).

### 2. Rules you can edit
New `rules` setting (JSON in `meta`, same place as settings). Defaults equal today's lists, so
output does not change until you change a rule. Groups:

- System and caches: OS metadata names, cache folder names, cache extensions
- Backups: the folder patterns that mark a computer backup, and what is inside them
- Downloads and installers: installer extensions
- Project types: extension, how it is read (Premiere, Final Cut XML, not readable yet), on/off
- Event folders: the date patterns recognised
- Library folders: folder name to library folder

Each rule has a switch and a live count ("1,204 files, 38 GB") from the last run. A rule
change marks only the tasks that use it as outdated; "Re-run" applies it in seconds because
candidates and moves read only the database. Turning a project type off removes its
projects, and their media is simply not judged (never "unused"), the safe direction.
Per-folder exclusions for projects use the same list. Rules affect suggestions only.

### 3. Live total
The job counts bytes as folders are read (also when resumed), sent with each poll.

### 4. Page
Top card: big size indexed, files, folders, speed, time. Below it four phase cards in a row,
each clickable: icon, name, switch, status chip, one-line result. Clicking one opens its panel
under the row with the task list (status, count, last run, Run button) and, for Suggestions,
the rule groups as toggle chips. The map ("Found so far") fills the rest of the height while
folders are read, and a size map of the results after that.

## Build order (each step tested before the next)

Step 4 is built: hero card with the live total, four phase cards (switch, status, one line), and the
open phase's task list with Run and Re-run. It follows the running phase unless you pick one. Shown
only when the server sends `tasks`, so an older server keeps the old card. Panels for rules and
project types, with counts, are step 5. Resume after a stop runs only the tasks that are not done.

Step 3 is built: seven tasks (`scan`, `ends`, `samples`, `projects`, `candidates`, `moves`,
`build`); routes `index_run` (`tasks`, `phase`, `force`) and `index_enable` (`id` or `phase`). A named
task runs even if switched off; a phase or "everything" runs only what is on. `force` on the
ends or samples reads those files again. Marking removed files stays inside `scan`.

Step 2 is built: `src/rules.rs` holds the defaults and your changes; routes `index_rules` and
`index_rule`; a changed rule marks its task and the view outdated. A project type switched off
is recorded as "skipped" (not opened) so its media is still protected.

Step 1 is built. It records six tasks (scan, hash, projects, candidates, moves, build); the
plan's finer split (ends and samples, prune, groups) comes with step 3 when tasks run alone.
The API now returns `tasks` when idle and `job.bytes` always; the database has a `tasks` table.

1. Task table, stored status, outdated tracking, live byte total, interrupted state. No UI change.
2. Move the name lists into editable rules with identical defaults; test that candidates and proposals match before and after on the sample data.
3. Per-task and per-phase run, enable and disable, in the job and the API (`index_run`, `phase_set`, `rules`).
4. Page: top card and four phase cards.
5. Phase panels: tasks, rules, project types, with counts.
6. Make `projects::read` incremental (skip unchanged project files) so re-running it is cheap.
7. Port to the public copy (done; this repo is now the only copy).


## Questions
1. A disabled phase: block later phases, or let them run on old data and mark them outdated? (Plan assumes the second.)
2. Per-folder project exclusions now, or only by type?
3. Should Resume after a restart ever start by itself, as an optional setting?

**Step 5 is built.** The Suggestions panel has a "Rules" section: every system, cache, backup, duplicate and folder rule with a switch, removable name chips with live match counts (found, size on hover), an Add box, and project-type cards (found, read, not fully read, switch). Counts come from `Rules::counts` via `index_rules`; they are computed when the panel opens, so no schema change. Not done: per-folder project exclusions (only by type), and the count for switch-only rules.

**Step 6 is built.** `projects::read` keeps what each project file named (table `project_cache`, keyed by size and modified time) and reuses it when the file is unchanged, so only new or edited projects are opened. A project type's reader version (`READER_VERSION` in projects.rs) or a forced re-run clears it. Matching against the current media still runs every time, so new footage is picked up.

## After an update
When a release changes how a task works, raise `LOGIC_VERSION` and list the task in `CHANGES` (src/tasks.rs). Finished tasks it names show "Outdated" on first start, so only those need re-running. Comparing files keeps what it has unless it is re-run with force.
