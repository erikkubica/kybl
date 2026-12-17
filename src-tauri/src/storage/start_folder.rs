//! A server connection's "Start in folder" is where it opens, not a wall: its root "" is that
//! folder (as it always was, so saved places, favorites and sync pairs keep their meaning), and
//! the root [`TOP`] is the server's whole tree, which Up from the start folder's top goes on into.
//!
//! The backend inside works on keys from the server's top; [`StartFolder`] maps root "" onto
//! them by putting the start folder in front (and taking it off what comes back).

use std::{
    ops::Range,
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc},
    time::Duration,
};

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::stream::BoxStream;

use super::{
    net::{key_parts, top_refused},
    walk_by_listing, walk_parallel, Capabilities, ConnKind, Entry, HashKind, Loc, Page, PartRecord, Progress, Quota, ReadStream, RootInfo, SResult, Storage,
    StorageError, WriteOpts, WriteOutcome, WriteSource,
};

/// The root of a server connection that is the server's whole tree.
pub const TOP: &str = "/";

/// A backend whose keys start at the server's top, and which knows where its start folder is.
#[async_trait]
pub trait StartAt: Storage {
    /// The start folder as a key from the server's top: "" for the top itself, else ending with
    /// "/". Signs in when it isn't known yet (which also checks the folder is there).
    async fn start_key(&self) -> SResult<String>;
}

pub struct StartFolder<B> {
    inner: B,
    /// how many folders a walk lists at once (0: one by one, as the default walk)
    walk_width: usize,
}

impl<B: StartAt> StartFolder<B> {
    pub fn new(inner: B, walk_width: usize) -> Self {
        Self { inner, walk_width }
    }

    pub fn inner(&self) -> &B {
        &self.inner
    }

    /// What goes in front of a key of `root`: nothing for [`TOP`].
    async fn front(&self, root: &str) -> SResult<String> {
        if root == TOP { Ok(String::new()) } else { self.inner.start_key().await }
    }

    /// `key` of `root` as the backend's key.
    async fn key_in(&self, root: &str, key: &str) -> SResult<String> {
        key_parts(key)?;
        Ok(format!("{}{key}", self.front(root).await?))
    }

    async fn loc_in(&self, l: &Loc) -> SResult<Loc> {
        Ok(Loc { root: TOP.into(), path: self.key_in(&l.root, &l.path).await? })
    }

    /// The start folder's top itself can't be deleted or moved, as the top of a connection never could.
    fn refuse_top(root: &str, key: &str) -> SResult<()> {
        if root != TOP && key_parts(key)?.is_empty() {
            return Err(top_refused());
        }
        Ok(())
    }
}

/// A backend key as a key of the root `front` was put on: None when it is outside it.
fn key_out(front: &str, key: &str) -> Option<String> {
    if front.is_empty() {
        return Some(key.to_string());
    }
    key.strip_prefix(front).map(str::to_string).or_else(|| (format!("{key}/") == front || key == front.trim_end_matches('/')).then(String::new))
}

fn entry_out(front: &str, mut e: Entry) -> Option<Entry> {
    e.key = key_out(front, &e.key)?;
    Some(e)
}

fn outcome_out(front: &str, o: WriteOutcome) -> WriteOutcome {
    match o {
        WriteOutcome::Done(e) => {
            let key = e.key.clone();
            WriteOutcome::Done(entry_out(front, e).unwrap_or_else(|| Entry { key, ..Default::default() }))
        }
        WriteOutcome::Conflict(e) => WriteOutcome::Conflict(e.and_then(|e| entry_out(front, e))),
        WriteOutcome::Cancelled => WriteOutcome::Cancelled,
    }
}

#[async_trait]
impl<B: StartAt> Storage for StartFolder<B> {
    fn kind(&self) -> ConnKind {
        self.inner.kind()
    }

    fn caps(&self) -> &Capabilities {
        self.inner.caps()
    }

