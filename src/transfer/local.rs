//! Resolve every local path component without following symlinks. Keep the parent
//! descriptor open across network I/O; a directory rename cannot redirect a commit.
use anyhow::{Context, Result, ensure};
use rustix::fs::{self, Mode, OFlags};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::fd::AsRawFd,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Dir,
    File,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    pub kind: Kind,
    dev: u64,
    ino: u64,
    pub len: u64,
    ctime: (i64, i64),
}
impl Stamp {
    pub(crate) fn of(m: std::fs::Metadata) -> Self {
        Self {
            kind: if m.is_file() {
                Kind::File
            } else if m.is_dir() {
                Kind::Dir
            } else {
                Kind::Other
            },
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }
}

pub(crate) fn validate(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path
                .components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_))),
        "expected an absolute local path without traversal"
    );
    Ok(())
}

// SDK path-only methods receive a reference to the open file, never a path
// through mutable user-controlled ancestors. Used only while the fd is held.
pub(crate) fn fd_path(f: &File) -> PathBuf {
    #[cfg(target_os = "linux")]
    let prefix = "/proc/self/fd";
    #[cfg(not(target_os = "linux"))]
    let prefix = "/dev/fd";
    Path::new(prefix).join(f.as_raw_fd().to_string())
}

pub(super) struct Children {
    pub dir_id: (u64, u64),
    pub entries: Vec<(String, bool)>, // (component, is_directory)
}

pub(crate) struct Place {
    pub dir: File,
    pub name: OsString,
}
impl Place {
    pub fn resolve(path: &Path, create_parents: bool) -> Result<Self> {
        validate(path)?;
        let name = path
            .file_name()
            .context("target must have a filename")?
            .to_owned();
        let mut dir = File::open("/")?;
        for c in path.parent().unwrap().components() {
            if let Component::Normal(name) = c {
                dir = child_dir(&dir, name, create_parents)?;
            }
        }
        Ok(Self { dir, name })
    }
    pub fn anchored(&self) -> PathBuf {
        fd_path(&self.dir).join(&self.name)
    }
    pub fn stamp(&self) -> io::Result<Option<Stamp>> {
        match std::fs::symlink_metadata(self.anchored()) {
            Ok(m) => Ok(Some(Stamp::of(m))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn mkdir(&self) -> io::Result<()> {
        child_dir(&self.dir, &self.name, true).map(drop)
    }
    pub fn open_file(&self) -> Result<File> {
        let f: File = fs::openat(
            &self.dir,
            &self.name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?
        .into();
        ensure!(f.metadata()?.is_file(), "not a regular file");
        Ok(f)
    }
    pub(super) fn children(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Children> {
        let dir = child_dir(&self.dir, &self.name, false)?;
        let m = dir.metadata()?;
        let mut entries = Vec::new();
        for e in std::fs::read_dir(fd_path(&dir))? {
            ensure!(!cancel.is_cancelled(), "upload scan cancelled");
            let e = e?;
            let kind = e.file_type()?; // read_dir does not follow symlinks
            ensure!(
                kind.is_dir() || kind.is_file(),
                "refusing symlink or special file in upload"
            );
            let name = e
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 filename cannot be sent to Filen"))?;
            entries.push((name, kind.is_dir()));
        }
        entries.sort();
        Ok(Children {
            dir_id: (m.dev(), m.ino()),
            entries,
        })
    }
    pub fn still_parent_of(&self, path: &Path) -> Result<bool> {
        let other = Self::resolve(path, false)?.dir.metadata()?;
        let this = self.dir.metadata()?;
        Ok(this.dev() == other.dev() && this.ino() == other.ino())
    }
}
pub(super) fn child_dir(parent: &File, name: &OsStr, create: bool) -> io::Result<File> {
    let open = || {
        fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
    };
    let fd = match open() {
        Err(rustix::io::Errno::NOENT) if create => {
            match fs::mkdirat(parent, name, Mode::from_bits_truncate(0o700)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
            open()?
        }
        result => result?,
    };
    Ok(fd.into())
}

pub(super) async fn hash(file: &File) -> Result<(Stamp, String)> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let before = Stamp::of(file.metadata()?);
    let mut f = tokio::fs::File::from_std(file.try_clone()?);
    f.rewind().await?;
    let mut digest = blake3::Hasher::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    ensure!(
        before == Stamp::of(file.metadata()?),
        "local file changed during verification"
    );
    Ok((before, digest.finalize().to_hex().to_string()))
}

pub(crate) fn not_found(e: &anyhow::Error) -> bool {
    e.downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
}
