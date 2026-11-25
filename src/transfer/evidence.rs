//! The optional disk store contains only a revision-key digest and 32 BLAKE3 bytes.
//! Unsafe or unavailable state is a cache miss, never grounds for a checkmark.
use super::local;
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};
use tempfile::NamedTempFile;

pub(super) fn key(id: &str) -> Option<blake3::Hash> {
    // SDK version UUIDs fit this alphabet. Never turn even a valid ID into a path.
    (!id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
    .then(|| blake3::hash(id.as_bytes()))
}
fn filename(key: blake3::Hash) -> String {
    format!("revision-v1-{}", key.to_hex())
}
fn euid() -> u32 {
    // SAFETY: geteuid takes no arguments, accesses no caller memory, and cannot fail.
    unsafe { libc::geteuid() }
}

fn directory(path: &Path, create: bool) -> Result<File> {
    local::validate(path)?;
    ensure!(
        path.file_name().is_some(),
        "state path needs an application directory"
    );
    let uid = euid();
    let mut dir = File::open("/")?;
    for c in path.components() {
        if let Component::Normal(n) = c {
            dir = local::child_dir(&dir, n, create)?;
            let m = dir.metadata()?;
            // A sticky system temp directory can safely contain a private user
            // directory. Other writable ancestors could swap in unrelated trees.
            ensure!(
                (m.uid() == uid || m.uid() == 0)
                    && (m.mode() & 0o022 == 0 || m.mode() & 0o1000 != 0),
                "untrusted state path"
            );
        }
    }
    let m = dir.metadata()?;
    ensure!(
        m.uid() == uid && m.mode() & 0o777 == 0o700,
        "state directory must be private"
    );
    Ok(dir)
}

pub(super) fn read(path: &Path, key: blake3::Hash) -> Result<String> {
    let place = local::Place {
        dir: directory(path, false)?,
        name: filename(key).into(),
    };
    let mut file = place.open_file()?;
    let m = file.metadata()?;
    ensure!(
        m.uid() == euid() && m.mode() & 0o077 == 0 && m.nlink() == 1 && m.len() == 64,
        "untrusted evidence file"
    );
    // A misplaced record cannot become evidence for a different revision.
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)?;
    ensure!(
        &bytes == key.as_bytes(),
        "record is for a different revision"
    );
    file.read_exact(&mut bytes)?;
    Ok(blake3::Hash::from_bytes(bytes).to_hex().to_string())
}

pub(super) fn store(path: &Path, key: blake3::Hash, digest: &str) -> Result<()> {
    let hash = blake3::Hash::from_hex(digest)?;
    let dir = directory(path, true)?;
    let base = local::fd_path(&dir);
    let mut tmp = NamedTempFile::new_in(&base)?; // created 0600, even before publication
    tmp.write_all(key.as_bytes())?;
    tmp.write_all(hash.as_bytes())?;
    tmp.as_file().sync_all()?;
    // A completed revision is immutable. Never follow or overwrite an existing record.
    tmp.persist_noclobber(base.join(filename(key)))?;
    dir.sync_all()?;
    Ok(())
}