    fn place_id(&self) -> Option<String> {
        self.inner.place_id()
    }

    /// The one root, the start folder, and where it is in the server's tree.
    async fn roots(&self) -> SResult<Vec<RootInfo>> {
        let mut roots = self.inner.roots().await?;
        let start = self.inner.start_key().await?;
        for r in roots.iter_mut().filter(|r| r.id.is_empty()) {
            r.start = Some(start.clone()).filter(|s| !s.is_empty());
        }
        Ok(roots)
    }

    async fn list(&self, root: &str, dir: &str, token: Option<String>) -> SResult<Page> {
        let front = self.front(root).await?;
        key_parts(dir)?;
        let page = self.inner.list(TOP, &format!("{front}{dir}"), token).await?;
        Ok(Page {
            folders: page.folders.iter().filter_map(|k| key_out(&front, k)).collect(),
            objects: page.objects.into_iter().filter_map(|e| entry_out(&front, e)).collect(),
            next_token: page.next_token,
            folder_info: page.folder_info.into_iter().filter_map(|e| entry_out(&front, e)).collect(),
        })
    }

    /// Folder by folder with [`list`](Storage::list), several at once where the backend can.
    fn walk<'a>(&'a self, root: &'a str, dir: &'a str) -> BoxStream<'a, SResult<Vec<Entry>>> {
        if self.walk_width == 0 { walk_by_listing(self, root, dir) } else { walk_parallel(self, root, dir, self.walk_width) }
    }

    /// Commands on the server take a root with every key (`SftpBackend::root_path`): its own
    /// keys start at the server's top.
    fn as_sftp(&self) -> Option<&super::sftp::SftpBackend> {
        self.inner.as_sftp()
    }

    async fn stat(&self, root: &str, path: &str) -> SResult<Option<Entry>> {
        let front = self.front(root).await?;
        let key = self.key_in(root, path).await?;
        Ok(self.inner.stat(TOP, &key).await?.and_then(|e| entry_out(&front, e)))
    }

    async fn read(&self, root: &str, path: &str, range: Option<Range<u64>>, if_match: Option<&str>) -> SResult<ReadStream> {
        self.inner.read(TOP, &self.key_in(root, path).await?, range, if_match).await
    }

    async fn write(
        &self,
        root: &str,
        path: &str,
        src: WriteSource,
        opts: WriteOpts<'_>,
        progress: Progress<'_>,
        cancel: &Arc<AtomicBool>,
    ) -> SResult<WriteOutcome> {
        let front = self.front(root).await?;
        let key = self.key_in(root, path).await?;
        // an upload carried on names its temporary file by key, kept by the caller as root "" had it
        let WriteOpts { content_type, preserve_meta, precondition, part_size, parts_in_flight, resume, on_part, modified } = opts;
        let resume = resume.map(|mut r| {
            r.upload_id = format!("{front}{}", r.upload_id);
            r
        });
        let told = on_part.map(|f| {
            let front = front.clone();
            move |mut p: PartRecord| {
                if let Some(k) = key_out(&front, &p.etag) {
                    p.etag = k;
                }
                f(p)
            }
        });
        let opts = WriteOpts {
            content_type,
            preserve_meta,
            precondition,
            part_size,
            parts_in_flight,
            resume,
            on_part: told.as_ref().map(|f| f as &(dyn Fn(PartRecord) + Send + Sync)),
            modified,
        };
        Ok(outcome_out(&front, self.inner.write(TOP, &key, src, opts, progress, cancel).await?))
    }

    async fn mkdir(&self, root: &str, dir: &str) -> SResult<()> {
        self.inner.mkdir(TOP, &self.key_in(root, dir).await?).await
    }

    async fn delete(
        &self,
        root: &str,
        files: &[String],
        dirs: &[String],
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(u64, u64) + Send + Sync),
    ) -> SResult<(u64, u64)> {
        let (mut f, mut d) = (Vec::with_capacity(files.len()), Vec::with_capacity(dirs.len()));
        for k in files {
            Self::refuse_top(root, k)?;
            f.push(self.key_in(root, k).await?);
        }
        for k in dirs {
            Self::refuse_top(root, k)?;
            d.push(self.key_in(root, k).await?);
        }
        self.inner.delete(TOP, &f, &d, cancel, on_progress).await
    }

    async fn copy(&self, from: &Loc, to: &Loc, is_dir: bool) -> SResult<()> {
        self.inner.copy(&self.loc_in(from).await?, &self.loc_in(to).await?, is_dir).await
    }

    async fn pin_sources(&self, from: &[(Loc, bool)]) -> SResult<()> {
        let mut all = Vec::with_capacity(from.len());
        for (l, d) in from {
            all.push((self.loc_in(l).await?, *d));
        }
        self.inner.pin_sources(&all).await
    }

    async fn unpin_sources(&self, from: &[(Loc, bool)]) {
        let mut all = Vec::with_capacity(from.len());
        for (l, d) in from {
            if let Ok(l) = self.loc_in(l).await {
                all.push((l, *d));
            }
        }
        self.inner.unpin_sources(&all).await
    }

    /// Between the start folder and the rest of the server too: both are the same tree.
    async fn rename(&self, from: &Loc, to: &Loc, is_dir: bool) -> SResult<()> {
        Self::refuse_top(&from.root, &from.path)?;
        self.inner.rename(&self.loc_in(from).await?, &self.loc_in(to).await?, is_dir).await
    }

    async fn share_link(&self, loc: &Loc, ttl: Option<Duration>) -> SResult<String> {
        self.inner.share_link(&self.loc_in(loc).await?, ttl).await
    }

    async fn thumbnail(&self, loc: &Loc, e: &Entry) -> SResult<Option<Bytes>> {
        let l = self.loc_in(loc).await?;
        let e = Entry { key: self.key_in(&loc.root, &e.key).await?, ..e.clone() };
        self.inner.thumbnail(&l, &e).await
    }

    async fn quota(&self) -> SResult<Option<Quota>> {
        self.inner.quota().await
    }

    async fn set_mode(&self, root: &str, path: &str, mode: u32) -> SResult<()> {
        self.inner.set_mode(TOP, &self.key_in(root, path).await?, mode).await
    }

    /// `target` is a server path (or one relative to the link's folder), not a key: as it is.
    async fn make_link(&self, root: &str, path: &str, target: &str) -> SResult<()> {
        self.inner.make_link(TOP, &self.key_in(root, path).await?, target).await
    }

    async fn resolve_link(&self, root: &str, path: &str) -> SResult<Entry> {
        let front = self.front(root).await?;
        let e = self.inner.resolve_link(TOP, &self.key_in(root, path).await?).await?;
        let key = e.key.clone();
        entry_out(&front, e).ok_or_else(|| StorageError::other(format!("The original is outside this connection's start folder: /{}", key.trim_end_matches('/'))))
    }

    fn local_path(&self, _root: &str, _path: &str) -> Option<PathBuf> {
        None
    }

    async fn remote_hash(&self, root: &str, path: &str, size: u64) -> SResult<Option<(HashKind, String)>> {
        self.inner.remote_hash(TOP, &self.key_in(root, path).await?, size).await
    }
}

#[cfg(test)]
mod tests {
    use super::key_out;

    #[test]
    fn keys_come_back_relative_to_the_start_folder() {
        assert_eq!(key_out("", "a/b"), Some("a/b".into()));
        assert_eq!(key_out("www/", "www/a/b.txt"), Some("a/b.txt".into()));
        assert_eq!(key_out("www/", "www/"), Some("".into()));
        assert_eq!(key_out("www/", "www"), Some("".into()));
        assert_eq!(key_out("www/", "wwwx/a"), None);
        assert_eq!(key_out("www/", "etc/passwd"), None);
    }
}
