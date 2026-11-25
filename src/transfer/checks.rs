use super::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Verified,
    Missing,
    Different,
    Unverified,
}

/// Evidence for old files without a BLAKE3 field. Filen assigns a new revision
/// UUID on replacement. Neither names nor timestamps are keys. Default is RAM only.
#[derive(Clone, Default)]
pub struct Checks {
    downloads: Arc<Mutex<HashMap<String, String>>>,
    state: Option<PathBuf>,
}
impl Checks {
    /// `dir` is the full application state directory, not XDG_STATE_HOME itself.
    /// Access is lazy and best-effort; the UI thread never opens or creates it.
    pub fn with_state(dir: PathBuf) -> Self {
        Self {
            state: Some(dir),
            ..Self::default()
        }
    }
    pub(super) async fn expected(&self, e: &Entry) -> Option<String> {
        if let Some(hash) = e
            .hash
            .clone()
            .or_else(|| self.downloads.lock().unwrap().get(&e.id).cloned())
        {
            return Some(hash);
        }
        let dir = self.state.clone()?;
        let key = evidence::key(&e.id)?;
        let hash = tokio::task::spawn_blocking(move || evidence::read(&dir, key))
            .await
            .ok()?
            .ok()?;
        self.downloads
            .lock()
            .unwrap()
            .insert(e.id.clone(), hash.clone());
        Some(hash)
    }
    pub(super) async fn downloaded(&self, e: &Entry, digest: String) {
        if e.hash.is_some() || e.id.is_empty() {
            return;
        }
        self.downloads
            .lock()
            .unwrap()
            .insert(e.id.clone(), digest.clone());
        if let Some(dir) = self.state.clone()
            && let Some(key) = evidence::key(&e.id)
        {
            // Failure to retain evidence across sessions must not fail the transfer.
            let _ = tokio::task::spawn_blocking(move || evidence::store(&dir, key, &digest)).await;
        }
    }
    /// Cheap structural checks first. A present directory is *not* verified by
    /// existence: use `tree` for that. Symlinks are never opened or traversed.
    pub async fn file(&self, e: &Entry, path: &Path) -> Result<Status> {
        let place = match Place::resolve(path, false) {
            Ok(p) => p,
            Err(error) if local::not_found(&error) => return Ok(Status::Missing),
            Err(e) => return Err(e),
        };
        let Some(stamp) = place.stamp()? else {
            return Ok(Status::Missing);
        };
        if e.is_dir {
            return Ok(if stamp.kind == Kind::Dir {
                Status::Unverified
            } else {
                Status::Different
            });
        }
        if stamp.kind != Kind::File || stamp.len != e.size {
            return Ok(Status::Different);
        }
        let Some(expected) = self.expected(e).await else {
            return Ok(Status::Unverified);
        };
        let f = place.open_file()?;
        let (read, hash) = local::hash(&f).await?;
        ensure!(
            read == stamp && Some(read) == place.stamp()? && place.still_parent_of(path)?,
            "local path changed during verification"
        );
        Ok(if expected.eq_ignore_ascii_case(&hash) {
            Status::Verified
        } else {
            Status::Different
        })
    }
    pub async fn tree(&self, remote: &Remote, e: &Entry, path: &Path) -> Result<Status> {
        self.verify_tree(remote, e, path).await
    }
    pub(super) async fn verify_tree(
        &self,
        r: &impl Storage,
        e: &Entry,
        path: &Path,
    ) -> Result<Status> {
        let mut seen = HashSet::new();
        let mut pending = vec![(e.clone(), path.to_owned())];
        while let Some((e, p)) = pending.pop() {
            let status = self.file(&e, &p).await?;
            if e.is_dir && status == Status::Unverified {
                ensure!(
                    seen.insert(e.id.clone()),
                    "cycle or repeated Filen directory"
                );
                for child in listing(r, &e).await? {
                    pending.push((child.clone(), p.join(&child.name)));
                }
            } else if status != Status::Verified {
                return Ok(status);
            }
        }
        Ok(Status::Verified)
    }
}
