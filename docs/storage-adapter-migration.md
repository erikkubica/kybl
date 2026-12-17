# Storage adapter migration plan

Status: proposed · Owner: — · Last updated: 2026-11-29

Every connection kind should be a driver behind one interface, the way an ORM talks to a
database driver: the app asks for "list this folder", "copy this file", "how big is this
folder", and never knows whether it is talking to S3, SFTP or Google Drive. Today that is true
for every kind except S3, which the app still drives directly through the AWS SDK in about 40
places. This document maps each of those places, says what replaces it, and gives the order to
move them in.

## Why

S3 was the first and, for a long time, only backend. The `Storage` trait came later. Its S3
adapter (`S3Backend`) exists, and jobs and sync already use it, but the older commands kept their
direct S3 code. So most file operations exist twice: an S3 version and a generic version.

That duplication causes real bugs. A fix lands in one copy and not the other, and tests cover one
path only. All of these were found on 2026-11-28 and lived in exactly this split:

| Bug | Where it lived |
| --- | --- |
| Copy and move reset the storage class to STANDARD | the S3 `copy_many` path only |
| Resuming a download threw away the partial file after one failed request | the S3 `download_to` path; the generic `download_resumable` has the same `.ok()?` pattern |
| A folder delete without a trailing `/` also matched `a/bc/` | the S3 delete; WebDAV, Dropbox and DAL already normalised the prefix |
| Stop pressed before an operation registered was lost | handled in `stream_files`, missed in the other ops |

The goal: one implementation per feature, written once against `Storage`, and one test double
that exercises it for every backend.

## Where things stand

### Already adapter-based

- **`Storage`** (`src-tauri/src/storage/mod.rs`, around line 760) is the driver interface.
  - Required methods: `roots`, `list`, `stat`, `read`, `write`, `mkdir`, `delete`, `rename`.
  - Optional methods, with defaults: `create_root`, `walk`, `copy`, `share_link`, `thumbnail`,
    `changes`, `quota`, `set_mode`, `make_link`, `pin_sources`.
- **`Capabilities`** (from `caps()`) describes what a driver can do: folder model, rename mode,
  server copy, share mode, range reads, conditional writes, hashes, tags, storage class, trash,
  versions, multipart and more. The app asks capabilities, not brands.
- **`registry::open(profile_id)`** returns an `Arc<dyn Storage>` for every kind.
- **`generic_cmds`** (`src-tauri/src/storage/generic_cmds.rs`) already implements every
  file-browser command against `dyn Storage`. These are the `Conn::Other` branches.
- **Jobs and sync** run on `dyn Storage`, with the few downcasts listed below.

### The leak

- `storage::connect` returns an enum: `Conn::S3(aws_sdk_s3::Client)` or `Conn::Other(Arc<dyn Storage>)`.
- It looks in a per-connection client cache (`AppState.clients`) first. A connection found there
  never reaches the adapter.

Callers branch on that enum (31 sites), and jobs and sync downcast `dyn Storage` back to S3
through `as_s3()` (9 sites). The AWS SDK is imported outside `storage/` in `commands.rs`,
`files/{doc,filecache,objects,thumbs}.rs`, `state.rs`, `transfer/{multipart,queue}.rs` and the
sync tests.

## Target design

### Rules

1. No code outside `src-tauri/src/storage/s3*.rs` and `transfer/multipart.rs` imports
   `aws_sdk_s3`. A CI check enforces it: a `grep` that fails the build.
2. `storage::connect` returns `Arc<dyn Storage>`. The `Conn` enum is deleted.
3. S3-only abilities are capabilities, never brand checks.
   - A feature only S3 has today (object tags, rewriting headers) is a small extension trait
     that a driver may implement: `fn object_props(&self) -> Option<&dyn ObjectProps>`.
   - That replaces the `as_s3()` downcast and the `s3_only()` errors. Azure and GCS can
     implement it later.
4. Driver quirks stay inside the driver: Hetzner's broken conditional PUT and bulk delete
   (`Quirks`), SSE-C, path style. The app never sees them.
5. No behaviour change per step. Each step moves one feature, keeps its error messages, and must
   be at least as fast as the direct S3 code (see "Performance parity").

### Changes to the trait

The trait already covers most of this. These additions close the remaining gaps:

| Addition | Why | Default for other drivers |
| --- | --- | --- |
| `S3Backend::walk` override: one flat listing (no delimiter), paginated | `folder_size`, search, `list_all_under`, delete-by-prefix and `copy_many` list S3 flat today. The default `walk_by_listing` goes folder by folder, so it would be far slower on S3 | unchanged (`walk_by_listing`) |
| `S3Backend::write` honours `WriteOpts.resume` and `on_part` through `multipart::upload_resumable` | the transfer queue's S3 upload branch exists only for resumable multipart; drives and servers already resume through `WriteOpts` | already implemented by drives and servers |
| `ObjectProps` extension: `props(loc)`, `set_props(loc, Headers)`, `tags(loc)`, `set_tags(loc, tags)` | the Get Info property editor and tags (`files/objects.rs`) | `None`: the UI hides the editor, as it does now via `s3_only()` |
| `Storage::copy_many(items, opts, progress, cancel)` with a default that loops over `copy` | S3 copies in parallel (`COPY_CONCURRENCY`), uses multipart copy past 5 GiB, keeps headers, tags and storage class, and deletes in batches; the generic `move_with` copies one by one | today's `move_with` behaviour |
| `Entry.storage_class` carried through `copy` | the storage-class fix (2026-11-28) passes the class by hand | ignored |
| `Storage::checksum(loc, kind)` (or `Entry.hashes` filled by `stat` with `checksum: true`) | `transfer/verify.rs` asks S3 for part ETags and composite MD5 | `None`: verify falls back to size, as now |
| `Storage::abort_upload(&ResumeState)` | jobs and leftovers abort S3 multipart uploads through `as_s3()` | no-op; drives and servers drop their session or temp file the same way |
| Read errors that tell "changed or gone" (412/416/404) apart from "try again" | resume must keep the partial file on transient errors (the 2026-11-28 bug) | `ErrKind` already has the kinds; drivers must map them correctly |

Things that already exist and only need callers moved: `roots` and `create_root` (buckets),
`share_link` (presign), `mkdir`, `delete` (batched, with progress and cancel), `stat` (ETag and
version for cache identity), `read` with range and `if_match`.

## Site-by-site map

Line numbers are as of the commit this document was written against; search for the function
name if they drift.

### File browser commands (`src-tauri/src/commands.rs`)

| Line | Function | Replace with | Notes |
| ---: | --- | --- | --- |
| 435 | `list_buckets` | `generic::list_buckets` (`roots`) | `S3Backend::roots` must keep the region and creation date the UI shows |
| 459 | `create_bucket` | `generic::create_bucket` (`create_root`) | keep the region-specific `LocationConstraint` |
| 501 | `list_objects` | `generic::list_objects` (`list`) | the page must keep `storageClass` and the continuation token format |
| 701 | `folder_size` | `generic::folder_size` (`walk`) | **needs the flat `walk` first** |
| 765 | `search_objects` | `generic::search_objects` (`walk`) | **needs the flat `walk` first** |
| 894 | `head_object` | `generic::head_object` (`stat`) | `Entry` must carry every header the info panel shows: content-type, cache-control, metadata, SSE, version |
| 924 | `get_text_preview` | `generic::get_text_preview` (`read` with range) | — |
| 982 | `get_object_bytes` | `generic::get_object_bytes` | the S3 branch skips the file cache: make caching a capability-driven choice, not a brand check |
| 1023 | `presign_get` | `generic::presign_get` (`share_link`) | keep the 7-day cap and SSE-C handling |
| 1049 | `create_folder` | `generic::create_folder` (`mkdir`) | S3 writes a `prefix/` marker object; `S3Backend::mkdir` already does |
| 1106 | `delete_objects` | `generic::delete_objects` (`delete`) | prefix normalisation is already inside `S3Backend::delete`; keep the bulk-delete fallback (`Quirks.bulk_delete`) |
| 1478 | `copy_or_move` | `generic::copy_or_move` | **needs `copy_many`** |
| 1504 | `move_many` | `generic::move_many` | **needs `copy_many`**; the hardest site: progress events, cancel, partial-failure reporting ("N of M done, rest untouched") |
| 1616 | `list_all_under` | `generic::list_all_under` | **needs the flat `walk` first** |
| 1665 | `stream_files` | `walk_files` streaming | **needs the flat `walk` first** |

### Transfers

