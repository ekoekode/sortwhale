# Handoff to the root session: slow pages, result caching, list limits

Written 2026-12-09 by the forked session. The user asked that this go to the root session
once it is idle. Nothing below was run after my last edits except a build.

## Why pages take 30 s to 2 min on the NAS
Reported: on the NAS, with indexing not running, every data page takes 30 s to 2 min.
Memory and CPU are fine. Measured here on a 400,000-file index (`big.db`, 244 MB):

| Request | Time |
|---|---|
| `duplicates` | 7.6 s (rebuilds four temp tables over all nodes on every call) |
| `folders` (duplicates tab) | 1.1 s |
| `index` (totals: COUNT/SUM over every file) | 0.45 s |
| `years` | 0.47 s |
| `moves` | 0.43 s |
| list, branches, tags, conflicts | 0.01 s or less |
| server start, "Preparing the index" | 46 s (view rebuild after a new scan) |

The NAS is several times slower than this Mac, and the duplicates page calls `duplicates`
once per 100 groups every time it redraws. The test data is extreme (nearly all duplicates).

## Changes I made (backend only, built OK, tests NOT re-run after them)
- `src/api.rs`: `Reader` now keeps saved answers for `duplicates folders years moves deletions projects`,
  keyed by route plus arguments, cleared when the generation or open line changes, and by
  `Reader::forget()`. Max 64 entries.
- `src/server.rs`: `forget()` is called for every write route, `run`, every `index*` route, and
  every Claude route (`let mut app` in the Claude branch).
- `src/jobs.rs`: `Job.totals` and `Job.started` cache the Index page totals (`stats()`), keyed by
  generation and the job start count.
- `src/db.rs`: new partial index `nodes_live_files ON nodes(size) WHERE kind='file' AND present=1`
  so the totals read a small index. On an existing database it is built the first time the
  database is opened (one pass over the nodes table: expect seconds on the NAS, once).
- `tests/server.rs`: new test `saved_answers_never_outlive_a_change` (duplicates, keep_only, undo).

Please run `cargo test --release` and `the whole test suite` before trusting these.
Check especially that `flip` (undo) and the Claude `change` route invalidate correctly.
The baseline test run before my cache edits passed fully.

## Old databases
The only schema change is the new index (`CREATE INDEX IF NOT EXISTS`); no table changes, no
data rewrites. An old database opens unchanged and gets the index on first open. Saved
answers live in memory only, so nothing is stored in the database.

## Lists (built 2026-12-09)
- `windowed(rows, { page, more, ...attrs })` in `web/core.js`: a box with a maximum height that scrolls, shows the first page of rows and adds the next when scrolled to the end; `more()` supplies rows the server holds.
- Used for: duplicates (server pages of 100 groups, only the next page is fetched), projects (next 50 from the server, up to 500), deletions, moves, Trash search, branch diff rows, diff groups, and the Index skipped or unreadable list. The Trash tree has the height cap only.
- Duplicates ranking is kept between pages of the same list and dropped on any write, run or re-index (`rankkey` temp table).

## Test data left in the scratchpad
`/private/tmp/claude-501/s/145887812381/scratchpad/` holds `big/` (400,000 small files),
`big.db`, and `big.py`. Delete when done. The test server I ran on port 8791 is stopped.

## Other notes
- `claude.rs` uses a meta key `edits` that is only bumped by triggers created in `claude::prepare`.
  I did not check whether `prepare` runs when no Claude key is set.
- I did not touch the phases UI or `rules.rs`; I saw they exist from your work.
