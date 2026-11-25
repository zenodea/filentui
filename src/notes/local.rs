//! Optional plain-text copies live outside the drive mirror. A note's title is
//! never part of its path; only its stable, canonical UUID may name a file.
use crate::transfer::local::{self, Kind, Place, Stamp};
use anyhow::{Result, ensure};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Matches,
    Different,
    Missing,
}

pub(super) fn path(home: &Path, id: &str) -> Result<PathBuf> {
    local::validate(home)?;
    ensure!(
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => matches!(b,b'0'..=b'9'|b'a'..=b'f'),
            }),
        "invalid note UUID"
    );
    Ok(home.join("Filen Notes").join(format!("{id}.txt")))
}

// Missing parents are normal before the first note is added. Other failures
// (including a symlink or non-directory ancestor) must not look like absence.
fn existing(path: &Path) -> Result<Option<(Place, Stamp)>> {
    let place = match Place::resolve(path, false) {
        Ok(p) => p,
        Err(e) if local::not_found(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(stamp) = place.stamp()? else {
        return Ok(None);
    };
    ensure!(stamp.kind == Kind::File, "local note is not a regular file");
    Ok(Some((place, stamp)))
}

pub(super) fn present(home: &Path, id: &str) -> Result<bool> {
    Ok(existing(&path(home, id)?)?.is_some())
}

pub(super) fn compare(home: &Path, id: &str, body: &str) -> Result<Mark> {
    let path = path(home, id)?;
    let Some((place, stamp)) = existing(&path)? else {
        return Ok(Mark::Missing);
    };
    if stamp.len != body.len() as u64 {
        return Ok(Mark::Different);
    }
    let mut file = place.open_file()?;
    ensure!(
        stamp == Stamp::of(file.metadata()?),
        "local note changed before comparison"
    );
    let mut buf = [0; 16 * 1024];
    let mut mark = Mark::Matches;
    for chunk in body.as_bytes().chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        if buf[..chunk.len()] != *chunk {
            mark = Mark::Different;
            break;
        }
    }
    ensure!(
        place.still_parent_of(&path)? && place.stamp()? == Some(stamp),
        "local note changed during comparison"
    );
    Ok(mark)
}

pub(super) fn add(home: &Path, id: &str, body: &str) -> Result<Mark> {
    let dest = path(home, id)?;
    let place = Place::resolve(&dest, true)?;
    if place.stamp()?.is_none() {
        // Other users must not be able to substitute the staging filename.
        ensure!(
            place.dir.metadata()?.permissions().mode() & 0o022 == 0,
            "refusing to save into a shared-writable notes directory"
        );
        let mut temp = NamedTempFile::new_in(local::fd_path(&place.dir))?;
        temp.write_all(body.as_bytes())?;
        temp.as_file().sync_all()?;
        ensure!(
            place.still_parent_of(&dest)?,
            "notes directory changed during save"
        );
        // The first writer wins; never truncate or rename over another local copy.
        match temp.persist_noclobber(place.anchored()) {
            Ok(_) => {}
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    compare(home, id, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::{fs::symlink, net::UnixListener},
        sync::Barrier,
        thread,
    };
    use tempfile::tempdir;
    const ID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    #[test]
    fn path_accepts_only_canonical_uuid_and_an_absolute_home() -> Result<()> {
        assert_eq!(
            path(Path::new("/home/a"), ID)?,
            Path::new("/home/a/Filen Notes").join(format!("{ID}.txt"))
        );
        for id in [
            "",
            "../../escape",
            &ID.to_uppercase(),
            &ID.replace('-', "/"),
            &ID.replace('-', "0"),
            &ID.replace('a', "é"),
        ] {
            assert!(path(Path::new("/home/a"), id).is_err());
        }
        assert!(path(Path::new("/home/a/../b"), ID).is_err());
        assert!(path(Path::new("."), ID).is_err());
        Ok(())
    }
    #[test]
    fn copy_is_private_exact_and_never_replaces_edits() -> Result<()> {
        let tmp = tempdir()?;
        let home = tmp.path();
        let target = path(home, ID)?;
        assert!(!present(home, ID)?);
        assert_eq!(compare(home, ID, "anything")?, Mark::Missing);
        assert!(!target.parent().unwrap().exists());
        let body = "雪\r\n\n".repeat(4096);
        assert_eq!(add(home, ID, &body)?, Mark::Matches);
        assert!(present(home, ID)?);
        assert_eq!(fs::read(&target)?, body.as_bytes());
        assert_eq!(fs::metadata(&target)?.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(target.parent().unwrap())?.permissions().mode() & 0o777,
            0o700
        );
        let mut edited = body.clone();
        let cr = edited.rfind('\r').unwrap(); // same size, only the last chunk differs
        edited.replace_range(cr..cr + 1, "\n");
        fs::write(&target, &edited)?;
        assert_eq!(add(home, ID, &body)?, Mark::Different);
        assert_eq!(fs::read_to_string(&target)?, edited);
        assert_eq!(compare(home, ID, "short")?, Mark::Different);
        assert_eq!(compare(home, ID, &edited)?, Mark::Matches);
        Ok(())
    }
    #[test]
    fn never_follows_ancestor_or_leaf_links_or_special_files() -> Result<()> {
        let tmp = tempdir()?;
        let home = tmp.path();
        let target = path(home, ID)?;
        let notes = target.parent().unwrap();
        let elsewhere = home.join("elsewhere");
        fs::create_dir(&elsewhere)?;
        symlink(&elsewhere, notes)?;
        assert!(add(home, ID, "secret").is_err());
        assert!(present(home, ID).is_err());
        assert!(compare(home, ID, "").is_err());
        assert_eq!(fs::read_dir(&elsewhere)?.count(), 0);
        fs::remove_file(notes)?;
        fs::create_dir(notes)?;
        fs::set_permissions(notes, fs::Permissions::from_mode(0o777))?;
        assert!(add(home, ID, "private").is_err());
        assert!(!target.exists());
        fs::set_permissions(notes, fs::Permissions::from_mode(0o700))?;
        let other = elsewhere.join("other");
        fs::write(&other, "untouched")?;
        symlink(&other, &target)?;
        assert!(present(home, ID).is_err());
        assert!(add(home, ID, "replace").is_err());
        assert_eq!(fs::read_to_string(other)?, "untouched");
        fs::remove_file(&target)?;
        let _listener = UnixListener::bind(target)?;
        assert!(add(home, ID, "special").is_err());
        assert!(present(home, ID).is_err());
        Ok(())
    }
    #[test]
    fn concurrent_creators_never_clobber_the_winner() -> Result<()> {
        let tmp = tempdir()?;
        let home = tmp.path();
        let start = Barrier::new(2);
        let (a, b) = thread::scope(|s| {
            let first = s.spawn(|| {
                start.wait();
                add(home, ID, "first")
            });
            start.wait();
            let second = add(home, ID, "second");
            (first.join().unwrap(), second)
        });
        match fs::read_to_string(path(home, ID)?)?.as_str() {
            "first" => assert_eq!((a?, b?), (Mark::Matches, Mark::Different)),
            "second" => assert_eq!((a?, b?), (Mark::Different, Mark::Matches)),
            _ => panic!("unexpected note body"),
        }
        assert_eq!(fs::read_dir(home.join("Filen Notes"))?.count(), 1);
        Ok(())
    }
}
