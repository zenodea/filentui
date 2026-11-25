//! Recording replacement for the binary's SDK boundary. Never opens a socket.
use anyhow::{Result, bail};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

// Some callers import this pure helper from the SDK adapter directly.
#[allow(unused_imports)]
pub use filen_tui::remote::name_key;
pub use filen_tui::remote::{Collision, Entry, Progress, Storage};

pub const BODY: &[u8] = b"offline download\n";

#[derive(Clone, Default)]
pub struct Remote(pub Arc<Mutex<Vec<&'static str>>>);

pub async fn login() -> Result<Remote> {
    bail!("offline tests cannot sign in")
}

impl Remote {
    pub fn root(&self) -> Entry {
        super::entry("root", true)
    }

    pub async fn storage(&self) -> Result<Storage> {
        self.0.lock().unwrap().push("storage");
        Ok(Storage {
            used: 3 << 30,
            limit: 4 << 30,
            versions: 1 << 30,
            unfinished: 64,
        })
    }

    // The test delivers replies itself, so it can deterministically reorder them.
    pub async fn list(&self, _: &Entry) -> Result<Vec<Entry>> {
        self.0.lock().unwrap().push("list");
        std::future::pending().await
    }

    pub async fn download(
        &self,
        _: &Entry,
        staging: &Path,
        progress: Progress,
        _: &CancellationToken,
    ) -> Result<()> {
        self.0.lock().unwrap().push("download");
        tokio::fs::write(staging, BODY).await?;
        progress(BODY.len() as u64);
        Ok(())
    }

    pub async fn shutdown(&self) {}

    pub async fn mkdir(&self, _: &Entry, _: &str, _: &CancellationToken) -> Result<Entry> {
        self.0.lock().unwrap().push("mkdir");
        bail!("unexpected offline mkdir")
    }

    pub async fn upload(
        &self,
        _: &Entry,
        _: &str,
        _: &Path,
        _: Collision,
        _: Progress,
        _: &CancellationToken,
    ) -> Result<Entry> {
        self.0.lock().unwrap().push("upload");
        bail!("unexpected offline upload")
    }
}
