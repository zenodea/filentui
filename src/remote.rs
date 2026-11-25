//! Keep SDK keys behind the adapter; the UI gets metadata and opaque shared-folder handles.
pub mod notes;
mod session;
pub mod shares;
use anyhow::{Context, Result, anyhow, bail, ensure};
use filen_sdk_rs::{
    ErrorKind,
    auth::{Client, http::ClientConfig, unauth::UnauthClient},
    fs::{
        HasName, HasParent, HasRemoteInfo, HasUUID,
        categories::{DirType, Normal},
        dir::RemoteDirectory,
        file::{
            RemoteFile,
            traits::{HasFileInfo, HasRemoteFileInfo},
        },
    },
    io::client_impl::IoSharedClientExt,
};
use futures_util::io::{AsyncReadExt, AsyncWriteExt};
pub use session::forget_login;
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Mutex;
use tokio_util::{
    compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt},
    sync::CancellationToken,
};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

/// The SDK normalizes a new name to NFC before hashing its Unicode lowercase form.
pub fn name_key(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// The version's UUID (not the lineage's stable UUID).
    pub id: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// UTC milliseconds: modification time, then creation time, then Filen's server timestamp.
    /// Folders have no modification time in the SDK.
    pub recent_ms: i64,
    pub favourite: bool,
    /// Lowercase hex BLAKE3 of the entire plaintext, when supplied by Filen.
    pub hash: Option<String>,
}

impl Entry {
    fn directory(dir: &RemoteDirectory) -> Result<Self> {
        Ok(Self {
            id: dir.uuid().to_string(),
            name: dir
                .name()
                .context("Filen could not decrypt a folder name")?
                .to_owned(),
            is_dir: true,
            size: 0,
            favourite: dir.favorited(),
            recent_ms: dir
                .created()
                .unwrap_or_else(|| dir.timestamp())
                .timestamp_millis(),
            hash: None,
        })
    }

    fn file(file: &RemoteFile) -> Result<Self> {
        Ok(Self {
            id: file.uuid().to_string(),
            name: file
                .name()
                .context("Filen could not decrypt a file name")?
                .to_owned(),
            is_dir: false,
            size: file.size(),
            favourite: file.favorited(),
            recent_ms: file
                .last_modified()
                .or_else(|| file.created())
                .unwrap_or_else(|| file.timestamp())
                .timestamp_millis(),
            hash: file.hash().map(|h| h.as_sized_str().to_string()),
        })
    }
}

/// Account-wide byte counts; Filen can report a zero (unknown) quota.
#[derive(Clone, Copy, Debug)]
pub struct Storage {
    pub used: u64,
    pub limit: u64,
    pub versions: u64,
    pub unfinished: u64,
}

#[derive(Clone)]
pub struct Remote {
    client: Arc<Client>,
    // The SDK shares its server lease across clones; it isn't an in-process mutex.
    writing: Arc<Mutex<()>>,
    // Notes have their own lease, so an in-flight note save needn't serialize drive writes.
    writing_notes: Arc<Mutex<()>>,
}

/// Total bytes for this file (not a delta). A progress notification isn't a commit.
pub type Progress = Arc<dyn Fn(u64) + Send + Sync>;

fn cumulative(progress: Progress) -> Progress {
    let total = AtomicU64::new(0);
    Arc::new(move |delta| progress(total.fetch_add(delta, Ordering::Relaxed) + delta))
}

#[derive(Clone, Debug)]
pub enum Collision {
    Fail,
    /// The exact revision the user explicitly agreed to replace.
    Replace(String),
}

impl Collision {
    fn check(&self, entry: Option<&Entry>) -> Result<()> {
        ensure!(!entry.is_some_and(|e| e.is_dir), "destination is a folder");
        match self {
            Self::Fail => ensure!(entry.is_none(), "destination file already exists"),
            Self::Replace(id) => ensure!(
                entry.is_some_and(|e| e.id == *id),
                "destination changed; refresh before replacing"
            ),
        }
        Ok(())
    }
}

/// A legacy name hash may not agree with the decrypted name. A lone listed directory
/// can still be reused by UUID without a write. For a file, require both views to agree:
/// writing with today's hash cannot safely replace a file indexed under another hash.
fn reconcile_destination(
    name: &str,
    entries: Vec<Entry>,
    file: Option<String>,
    dir: Option<String>,
) -> Result<Option<Entry>> {
    let key = name_key(name);
    let mut matching = entries.into_iter().filter(|e| name_key(&e.name) == key);
    let entry = matching.next();
    ensure!(
        matching.next().is_none(),
        "multiple remote items have this destination name"
    );
    match (&entry, file, dir) {
        (None, None, None) => Ok(None),
        (Some(e), None, None) if e.is_dir => Ok(entry),
        (Some(e), None, Some(id)) if e.is_dir && e.id == id => Ok(entry),
        (Some(e), Some(id), None) if !e.is_dir && e.id == id => Ok(entry),
        _ => bail!("Filen's name lookup and folder listing disagree; refusing to write"),
    }
}

