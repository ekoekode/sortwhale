# Plan: media details, a re-encode folder, and ffmpeg re-encodes

## Goal
1. Index the technical details of every audio and video file: codec, bit rate, resolution, bit depth, frame rate, duration, channels.
2. A third destination folder, `re-encode`, beside `sorted` and `_deleted`.
3. In the file review: filter by bit depth range, codec and date range, select a batch and send it to re-encode at High, Medium or Low.
4. In Apply: first only move the files into matching folders under `re-encode`, then a separate step that runs ffmpeg with the chosen profile.
5. Profiles (High, Medium, Low) have built-in defaults. You can change them in Preferences. A blank profile shows and uses the defaults.

## ffmpeg in the image (decided)
The image stays `FROM scratch`. The package script bundles pinned static `ffmpeg` and `ffprobe` (about 40 to 70 MB), checked against a SHA-256 when the package is built, so nothing is downloaded when it runs and it works offline.
- Override: set `--ffmpeg-dir /path` (or the `SORTWHALE_FFMPEG` folder) to use your own binaries, for example from a mounted volume.
- Without either, the Media and Re-encode steps show "ffmpeg not found" and everything else works.
- The binaries are third-party (GPL builds): `.SOURCES.md` records where each came from, and the licence notice ships in the zip.

## Step 1. Media details (new index task)
- New task `media`, in the Duplicates phase's neighbour, a new phase called **Media**, after `samples`. It can be switched off and re-run alone like the other tasks.
- Runs `ffprobe -v error -print_format json -show_streams -show_format` on each audio and video file (by extension from `media::kind`). Reads only the file's header, so it is quick compared with hashing.
- New table `media(node_id PRIMARY KEY, mtime_ns, size, container, duration, v_codec, width, height, fps, v_bitrate, bit_depth, pix_fmt, a_codec, a_bitrate, channels, sample_rate, error)`.
- Resumable and cached the same way as `project_cache`: a file unchanged in size and mtime is not probed again. A file that fails to probe is recorded with `error` and not retried until it changes.
- Uses the existing pace governor so it eases off when the server is busy. Runs 2 at a time at most.
- `LOGIC_VERSION` is not bumped; the task starts as "never run". An update does not touch existing data.
- The agent tools get the columns in the `files` SQL table, so agents can filter on them too.

## Step 2. The third folder
- Settings gets "Re-encode files go to" (default `re-encode`), saved in `meta` like `sorted` and `deleted`.
- In a plan, a file marked for re-encode has two decisions: `recode` (high, medium or low) and its destination under `re-encode/`, mirroring the folder it would have been sorted into.
- It is a new user decision field, locked like the others. Undo, branches, merging and the agent's queue all work on it through the existing decisions table.
- The tree shows a `re-encode` block beside `sorted` and `_deleted`, with counts.

