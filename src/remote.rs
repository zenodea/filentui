//! The SDK's decrypted objects hold keys. Only inert display metadata crosses this boundary.
use anyhow::{Context, Result, anyhow, bail, ensure};
use filen_sdk_rs::{
    ErrorKind,
    auth::{Client, http::ClientConfig, unauth::UnauthClient},
    fs::{
        HasName, HasParent, HasUUID,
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
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Mutex;
use tokio_util::{
    compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt},
    sync::CancellationToken,
};
use zeroize::Zeroizing;

#[derive(Clone, Debug)]
pub struct Entry {
    /// The version's UUID (not the lineage's stable UUID).
    pub id: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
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
            hash: file.hash().map(|h| h.as_sized_str().to_string()),
        })
    }
}

#[derive(Clone)]
pub struct Remote {
    client: Arc<Client>,
    // The SDK shares its server lease across clones; it isn't an in-process mutex.
    writing: Arc<Mutex<()>>,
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
    fn check(&self, file: Option<String>, directory: bool) -> Result<()> {
        ensure!(!directory, "destination is a folder");
        match self {
            Self::Fail => ensure!(file.is_none(), "destination file already exists"),
            Self::Replace(id) => ensure!(
                file.as_ref() == Some(id),
                "destination changed; refresh before replacing"
            ),
        }
        Ok(())
    }
}

// SDK errors can carry a response, URL or decrypted metadata. Never surface their raw payloads.
fn sdk_error(e: filen_sdk_rs::Error) -> anyhow::Error {
    anyhow!("Filen: {:?}", e.kind())
}

/// Prompts before entering raw mode. No passwords, session exports, or API keys are persisted.
pub async fn login() -> Result<Remote> {
    ensure!(
        io::stdin().is_terminal(),
        "interactive terminal required to sign in"
    );
    eprint!("Filen email: ");
    io::stderr().flush()?;
    let mut email = String::new();
    io::stdin().read_line(&mut email)?;
    let email = email.trim().to_owned();
    ensure!(!email.is_empty(), "email is required");
    let password = Zeroizing::new(rpassword::prompt_password("Password: ")?);
    ensure!(!password.is_empty(), "password is required");
    let client = UnauthClient::from_config(ClientConfig::default()).map_err(sdk_error)?;
    let session = match client.login(email.clone(), &password, "XXXXXX").await {
        Err(e) if matches!(e.kind(), ErrorKind::Enter2fa | ErrorKind::Wrong2fa) => {
            let code = Zeroizing::new(rpassword::prompt_password("Two-factor code: ")?);
            ensure!(!code.trim().is_empty(), "two-factor code is required");
            client.login(email, &password, code.trim()).await
        }
        result => result,
    }
    .map_err(sdk_error)?;
    Ok(Remote {
        client: Arc::new(session),
        writing: Arc::default(),
    })
}

impl Remote {
    pub fn root(&self) -> Entry {
        Entry {
            id: self.client.root().uuid().to_string(),
            name: "Filen".into(),
            is_dir: true,
            size: 0,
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

    pub async fn list(&self, folder: &Entry) -> Result<Vec<Entry>> {
        let parent = self.folder(folder).await?;
        let (dirs, files) = self
            .client
            .list_dir(&parent, None::<&fn(u64, Option<u64>)>)
            .await
            .map_err(sdk_error)?;
        dirs.iter()
            .map(Entry::directory)
            .chain(files.iter().map(Entry::file))
            .collect()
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
    pub async fn mkdir(&self, parent: &Entry, name: &str) -> Result<Entry> {
        let _serial = self.writing.lock().await;
        let lease = self.client.lock_drive().await.map_err(sdk_error)?;
        let dir = self.folder(parent).await?;
        ensure!(
            self.client
                .file_exists(name, &dir)
                .await
                .map_err(sdk_error)?
                .is_none(),
            "a file exists at the folder destination"
        );
        ensure!(lease.is_valid(), "Filen drive lock expired");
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
            let dir = self.folder(parent).await?;
            let input = tokio::fs::File::open(source).await?;
            let before = input.metadata().await?;
            ensure!(before.is_file(), "upload source must be a regular file");
            let modified = before.modified()?;
            let builder = self
                .client
                .make_file_builder(name, dir.uuid())?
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
            let (file, directory) = tokio::try_join!(
                self.client.file_exists(name, &dir),
                self.client.dir_exists(&dir, name)
            )
            .map_err(sdk_error)?;
            collision.check(file.map(|id| id.to_string()), directory.is_some())?;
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
        let id = Some("revision".to_owned());
        let replace = Collision::Replace("revision".into());
        assert!(Collision::Fail.check(None, false).is_ok());
        assert!(Collision::Fail.check(id.clone(), false).is_err());
        assert!(replace.check(None, false).is_err());
        assert!(replace.check(Some("newer".into()), false).is_err());
        assert!(replace.check(id.clone(), false).is_ok());
        assert!(replace.check(id, true).is_err());
        assert!(Collision::Fail.check(None, true).is_err());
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