// SDK errors can carry a response, URL or decrypted metadata. Never surface their raw payloads.
fn sdk_error(e: filen_sdk_rs::Error) -> anyhow::Error {
    anyhow!("Filen: {:?}", e.kind())
}

/// Prompts before entering raw mode. Remembering a login is always opt-in.
pub async fn login() -> Result<Remote> {
    ensure!(
        io::stdin().is_terminal(),
        "interactive terminal required to sign in"
    );
    let client = UnauthClient::from_config(ClientConfig::default()).map_err(sdk_error)?;
    let keyring = session::Keyring::desktop();
    let restored = match &keyring {
        Some(store) => store.restore(&client).await,
        None => None,
    };
    let session = match restored {
        Some(session) => session,
        None => {
            let session = manual_login(&client).await?;
            if let Some(store) = keyring {
                store.offer(&session);
            }
            session
        }
    };
    Ok(Remote {
        client: Arc::new(session),
        writing: Arc::default(),
        writing_notes: Arc::default(),
    })
}

async fn manual_login(client: &UnauthClient) -> Result<Client> {
    eprint!("Filen email: ");
    io::stderr().flush()?;
    let mut email = String::new();
    io::stdin().read_line(&mut email)?;
    let email = email.trim().to_owned();
    ensure!(!email.is_empty(), "email is required");
    let password = Zeroizing::new(rpassword::prompt_password("Password: ")?);
    ensure!(!password.is_empty(), "password is required");
    match client.login(email.clone(), &password, "XXXXXX").await {
        Err(e) if matches!(e.kind(), ErrorKind::Enter2fa | ErrorKind::Wrong2fa) => {
            let code = Zeroizing::new(rpassword::prompt_password("Two-factor code: ")?);
            ensure!(!code.trim().is_empty(), "two-factor code is required");
            client.login(email, &password, code.trim()).await
        }
        result => result,
    }
    .map_err(sdk_error)
}