| File:line | Function | Replace with | Notes |
| --- | --- | --- | --- |
| `transfer/queue.rs:902` | `spawn_transfer`, upload | `generic_cmds::upload_with` with `WriteOpts.resume` and `on_part` | **needs resumable `S3Backend::write`**; keep adopt and give-up of kept multipart uploads (`resume::give_up`) and the part-size note used by verify |
| `transfer/queue.rs:1003` | `spawn_transfer`, download | `generic_cmds::download_resumable` | first port the 2026-11-28 resume fix (retry transient errors, keep the partial file) into `download_resumable`, which still has the old pattern |
| `transfer/verify.rs:235` | `remote` | `checksum` / `Entry.hashes` | composite multipart ETags need the part size the upload used |

### Files and editor

| File:line | Function | Replace with | Notes |
| --- | --- | --- | --- |
| `files/doc.rs:405` | `open_bytes` | `other_open` | keep the `version` field and KMS handling |
| `files/doc.rs:514` | `save_bytes` | `other_save` | conditional writes: `S3Backend::put_bytes` and `compare` already do If-Match or HEAD-compare per `Quirks` |
| `files/filecache.rs:100` | `cacheable` | `caps()` (e.g. `!local_paths`) | delete the brand check |
| `files/filecache.rs:381` | `current` | `stat` | the cache identity is ETag plus version plus size; `Entry` carries all three |
| `files/placeholders.rs:404, 443` | `placeholder_head` | `stat` | — |
| `files/thumbs.rs:403` | `make_thumbnail` | `read` with range | `ThumbMode::Local` already says "make it locally" |
| `files/objects.rs:51` | `existing_keys` | `generic_cmds::existing_keys` | the generic version lists once when 20 or more names share a folder, which is as fast |
| `files/objects.rs:206, 271, 289` | `update_object_props`, `get_object_tags`, `put_object_tags` | `ObjectProps` extension | the frontend keeps hiding these when the driver returns `None` |

### Jobs and sync (`as_s3()` downcasts)

| File:line | Function | Replace with |
| --- | --- | --- |
| `sync/manager.rs:177` | `open_remote` | `registry::open` only |
| `sync/runner.rs:237` | `exec_transfer` | `generic_cmds::download` (resumable) |
| `jobs/mod.rs:312` | `abort_uploads_later` | `abort_upload` |
| `jobs/copy.rs:132` | `abort_upload` | `abort_upload` |
| `jobs/copy.rs:573` | `stream` | resumable `write` |
| `jobs/plan.rs:128-146` | `plan` | the flat `walk` (the S3 flat listing with tokens) |
| `jobs/run.rs:424, 711` | `work`, `stopped_at` | `abort_upload` |

### Connection layer

| File | Change |
| --- | --- |
| `storage/mod.rs:1035` `connect` | return `Arc<dyn Storage>`; delete `Conn` |
| `state.rs:169` `AppState.clients` | moves inside the registry: `S3Backend` holds its client and the registry caches backends (`OPEN`), so the separate client map goes |
| `state.rs:1029-1040` `client_for` | used only by `S3Backend` construction, `transfer/leftovers.rs` and `transfer/resume.rs`; those two move to `abort_upload` |
| `agent/mod.rs` `e2e_seed` (debug only) | seeds `AppState.clients` today; must seed the registry instead, so the e2e script still never touches the keychain |

## Order of work

Each phase is one PR or a few small ones. Every PR must leave all tests and the end-to-end script
green, and must not slow down the benchmarks below.

**Phase 0: safety net (do first, no behaviour change)**
1. `FakeStorage`: an in-memory `Storage` with switches for failures (drop after N bytes, 503,
   412, slow answers, a file changing mid-read). Run the `generic_cmds` tests against it.
2. Parity tests: the same scenarios against `FakeStorage`, s3mock (`KYBL_TEST_MULTIPART_ENDPOINT`)
   and rclone S3 (`KYBL_TEST_ENDPOINT`): list, stat, copy and move a folder, delete by prefix,
   resume a download, resume an upload, storage class kept, headers kept.
3. Benchmarks against s3mock: list 100k keys, `folder_size` of 100k keys, copy 10k small
   objects, delete 10k, download and upload 1 GiB. Record the baseline numbers in this file.
4. A CI check that counts `Conn::S3` and `as_s3()` uses and fails if the count goes up.