## Step 3. File review
- New filters in Files, Moves and search: **bit depth** (range, from and to), **video codec / audio codec** (pick list built from what the index found), **date range** (from and to, on modified date; a toggle for the file's created date).
- Also available: resolution range and bit rate range, since the same columns are there.
- A bar when files are selected: **Re-encode**, then choose High, Medium or Low. A matching **Clear re-encode**.
- Batch selection works on the filtered list, including "select all matching" past the page, using the same paging as Duplicates.
- Re-encoding a file that is already marked for delete or is a duplicate keeper asks first.
- Server: filters added to the shared filter in `api.rs`, so cached answers stay keyed by them.

## Step 4. Apply, in two stages
**Stage A (moves, as today):** the files marked for re-encode move into `re-encode/<their sorted folder>/`. Same checks, same dry run, same undo. Nothing is re-encoded and no file is changed.

**Stage B (new "Re-encode" step in Apply):** appears once files are waiting in `re-encode/`.
- Shows a list: file, current codec and size, profile, expected size.
- Runs ffmpeg one file at a time (configurable up to a few), pausable and resumable, with a progress bar from ffmpeg's `-progress` output.
- Output is written to a temporary name next to the file, checked (ffprobe reads it, duration matches within a second), then renamed over the target as `name.re-encoded.ext`. **The original is kept** in `re-encode/` until you remove it. A setting, off by default, can delete the original after a successful check.
- Failed files are listed with ffmpeg's last lines and skipped. A rerun retries only failures.
- Same safeguards as Apply: needs `--allow-moves`, refused while indexing, a snapshot reminder.
- It writes a log table `reencodes(node_id, profile, started, finished, status, in_size, out_size, error)` so it survives restarts and shows savings.

## Step 5. Profiles in Preferences
- Three profiles, each a box holding the ffmpeg arguments as a script template. Placeholders: `{in}` `{out}` `{profile}`.
- **Blank shows the defaults.** The built-ins are shown as grey placeholder text, with a **Use defaults** button. Saving a blank box stores nothing and uses the built-in.
- Defaults (to be tuned against your files):
  - High: `-c:v libx265 -crf 20 -preset slow -c:a copy`
  - Medium: `-c:v libx265 -crf 24 -preset medium -c:a aac -b:a 160k`
  - Low: `-c:v libx265 -crf 28 -preset fast -vf scale=-2:720 -c:a aac -b:a 96k`
  - Audio-only files get audio-only versions (AAC 256k, 160k, 96k).
- Validation before saving: must contain `{in}` and `{out}`, no shell operators (the arguments are split and passed directly to ffmpeg, never to a shell).
- Stored in `meta` key `profiles`, so updates and database switches keep them.

## Step 5b. Test the conversions and watch them
A **Test profiles** panel in Preferences and in the re-encode bar, so you judge quality before committing hours of encoding.
- Pick a few files (or press "Pick samples" to take a short, a medium and a large one from the selection). The app cuts a 15-second sample from the middle of each (`-ss`, `-t`; audio files too) and encodes it with **each of High, Medium and Low**, using the profile text as saved or as typed in the box (unsaved edits can be tested).
- Results land in a temporary folder inside the app's state folder, never next to your media, and are cleared after a day or with a Clear button. Nothing in your archive is touched, and no original is read beyond the sample.
- Results table: profile, output size, ratio against the sample's original, encode time (and speed, so you can estimate the full job), codec, bit rate, resolution.
- **Playback in the page:** the original sample and the three results play side by side with synced play/pause and seek, streamed to your browser with the existing signed, expiring links and range requests. Output is checked with ffprobe first.
- If a profile's codec will not play in your browser (HEVC in some browsers), a small H.264 playback copy is made for viewing only. The table says which one you are watching, and the size shown is always the real profile's.
- Runs one encode at a time under the pace governor, can be cancelled, and is refused while indexing.
- Server routes `reencode_test`, `reencode_test_status`, `reencode_test_clear`. Agents cannot call them.

## Order of work
1. Image and ffprobe check, `media` task and table, tests with small generated clips.
2. Media shown in the Index page and in the agent's SQL table.
3. Third folder setting, decisions and tree block; Stage A through the existing Apply.
4. Review filters and batch Re-encode bar.
5. Profiles in Preferences with defaults and validation, then the test and playback panel (5b).
6. Stage B runner, log table, pause/resume, verification.
7. Docs, tests, package.

Each step ships on its own and is checked in the browser. Steps 1 to 4 need no ffmpeg except for probing.

## Still open (defaults used unless you say otherwise)
- Keep the original after a re-encode (default) or delete it after the check?
- Audio-only files get audio-only versions of the profiles (default: yes).

## Status

All seven steps are built. Differences from the plan above:

- Files marked for re-encoding are listed in a **Re-encode** page (counts, profile per file, take out) rather than as a block in the folder chart.
- Profiles are in **Setup**. Blank boxes use the built-ins (HEVC video, AAC audio), shown in grey. `{in}` and `{out}` are required, `{out}` comes last, and no shell is involved.
- **Test the profiles** (Re-encode page): a 15 s sample from the middle of up to three files at High/Medium/Low, played beside the original with shared controls. Samples live in `recode-tests/` beside the database and are cleared after a day. Codecs a browser can't play get a small H.264 copy to watch; the sizes shown are the real files'.
- **Start encoding** needs `--allow-moves`, is refused while indexing or applying, runs one file at a time (lowered priority), and can pause, stop and retry. The new file is `name.re-encoded.ext` beside the original, checked with ffprobe before it gets its name. The original is kept.
- The queue is the `reencodes` table (`dst`, `src`, `profile`, `status`, sizes, error).
