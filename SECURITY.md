# Security

Reviewed by the author only, not independently.

## What is enforced
- Serving beyond this machine is refused without a password (12+ characters), TLS and a host name.
- Unknown Host names are refused (DNS rebinding). Changes need a token header (CSRF).
- Login is limited to 10 wrong tries per 5 minutes. Requests have size, time and count limits.
- Moving files is off unless the server is started with `--allow-moves`. Moves are renames only,
  checked against the index just before each one, logged, and reversible.
- Claude's key opens only its own routes, over a read-only copy. It sees every name, size and date;
  it never gets file contents or previews. What you have decided is locked. Its changes wait on a branch.
  Wrong keys are limited to 20 per 5 minutes.
- The compose file runs unprivileged, with a read-only archive and no capabilities.

## Known limits
- On kernels or file systems without rename-without-replace, the app checks and then renames, so a
  file another program creates at that exact target in between would be replaced. Keep others out
  while a run is going, and take a snapshot.
- Folders made by a run copy their parent's Unix permissions, not extended ACLs.
- The app cannot check that you took a snapshot.
- Someone on your network can lock your sign-in for 5 minutes or use up its 64 connections.
- The index holds your file names: protect `state/` and its backups.
- The web server is the project's own code on `rustls` with `ring`.

## Reporting
Use GitHub's private vulnerability reporting on this repository.