**Phase 1: reads (low risk).** `head_object`, `get_text_preview`, `get_object_bytes`,
`presign_get`, `list_buckets`, `create_bucket`, `create_folder`, `placeholder_head`, thumbnails,
file-cache identity, editor open.

**Phase 2: listing.** Add the flat `S3Backend::walk`, then move `list_objects`,
`list_all_under`, `stream_files`, `search_objects`, `folder_size`, `existing_keys`, and the jobs
planner's S3 listing.

**Phase 3: writes and properties.** Editor save, `ObjectProps` (props and tags).

**Phase 4: delete.** `delete_objects`.

**Phase 5: copy and move.** Add `copy_many` with the S3 override (parallel, multipart copy,
headers, tags and storage class kept, batched source deletes). Move `move_many` and
`copy_or_move`. This is the riskiest step: it loses data if wrong. It needs the parity tests for
partial failure, cancel mid-way, move onto itself, a folder into itself, and cross-bucket moves.

**Phase 6: transfers.** Resumable `S3Backend::write`; port the resume fix into
`download_resumable`; move the queue's upload and download; move verify to `checksum`.

**Phase 7: jobs and sync.** Remove the remaining `as_s3()` downcasts through `abort_upload` and
resumable `write`.

**Phase 8: cleanup.** Delete `Conn`, move `AppState.clients` into the registry, delete the dead S3
branches of `commands.rs`, `files/*` and `transfer/*`, and turn on the CI check that confines
`aws_sdk_s3`.

Rough size: phases 0, 1 and 4 are small; 2, 3 and 7 are medium; 5 and 6 are large. Expect around
1,500 lines of S3-specific code to disappear.

## Testing and verification per step

- Unit tests (`cargo test --lib`) with the S3 integration endpoints set:
  `KYBL_TEST_ENDPOINT` (rclone serve s3) and `KYBL_TEST_MULTIPART_ENDPOINT` (s3mock).
- `scripts/agent-e2e.sh`: the end-to-end script, which drives every file operation over S3 and
  WebDAV through the real app.
- The parity tests and benchmarks from phase 0.
- A manual pass against a real Hetzner bucket. Its quirks are where differences show: copy,
  part-number reads, conditional PUT and idle connections.
- `cargo xwin check --target x86_64-pc-windows-msvc`: the code is shared with Windows.

## Performance parity

The trait call itself costs nothing measurable: it wraps the same SDK calls. Speed is lost only
if a generic path does more requests than the direct code did. The places to watch:

- **Listing.** Flat on S3, never folder by folder (the `walk` override).
- **Copy.** Parallel server-side copies; multipart copy past 5 GiB; no download and re-upload.
- **Existence checks.** One listing per folder past 20 names (`existing_keys` already does this).
- **Clients.** One SDK client per connection, reused, as the client cache does today.

## Risks

| Risk | Mitigation |
| --- | --- |
| A subtle S3 behaviour (header kept, error text, quirk) lost in the move | parity tests per feature; error messages compared in tests; one feature per PR |
| Speed regression | benchmarks in phase 0; the flat `walk` and parallel `copy_many` before moving their callers |
| Copy or move losing data | phase 5 only after the fake-failure tests exist; source deleted only after verified copies, as today |
| Resume regressions | port the 2026-11-28 fix and its test (`a_busy_server_on_resume_never_restarts_the_download`) to the generic path first |
| The e2e harness touching the keychain | move `e2e_seed` to seed the registry in the same PR as phase 8 |

## Done when

- `grep -rn "Conn::S3\|as_s3()" src-tauri/src` finds nothing.
- `aws_sdk_s3` is imported only in `storage/s3*.rs` and `transfer/multipart.rs`, enforced in CI.
- Every file-browser command has one implementation, and `FakeStorage` tests cover it.
- The benchmarks are within 5% of the baseline.

## Open questions

1. Should `ObjectProps` live on the trait as optional methods, or as the extension accessor
   proposed above? The accessor keeps the trait small; optional methods are simpler to call.
2. `copy_many` on the trait, or a smarter generic `move_with` that uses `copy` concurrently when
   `caps.server_copy` allows? The second keeps the trait smaller, but then multipart copy and
   storage class have to fit inside `copy`.
3. Should mobile (which shares this backend) get the same CI confinement check now or after
   phase 8?
