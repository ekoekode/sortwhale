# Plan: lighter page loads

Status: steps 1 to 3 done; number 4 left out. Numbers 2 to 8 follow the review findings; number 1
(looking at a page cleared the saved answers) is done.

Nothing here has been timed on a large index over a slow disk. Before starting, note the
`slow request:` lines in the server log, so each step can be compared.

## Step 1: small and safe

**7. Saved answers.** Drop the oldest entry when full, not all of them, and cap by total size as well as
count (a few large answers matter more than 64 small ones). Let the plain `branches` question run beside
others.
- Watch: only the form with no `action` may skip the lock. Confirm it writes nothing.
- Test: a branch action still takes the lock; a write still invalidates.

**8. Polling while indexing.** Every 2 s instead of 700 ms; stop while the tab is hidden, ask once on return.
- Watch: a run that finishes while hidden must still be noticed on return.

**6. Counts of decided items.** Deletes, Duplicates, Moves and Projects return the total with and without
the decided ones, so the page asks once.
- Watch: both numbers must use the same folder and filters.
- Test: the two totals equal what the two requests give today.

**5. Page files.** Send an `ETag` made from the build hash with `Cache-Control: no-cache`, answer 304 when
it matches, and gzip them once at start for browsers that accept it.
- Watch: only the page files. API answers and file downloads stay `no-store` and uncompressed.
- Test: 304 on a matching tag, full file after the build changes.

## Step 2: sidebar

**2. One sidebar question.** A `summary` request returns the folder names and the three counts. Count moves
without building the rows.
- Watch: the count must follow the same "not reviewed" rule as the Moves page.
- Test: summary equals the totals of the separate requests, before and after decisions.

## Step 3: remember answers in the browser

**3. Ask "has it changed?" instead of trusting a copy.** The page keeps answers in memory with the version
they came with and sends that version with the question. The server replies "same" without working it
out again, or sends the new answer. Every look still reaches the server, so nothing can go stale
unnoticed.
- Version = database file + its change counter + build hash, read **before** answering.
- Only for questions whose answer comes from the database. Never for index, run or re-encode progress.
- Memory only, cleared on sign-out. Never `localStorage`: file names are private.
- Test: a change from a second client, a plan switch and a database switch each give a new answer.

## Not doing now

**4. Keep connections open.** The server is hand-written and handles exactly one request per connection on
purpose. Reusing connections risks:
- a refused request leaving its body to be read as the next request;
- idle browsers using up the 64 connection places, after which new ones are dropped;
- the time limits, which are per connection, becoming wrong.

The TLS library normally resumes sessions, so a repeat handshake is probably already cheap. Revisit only
if timings after steps 1 to 3 show handshakes matter, and then with a proven HTTP library rather than by
extending this one.
