# 🐳 SortWhale

Index a large media archive, see where the space goes, plan a tidy-up, and apply it as plain
renames you can undo. A single Rust program in a Docker container, with a web page.

**Status: early.** It has not had an independent security review. Keep backups.

- Folder map that fills in while the first scan runs
- Likely duplicates found by sampling, with a full comparison on request
- Identical, contained and repeated folders and projects decided as one item
- Protected folders, and one button to mark everything that can be made again
- Keeper rules with a preview, and "do the same" for other sets between the same folders
- Folders that are mostly (90% or more) somewhere else, with what is only in them
- Leftovers: empty folders and files, "name copy" twins, and what is new since the last scan
- Premiere (`.prproj`) and Final Cut XML (`.fcpxml`) projects read, so moves do not silently
  break media links
- Plans and branches: try layouts side by side without touching a file
- Apply: dry run, pause, resume, verify, undo. Renames only; nothing is deleted or overwritten
- Eases off when the machine is busy (or turn on **Full speed** in Setup)

## Quick start
Needs Docker with Compose, and `openssl`.

```sh
git clone https://github.com/ekoekode/sortwhale
cd sortwhale
./setup.sh /path/to/your/folder                  # only this machine
./setup.sh /path/to/your/folder 192.168.1.10     # or: this machine's address on your network
docker compose up -d --build
```

Open the address `setup.sh` prints and sign in with the password in `secrets/password`. The browser
warns once about the self-made certificate. Then Index → Start.

Do not expose the port to the internet. From outside your network, use a VPN.

The folder must be readable by the user who ran `setup.sh`. Folders on other disks mounted inside
it are skipped.

## Several folders
Setup lists every database (one index per folder). Switch with Activate once indexing is paused or stopped, or add a folder with New database. Delete removes only that index (not your files, and not its earlier backups) and asks for your password. The choice is remembered across updates. In Docker a new folder has to be one the container can see, so mount it first.

## Connect Agent (MCP)
Open **Plan, Connect Agent** in the sidebar of the app: it shows the exact commands for your address, with Copy buttons. In short, an agent (Claude Code, or any MCP client) can read the whole index (names, sizes, hashes, duplicates, projects, suggestions, every plan and branch) and queue plan changes on a branch of any plan for you to accept. It can save the whole index as an SQLite database on your computer to query there. It can also save a snapshot of any plan or branch (CSV of names and marks) to your computer and upload an edited one as a new branch; **Manage plans** does the same by hand. It never gets file contents and has no request that touches files. Turn it off by removing the flag.

1. Make a key on the server: `openssl rand -hex 32 > secrets/claude.key`
2. Add `--claude-key-file /secrets/claude.key` to the command in `compose.yaml`, then `docker compose up -d`.
3. On a Mac with the program built, keep the key in the Keychain and add the server to Claude Code:

```sh
security add-generic-password -s sortwhale-claude -a claude -w
claude mcp add sortwhale -- /path/to/sortwhale mcp https://ADDRESS:8765 --ca secrets/cert.pem
```

## Moving files
The archive is mounted read-only, so Apply can only check. To let it move files: take a snapshot or
backup, remove `:ro` from the archive line in `compose.yaml`, add `--allow-moves` to the command,
and `docker compose up -d`. Put both back afterwards.

## Updating
```sh
git pull
docker compose up -d --build
```
The index, password and certificate stay in `state/` and `secrets/`.

## Development
```sh
cargo test
```
The page in `web/` is built into the program.

## Licence
MIT. See [SECURITY.md](SECURITY.md) for what is protected and what is not.
