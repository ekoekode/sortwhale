# Synology setup notes

Only the steps that differ from the general setup.

## Open folders in File Station
Under Setup, File manager link, use this link template (replace the address with yours):

```
https://your-nas:5001/index.cgi?launchApp=SYNO.SDS.App.FileStation3.Instance&launchParam=openfile%3D{path2}
```

Set "Folder as the file manager shows it" to the shared folder name, for example `/archive`.

## Read-only user
1. Sign in to DSM as an administrator.
2. Control Panel, User & Group, Create. Name it `sortwhale-read` with a long, unique password.
3. Groups: leave only `users`.
4. Shared folder permissions: the archive share is Read only, every other share No access.
5. Application permissions: allow only DSM, File Station and SMB.
6. Check it by trying to make a new folder in the share as that user. It should be refused.

## Snapshots
Take a Snapshot Replication snapshot of the share before moving files (phase 3 asks you to confirm).
