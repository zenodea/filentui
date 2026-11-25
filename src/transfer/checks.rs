use super::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Verified,
    Missing,
    Different,
    Unverified,
}

/// Session evidence for old files without a BLAKE3 field. Filen assigns a new
/// revision UUID on content replacement. Neither names nor timestamps are keys.
#[derive(Clone, Default)]
pub struct Checks {
    downloads: Arc<Mutex<HashMap<String, String>>>,
}
impl Checks {
    pub(super) fn expected(&self, e: &Entry) -> Option<String> {
        e.hash
            .clone()
            .or_else(|| self.downloads.lock().unwrap().get(&e.id).cloned())
    }
    pub(super) fn downloaded(&self, e: &Entry, digest: String) {
        if e.hash.is_none() && !e.id.is_empty() {
            self.downloads.lock().unwrap().insert(e.id.clone(), digest);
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
        let Some(expected) = self.expected(e) else {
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