impl Remote {
    /// Call after joining transfers so the SDK has a chance to release its drive leases.
    pub async fn shutdown(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.client.wait_for_lock_releases())
            .await;
    }

    pub fn root(&self) -> Entry {
        Entry {
            id: self.client.root().uuid().to_string(),
            name: "Filen".into(),
            is_dir: true,
            size: 0,
            favourite: false,
            recent_ms: 0,
            hash: None,
        }
    }

    async fn folder(&self, entry: &Entry) -> Result<DirType<'_, Normal>> {
        ensure!(entry.is_dir, "not a remote folder");
        let id = entry.id.parse().context("invalid Filen directory ID")?;
        if id == self.client.root().uuid() {
            return Ok(self.client.root().into());
        }
        let dir = self.client.get_dir(id).await.map_err(sdk_error)?;
        ensure!(!dir.parent().is_trash(), "folder is in the trash");
        Ok(dir.into())
    }

    pub async fn storage(&self) -> Result<Storage> {
        let info = self.client.get_user_info().await.map_err(sdk_error)?;
        Ok(Storage {
            used: info.storage_used,
            limit: info.max_storage,
            versions: info.versioned_storage,
            unfinished: info.unfinished_storage,
        })
    }

    pub async fn list(&self, folder: &Entry) -> Result<Vec<Entry>> {
        self.entries(&self.folder(folder).await?).await
    }

    /// Both SDK setters update their object from the server's response, not the request.
    pub async fn set_favourite(&self, entry: &Entry, parent_id: &str, value: bool) -> Result<bool> {
        let id = entry.id.parse().context("invalid Filen item ID")?;
        if entry.is_dir {
            let mut dir = self.client.get_dir(id).await.map_err(sdk_error)?;
            ensure!(
                dir.parent().to_str().as_ref() == parent_id,
                "folder moved; refresh the listing"
            );
            self.client
                .set_dir_favorite(&mut dir, value)
                .await
                .map_err(sdk_error)?;
            Ok(dir.favorited())
        } else {
            let mut info = self
                .client
                .get_file_with_info(id)
                .await
                .map_err(sdk_error)?;
            ensure!(
                !info.versioned && !info.trash && info.file.parent().to_str().as_ref() == parent_id,
                "file changed; refresh the listing"
            );
            self.client
                .set_file_favorite(&mut info.file, value)
                .await
                .map_err(sdk_error)?;
            Ok(info.file.favorited())
        }
    }

    async fn entries(&self, parent: &DirType<'_, Normal>) -> Result<Vec<Entry>> {
        let (dirs, files) = self
            .client
            .list_dir(parent, None::<&fn(u64, Option<u64>)>)
            .await
            .map_err(sdk_error)?;
        dirs.iter()
            .map(Entry::directory)
            .chain(files.iter().map(Entry::file))
            .collect()
    }

    /// Read both views while the caller holds the drive-write lease.
    async fn destination(&self, parent: &DirType<'_, Normal>, name: &str) -> Result<Option<Entry>> {
        let lookups = async {
            tokio::try_join!(
                self.client.file_exists(name, parent),
                self.client.dir_exists(parent, name)
            )
            .map_err(sdk_error)
        };
        let (entries, (file, dir)) = tokio::try_join!(self.entries(parent), lookups)?;
        reconcile_destination(
            name,
            entries,
            file.map(|id| id.to_string()),
            dir.map(|id| id.to_string()),
        )
    }

    /// Writes only into an existing empty regular staging file; the caller owns its cleanup
    /// and publication. It can be a path to an already-open FD. Never pass the final path.
    pub async fn download(
        &self,
        file: &Entry,
        staging: &Path,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<()> {
        ensure!(!file.is_dir, "not a remote file");
        cancel
            .run_until_cancelled(async {
                let info = self
                    .client
                    .get_file_with_info(file.id.parse().context("invalid Filen file ID")?)
                    .await
                    .map_err(sdk_error)?;
                ensure!(
                    !info.versioned && !info.trash,
                    "remote revision changed; refresh before downloading"
                );
                let actual = Entry::file(&info.file)?;
                ensure!(
                    actual.size == file.size && actual.hash == file.hash,
                    "remote metadata changed; refresh before downloading"
                );
                let sink = tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(staging)
                    .await?;
                let meta = sink.metadata().await?;
                ensure!(
                    meta.is_file() && meta.len() == 0,
                    "staging must be an empty regular file"
                );
                let mut writer = sink.compat_write();
                self.client
                    .download_file_to_writer(&info.file, &mut writer, Some(cumulative(progress)))
                    .await
                    .map_err(sdk_error)?;
                ensure!(
                    writer.get_ref().metadata().await?.len() == actual.size,
                    "incomplete download"
                );
                Ok(())
            })
            .await
            .context("download cancelled")?
    }

    /// Merge into an existing directory; never replace a file with a directory.
    pub async fn mkdir(
        &self,
        parent: &Entry,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Entry> {
        let prepare = async {
            let serial = self.writing.lock().await;
            let lease = self.client.lock_drive().await.map_err(sdk_error)?;
            let dir = self.folder(parent).await?;
            let existing = self.destination(&dir, name).await?;
            anyhow::Ok((serial, lease, dir, existing))
        };
        let (_serial, lease, dir, existing) = cancel
            .run_until_cancelled(prepare)
            .await
            .context("folder creation cancelled")??;
        ensure!(!cancel.is_cancelled(), "folder creation cancelled");
        ensure!(lease.is_valid(), "Filen drive lock expired");
        if let Some(entry) = existing {
            ensure!(entry.is_dir, "a file exists at the folder destination");
            return Ok(entry);
        }
        // Once create is issued, cancellation cannot undo it. Await its acknowledgement.
        let created = self
            .client
            .create_dir(&dir, name)
            .await
            .map_err(sdk_error)?;
        Entry::directory(&created)
    }

    /// Filen does not expose a server CAS on upload/done. Check the exact destination under
    /// the SDK's cooperative drive-write lease immediately before closing the writer. Clients
    /// that ignore this lease cannot be excluded. A cancelled pre-commit sends no upload/done.
    pub async fn upload(
        &self,
        parent: &Entry,
        name: &str,
        source: &Path,
        collision: Collision,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<Entry> {
        let prepare = async {
            ensure!(parent.is_dir, "not a remote folder");
            let parent_id = parent.id.parse().context("invalid Filen directory ID")?;
            let input = tokio::fs::File::open(source).await?;
            let before = input.metadata().await?;
            ensure!(before.is_file(), "upload source must be a regular file");
            let modified = before.modified()?;
            let builder = self
                .client
                .make_file_builder(name, parent_id)?
                .no_exif()
                .modified(modified.into());
            let mut writer = self
                .client
                .get_file_writer_with_callback(builder, cumulative(progress));
            let mut reader = input.compat().take(before.len().saturating_add(1));
            let copied = futures_util::io::copy(&mut reader, &mut writer)
                .await
                .map_err(|e| anyhow!("reading or uploading file: {:?}", e.kind()))?;
            let after = reader.into_inner().into_inner().metadata().await?;
            ensure!(
                copied == before.len() && copied == after.len() && modified == after.modified()?,
                "local file changed during upload"
            );
            let serial = self.writing.lock().await;
            let lease = self.client.lock_drive().await.map_err(sdk_error)?;
            let dir = self.folder(parent).await?;
            collision.check(self.destination(&dir, name).await?.as_ref())?;
            ensure!(lease.is_valid(), "Filen drive lock expired");
            anyhow::Ok((writer, serial, lease))
        };
        let (mut writer, _serial, lease) = cancel
            .run_until_cancelled(prepare)
            .await
            .context("upload cancelled")??;
        ensure!(!cancel.is_cancelled(), "upload cancelled");
        // Once finalization starts, wait for its acknowledgement even if the user cancels.
        // Dropping a request in flight wouldn't undo a server-side commit.
        tokio::select! {
            biased;
            _ = lease.wait_for_loss() => bail!("Filen drive lock lost; refresh to check upload outcome"),
            result = writer.close() => result.map_err(|e| anyhow!("finalizing upload: {:?}; refresh to check outcome", e.kind()))?,
        }
        Entry::file(
            &writer
                .into_remote_file()
                .context("SDK returned no uploaded file")?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_only_allows_the_authorized_destination() {
        let file = entry("file", false);
        let dir = entry("folder", true);
        let replace = Collision::Replace(file.id.clone());
        assert!(Collision::Fail.check(None).is_ok());
        assert!(Collision::Fail.check(Some(&file)).is_err());
        assert!(replace.check(None).is_err());
        assert!(
            Collision::Replace("newer".into())
                .check(Some(&file))
                .is_err()
        );
        assert!(replace.check(Some(&file)).is_ok());
        assert!(replace.check(Some(&dir)).is_err());
        assert!(Collision::Fail.check(Some(&dir)).is_err());
    }

    fn entry(id: &str, is_dir: bool) -> Entry {
        Entry {
            id: id.into(),
            name: "Cafe\u{301}".into(),
            is_dir,
            size: 0,
            favourite: false,
            recent_ms: 0,
            hash: None,
        }
    }

    #[test]
    fn reconcile_checks_decrypted_and_hashed_names_before_writing() {
        let target = "CAFÉ";
        let file = entry("file", false);
        let folder = entry("folder", true);
        let check = |xs, file: Option<&str>, dir: Option<&str>| {
            reconcile_destination(target, xs, file.map(str::to_owned), dir.map(str::to_owned))
        };
        assert!(check(vec![], None, None).unwrap().is_none());
        assert_eq!(
            check(vec![folder.clone()], None, None).unwrap().unwrap().id,
            "folder"
        );
        assert!(check(vec![file.clone()], None, None).is_err());
        assert!(check(vec![file.clone()], Some("wrong"), None).is_err());
        assert!(check(vec![], Some("file"), None).is_err());
        assert_eq!(
            check(vec![file.clone()], Some("file"), None)
                .unwrap()
                .unwrap()
                .id,
            "file"
        );
        assert!(check(vec![file.clone(), folder.clone()], Some("file"), None).is_err());
        assert!(check(vec![file], Some("file"), Some("folder")).is_err());
        assert!(check(vec![folder], Some("file"), None).is_err());
    }

    #[test]
    fn folder_recency_uses_creation_before_server_timestamp() {
        let created = "2024-01-02T12:00:00.123Z".parse().unwrap();
        let server = "2024-04-05T12:00:00Z".parse().unwrap();
        let (id, mut meta) = RemoteDirectory::make_parts("folder", created).unwrap();
        for time in [Some(created), None] {
            meta.created = time;
            let dir = RemoteDirectory::new_from_parts(id, meta.clone(), id.into(), server);
            assert_eq!(
                Entry::directory(&dir).unwrap().recent_ms,
                time.unwrap_or(server).timestamp_millis()
            );
        }
    }

    #[test]
    fn progress_turns_sdk_deltas_into_file_totals() {
        let values = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = values.clone();
        let report = cumulative(Arc::new(move |n| seen.lock().unwrap().push(n)));
        report(4);
        report(3);
        assert_eq!(*values.lock().unwrap(), [4, 7]);
    }
}
