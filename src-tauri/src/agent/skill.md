---
name: kybl
description: Work with the user's files on their S3 buckets, SFTP/FTP/WebDAV servers and cloud drives (Google Drive, OneDrive, Dropbox) through the Kybl app, without ever handling their keys. Use when the user mentions Kybl, their buckets, storage, servers or drives, or asks to upload, download, list, search, move, delete or share (get a link to) files kept there.
---

<!-- kybl-skill: installed by Kybl (Settings → AI agents); Kybl replaces this file on updates -->

# Kybl

Kybl is the user's file manager. It holds their connections and keys; you ask it to act through the `kybl` command and never see a secret. The user decides per connection what agents may do (Kybl → Settings → AI agents), and Kybl asks them before anything is deleted or replaced.

The command: `~/.kybl/bin/kybl` (Windows: `%USERPROFILE%\.kybl\bin\kybl.cmd`). Inside Kybl's own terminal it is also in `$KYBL_CLI`. It starts Kybl in the menu bar if it isn't running.

## Places

`connection:root/path`: a connection by name (or id), a root (S3 bucket, drive), a path inside it. Folders end with `/`. Servers (SFTP, FTP, WebDAV) and Dropbox have one root and no root part: `Server:var/www/`, and `kybl ls Server:` lists their top folder.

```
kybl connections                      # what you may use, with your access level
kybl ls Production                    # its roots (buckets, drives)
kybl ls Production:photos/2024/       # a folder
kybl stat Production:photos/a.jpg
kybl cat Production:config/app.yaml   # text, up to 256 KB (--max-bytes N)
kybl find Production:photos/ beach    # names containing "beach" (--regex, --case-sensitive)
kybl du Production:photos/            # folder size
kybl share Production:photos/a.jpg --expires 1d      # a link anyone can open (60s to 7d)
kybl mkdir Production:photos/new/
kybl upload ./build Production:site/                 # files or whole folders (several: kybl upload a b c Production:dir/)
kybl download Production:photos/2024/ ./photos       # a file or a whole folder
kybl cp Production:a/x.txt Production:b/             # same connection
kybl mv Production:a/old.txt Production:a/new.txt
kybl rm Production:tmp/x.txt Production:tmp/old/
kybl transfers                         # what is uploading or downloading now
```

Add `--json` for machine-readable output. Quote places with spaces: `kybl ls "My Drive:Projects/"`.

## Rules

- Existing files are never replaced unless you pass `--overwrite`. On an "already there" answer, nothing was uploaded: ask the user before retrying with it.
- Downloads never replace a local file: without `--overwrite` an existing one is kept and the new file gets a numbered name (`a (1).jpg`).
- Local files: only in the user's home folder (not hidden folders right in it, `~/Library` or AppData) and the temporary folder. Links inside folders are not uploaded.
- Share links on S3/Azure/GCS are signed URLs that expire by themselves; on cloud drives `share` makes a public link in the account, so it asks the user.
- Deletes, moves over existing files and `--overwrite` may wait for the user to click Allow in Kybl (up to 5 minutes). Tell the user to look at Kybl when you run one.
- A folder written without its `/` is answered with a hint: add the `/`.
- Exit codes: 0 done, 1 failed, 2 wrong use, 3 refused, declined or cancelled (don't retry: tell the user; access is changed in Kybl → Settings → AI agents), 4 Kybl not reachable.
- Uploads and downloads show in Kybl's transfer list and carry on there if you stop waiting (`--no-wait` returns at once).
- Never ask the user for their storage keys: Kybl already has them.
