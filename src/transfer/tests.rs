use super::*;
use std::{
    fs,
    os::unix::fs::symlink,
    sync::Mutex,
    sync::atomic::{AtomicUsize, Ordering},
};
use tempfile::tempdir;

type DownloadHook = Box<dyn Fn(&CancellationToken) + Send>;

// Revision-keyed bytes and parent listings only; no SDK or filesystem mock.
#[derive(Default)]
struct Memory {
    listings: Mutex<HashMap<String, Vec<Entry>>>,
    bytes: Mutex<HashMap<String, Vec<u8>>>,
    writes: AtomicUsize,
    cancel_on_ack: bool,
    hook: Mutex<Option<DownloadHook>>,
}
fn file(id: &str, name: &str, b: &[u8]) -> Entry {
    Entry {
        id: id.into(),
        name: name.into(),
        size: b.len() as u64,
        is_dir: false,
        favourite: false,
        recent_ms: 0,
        hash: Some(blake3::hash(b).to_hex().to_string()),
    }
}
fn dir(name: &str) -> Entry {
    Entry {
        id: name.into(),
        name: name.into(),
        size: 0,
        is_dir: true,
        favourite: false,
        recent_ms: 0,
        hash: None,
    }
}
impl Memory {
    fn put(&self, parent: &Entry, e: &Entry, b: &[u8]) {
        self.listings
            .lock()
            .unwrap()
            .entry(parent.id.clone())
            .or_default()
            .push(e.clone());
        self.bytes.lock().unwrap().insert(e.id.clone(), b.to_vec());
    }
}
impl Storage for Memory {
    async fn list(&self, dir: &Entry) -> Result<Vec<Entry>> {
        Ok(self
            .listings
            .lock()
            .unwrap()
            .get(&dir.id)
            .cloned()
            .unwrap_or_default())
    }
    async fn mkdir(&self, parent: &Entry, name: &str, cancel: &CancellationToken) -> Result<Entry> {
        let e = dir(name);
        self.put(parent, &e, b"");
        if self.cancel_on_ack {
            cancel.cancel()
        }
        Ok(e)
    }
    async fn download(
        &self,
        e: &Entry,
        p: &Path,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let b = self.bytes.lock().unwrap()[&e.id].clone();
        fs::write(p, &b)?;
        progress(b.len() as u64);
        self.writes.fetch_add(1, Ordering::Relaxed);
        if let Some(h) = self.hook.lock().unwrap().take() {
            h(cancel)
        }
        Ok(())
    }
    async fn upload(
        &self,
        parent: &Entry,
        name: &str,
        p: &Path,
        collision: Collision,
        progress: Progress,
        cancel: &CancellationToken,
    ) -> Result<Entry> {
        let b = fs::read(p)?;
        progress(b.len() as u64);
        let mut listings = self.listings.lock().unwrap();
        let list = listings.entry(parent.id.clone()).or_default();
        let old = list
            .iter()
            .position(|e| name_key(&e.name) == name_key(name));
        match (collision, old) {
            (Collision::Fail, None) => {}
            (Collision::Replace(id), Some(i)) => {
                ensure!(list[i].id == id && !list[i].is_dir);
                list.remove(i);
            }
            _ => anyhow::bail!("unexpected collision"),
        }
        let i = self.writes.fetch_add(1, Ordering::Relaxed);
        let e = file(&format!("up-{i}"), name, &b);
        list.push(e.clone());
        self.bytes.lock().unwrap().insert(e.id.clone(), b);
        if self.cancel_on_ack {
            cancel.cancel()
        }
        Ok(e)
    }
}
async fn run(j: &mut Job, r: &Memory, c: &Checks, d: Option<Decision>) -> Result<Outcome> {
    j.drive(r, c, d, &CancellationToken::new(), Arc::new(|_| ()))
        .await
}
#[tokio::test]
async fn download_merges_and_checks_even_empty_descendants() -> Result<()> {
    let r = Memory::default();
    let checks = Checks::default();
    let tmp = tempdir()?;
    let folder = dir("tree");
    let sub = dir("empty");
    r.put(&folder, &sub, b"");
    let note = file("one", "note", b"remote");
    r.put(&folder, &note, b"remote");
    let same = file("two", "skip", b"same");
    r.put(&folder, &same, b"same");
    let root = tmp.path().join("tree");
    fs::create_dir(&root)?;
    fs::write(root.join("note"), b"local!")?;
    fs::write(root.join("extra"), b"local extra")?;
    fs::write(root.join("skip"), b"same")?;
    let mut job = Job::download(folder.clone(), tmp.path().into())?;
    assert!(matches!(
        run(&mut job, &r, &checks, None).await?,
        Outcome::Blocked(Conflict {
            can_replace: true,
            can_rename: false,
            ..
        })
    ));
    assert!(matches!(
        run(&mut job, &r, &checks, Some(Decision::Skip)).await?,
        Outcome::Complete
    ));
    assert_eq!(fs::read(root.join("note"))?, b"local!");
    assert_eq!(fs::read(root.join("extra"))?, b"local extra");
    assert!(root.join("empty").is_dir());
    assert_eq!(r.writes.load(Ordering::Relaxed), 0);
    assert_eq!(
        checks.verify_tree(&r, &folder, &root).await?,
        Status::Different
    );
    let mut job = Job::download(folder.clone(), tmp.path().into())?;
    run(&mut job, &r, &checks, None).await?;
    assert!(matches!(
        run(&mut job, &r, &checks, Some(Decision::Replace)).await?,
        Outcome::Complete
    ));
    assert_eq!(r.writes.load(Ordering::Relaxed), 1);
    assert_eq!(
        checks.verify_tree(&r, &folder, &root).await?,
        Status::Verified
    );
    fs::remove_dir(root.join("empty"))?;
    assert_eq!(
        checks.verify_tree(&r, &folder, &root).await?,
        Status::Missing
    );
    Ok(())
}
#[tokio::test]
async fn cancel_mid_folder_keeps_completed_files_and_counts() -> Result<()> {
    let r = Memory::default();
    let c = Checks::default();
    let tmp = tempdir()?;
    let root = dir("tree");
    for n in ["a", "b"] {
        r.put(&root, &file(n, n, b"abc"), b"abc");
    }
    let mut job = Job::download(root, tmp.path().into())?;
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let trace = Arc::new(Mutex::new(Vec::new()));
    let events = trace.clone();
    let result = job
        .drive(
            &r,
            &c,
            None,
            &cancel,
            Arc::new(move |event| {
                let mut trace = events.lock().unwrap();
                if matches!(event, Event::Bytes { .. })
                    && trace.iter().any(|e| {
                        matches!(
                            e,
                            Event::Progress {
                                done: 1,
                                total: 2,
                                ..
                            }
                        )
                    })
                {
                    stop.cancel();
                }
                trace.push(event);
            }),
        )
        .await?;
    assert!(matches!(result, Outcome::Cancelled));
    assert!(matches!(
        trace.lock().unwrap().first(),
        Some(Event::Scanning)
    ));
    assert_eq!(fs::read(tmp.path().join("tree/a"))?, b"abc");
    assert_eq!(fs::read_dir(tmp.path().join("tree"))?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn upload_rejects_nested_symlink_before_creating_remote_tree() -> Result<()> {
    let r = Memory::default();
    let c = Checks::default();
    let tmp = tempdir()?;
    let root = tmp.path().join("local");
    fs::create_dir(&root)?;
    fs::write(root.join("ordinary"), b"fine")?;
    symlink(tmp.path(), root.join("loop"))?;
    let mut job = Job::upload(root, dir("dest"))?;
    assert!(run(&mut job, &r, &c, None).await.is_err());
    assert!(r.listings.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_or_cancelled_staging_never_publishes_or_leaks() -> Result<()> {
    let r = Memory::default();
    let tmp = tempdir()?;
    let c = Checks::default();
    let e = file("id", "x", b"wanted");
    let p = tmp.path().join("x");
    fs::write(&p, b"old")?;
    for (data, cancel) in [
        (b"wrong!".as_slice(), false),
        (b"short", false),
        (b"wanted", true),
    ] {
        r.put(&dir("root"), &e, data);
        let mut j = Job::download(e.clone(), tmp.path().into())?;
        assert!(matches!(
            run(&mut j, &r, &c, None).await?,
            Outcome::Blocked(_)
        ));
        if cancel {
            *r.hook.lock().unwrap() = Some(Box::new(|c| c.cancel()));
        }
        let output = run(&mut j, &r, &c, Some(Decision::Replace)).await;
        if cancel {
            assert!(matches!(output?, Outcome::Cancelled))
        } else {
            assert!(output.is_err())
        }
        assert_eq!(fs::read(&p)?, b"old");
        assert_eq!(fs::read_dir(tmp.path())?.count(), 1);
    }
    Ok(())
}
#[tokio::test]
async fn hashless_evidence_requires_a_completed_download_of_that_revision() -> Result<()> {
    let r = Memory::default();
    let tmp = tempdir()?;
    let c = Checks::default();
    let mut e = file("rev1", "x", b"abc");
    e.hash = None;
    let p = tmp.path().join("x");
    fs::write(&p, b"abc")?;
    r.put(&dir("root"), &e, b"abc");
    assert_eq!(c.file(&e, &p).await?, Status::Unverified);
    let mut j = Job::download(e.clone(), tmp.path().into())?;
    run(&mut j, &r, &c, None).await?;
    run(&mut j, &r, &c, Some(Decision::Replace)).await?;
    assert_eq!(c.file(&e, &p).await?, Status::Verified);
    fs::write(&p, b"xyz")?;
    assert_eq!(c.file(&e, &p).await?, Status::Different);
    e.id = "rev2".into();
    assert_eq!(c.file(&e, &p).await?, Status::Unverified);
    Ok(())
}
#[tokio::test]
async fn private_evidence_survives_restart_but_only_after_a_completed_download() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let target = tmp.path().join("mirror");
    let state = tmp.path().join("state/filen-tui");
    let r = Memory::default();
    let mut e = file("old-revision-1", "private-name.pdf", b"abc");
    e.hash = None;
    let mut j = Job::download(e.clone(), target.clone())?;
    let c = Checks::with_state(state.clone());
    r.put(&dir("root"), &e, b"short");
    assert!(run(&mut j, &r, &c, None).await.is_err());
    assert!(!state.exists());
    r.bytes
        .lock()
        .unwrap()
        .insert(e.id.clone(), b"abc".to_vec());
    assert!(matches!(
        run(&mut j, &r, &c, None).await?,
        Outcome::Complete
    ));
    drop(c);
    let path = target.join(&e.name);
    let fresh = Checks::with_state(state.clone());
    assert_eq!(fresh.file(&e, &path).await?, Status::Verified);
    let record = fs::read_dir(&state)?.next().unwrap()?.path();
    assert_eq!(fs::metadata(&state)?.permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&record)?.permissions().mode() & 0o777, 0o600);
    assert!(
        !record
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(&e.name)
    );
    assert_eq!(fs::metadata(&record)?.len(), 64); // Two digests; no names or paths.
    let mut next = e.clone();
    next.id = "old-revision-2".into();
    let renamed = state.join(format!("revision-v1-{}", blake3::hash(next.id.as_bytes())));
    fs::rename(record, renamed)?;
    assert_eq!(fresh.file(&next, &path).await?, Status::Unverified);
    assert_eq!(Checks::default().file(&e, &path).await?, Status::Unverified);
    fs::write(&path, b"xyz")?;
    assert_eq!(fresh.file(&e, &path).await?, Status::Different);
    Ok(())
}
#[tokio::test]
async fn untrusted_disk_state_is_ignored_without_losing_in_memory_verification() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let state = tmp.path().join("filen-tui");
    let path = tmp.path().join("plaintext");
    let mut e = file("rev", "remote-name", b"abc");
    e.hash = None;
    fs::write(&path, b"abc")?;
    let digest = blake3::hash(b"abc").to_hex().to_string();
    let c = Checks::with_state(state.clone());
    c.downloaded(&e, digest.clone()).await;
    let record = fs::read_dir(&state)?.next().unwrap()?.path();
    let lookup = || async { Checks::with_state(state.clone()).file(&e, &path).await };
    fs::set_permissions(&state, fs::Permissions::from_mode(0o777))?;
    assert_eq!(lookup().await?, Status::Unverified);
    let mut other = e.clone();
    other.id = "new-rev".into();
    c.downloaded(&other, digest.clone()).await;
    assert_eq!(fs::read_dir(&state)?.count(), 1);
    assert_eq!(c.file(&other, &path).await?, Status::Verified);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&record, fs::Permissions::from_mode(0o666))?;
    assert_eq!(lookup().await?, Status::Unverified);
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600))?;
    let forged = tmp.path().join("link-target");
    fs::hard_link(&record, &forged)?;
    assert_eq!(lookup().await?, Status::Unverified);
    fs::remove_file(&record)?;
    symlink(&forged, &record)?;
    assert_eq!(lookup().await?, Status::Unverified);
    let link = tmp.path().join("linked-dir");
    symlink(&state, &link)?;
    assert_eq!(
        Checks::with_state(link).file(&e, &path).await?,
        Status::Unverified
    );
    other.id = "../outside".into();
    c.downloaded(&other, digest).await;
    assert!(!tmp.path().join("outside").exists());
    assert_eq!(fs::read_dir(&state)?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn replaces_only_the_observed_file_and_never_follows_links() -> Result<()> {
    let r = Memory::default();
    let tmp = tempdir()?;
    let c = Checks::default();
    let e = file("1", "x", b"new");
    r.put(&dir("r"), &e, b"new");
    let p = tmp.path().join("x");
    let victim = tmp.path().join("other");
    fs::write(&victim, b"private")?;
    fs::write(&p, b"local")?;
    let mut job = Job::download(e.clone(), tmp.path().into())?;
    run(&mut job, &r, &c, None).await?;
    fs::write(&p, b"new local edit")?;
    assert!(matches!(
        run(&mut job, &r, &c, Some(Decision::Replace)).await?,
        Outcome::Blocked(_)
    ));
    let swapped = p.clone();
    let v = victim.clone();
    *r.hook.lock().unwrap() = Some(Box::new(move |_| {
        fs::remove_file(&swapped).unwrap();
        symlink(&v, &swapped).unwrap()
    }));
    assert!(
        run(&mut job, &r, &c, Some(Decision::Replace))
            .await
            .is_err()
    );
    assert_eq!(fs::read(&victim)?, b"private");
    assert_eq!(c.file(&e, &p).await?, Status::Different);
    let mut j = Job::upload(p.clone(), dir("r"))?;
    assert!(run(&mut j, &r, &c, None).await.is_err());
    let linkdir = tmp.path().join("linked");
    symlink(tmp.path(), &linkdir)?;
    let mut j = Job::download(e.clone(), linkdir)?;
    assert!(run(&mut j, &r, &c, None).await.is_err());
    Ok(())
}
#[tokio::test]
async fn hostile_remote_scan_is_rejected_before_creating_anything() -> Result<()> {
    let tmp = tempdir()?;
    let c = Checks::default();
    for name in ["/absolute", "a/b", "..", ".", "a\\b", "", "bad\0name"] {
        assert!(safe_name(name).is_err());
    }
    for bad in [
        vec![dir("../outside")],
        vec![dir("root")],
        vec![dir("one"), dir("ONE")],
        vec![dir("CAFÉ"), dir("cafe\u{301}")],
    ] {
        let r = Memory::default();
        let root = dir("root");
        for e in bad {
            r.put(&root, &e, b"")
        }
        let mut j = Job::download(root, tmp.path().into())?;
        assert!(run(&mut j, &r, &c, None).await.is_err());
        assert_eq!(fs::read_dir(tmp.path())?.count(), 0);
    }
    Ok(())
}
#[tokio::test]
async fn late_cancel_keeps_a_final_ack_but_stops_remaining_children() -> Result<()> {
    let tmp = tempdir()?;
    let c = Checks::default();
    let dest = dir("dest");
    let r = Memory {
        cancel_on_ack: true,
        ..Default::default()
    };
    let empty = tmp.path().join("empty");
    fs::create_dir(&empty)?;
    let note = tmp.path().join("note");
    fs::write(&note, b"data")?;
    for path in [empty, note] {
        let mut j = Job::upload(path, dest.clone())?;
        let cancel = CancellationToken::new();
        assert!(matches!(
            j.drive(&r, &c, None, &cancel, Arc::new(|_| ())).await?,
            Outcome::Complete
        ));
        assert!(cancel.is_cancelled());
    }
    let local = tmp.path().join("tree");
    fs::create_dir(&local)?;
    for name in ["a", "b"] {
        fs::write(local.join(name), name)?;
    }
    let tree = dir("tree");
    r.put(&dest, &tree, b"");
    let mut j = Job::upload(local, dest)?;
    let counts = Arc::new(Mutex::new((0, 0)));
    let last = counts.clone();
    let outcome = j
        .drive(
            &r,
            &c,
            None,
            &CancellationToken::new(),
            Arc::new(move |e| {
                if let Event::Progress { done, total, .. } = e {
                    *last.lock().unwrap() = (done, total)
                }
            }),
        )
        .await?;
    assert!(matches!(outcome, Outcome::Cancelled));
    assert_eq!(*counts.lock().unwrap(), (1, 2));
    let children = r.list(&tree).await?;
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].name, "a");
    Ok(())
}
#[tokio::test]
async fn upload_conflicts_use_filen_normalized_names() -> Result<()> {
    let tmp = tempdir()?;
    let c = Checks::default();
    let dest = dir("dest");
    let r = Memory::default();
    let folder = tmp.path().join("folder");
    fs::create_dir(&folder)?;
    let p = folder.join("cafe\u{301}");
    fs::write(&p, b"new")?;
    r.put(&dest, &file("id", "CAFÉ", b"old"), b"old");
    let mut job = Job::upload(p, dest.clone())?;
    assert!(matches!(
        run(&mut job, &r, &c, None).await?,
        Outcome::Blocked(_)
    ));
    fs::write(folder.join("CAFÉ"), b"old")?;
    let mut job = Job::upload(folder, dest)?;
    assert!(run(&mut job, &r, &c, None).await.is_err());
    assert_eq!(r.writes.load(Ordering::Relaxed), 0);
    Ok(())
}
#[tokio::test]
async fn upload_merges_without_deleting_supports_rename_skip_and_revision_bound_replace()
-> Result<()> {
    let r = Memory::default();
    let tmp = tempdir()?;
    let c = Checks::default();
    let parent = dir("dest");
    let tree = dir("tree");
    r.put(&parent, &tree, b"");
    let local = tmp.path().join("tree");
    fs::create_dir(&local)?;
    fs::create_dir(local.join("empty"))?;
    for (n, b) in [("a", b"aaa"), ("b", b"bbb"), ("c", b"ccc"), ("d", b"ddd")] {
        fs::write(local.join(n), b)?;
        r.put(
            &tree,
            &file(n, n, if n == "d" { b } else { b"old" }),
            b"old",
        );
    }
    r.put(&tree, &file("extra", "extra", b"extra"), b"extra");
    let mut j = Job::upload(local, parent)?;
    assert!(matches!(
        run(&mut j, &r, &c, None).await?,
        Outcome::Blocked(Conflict {
            can_replace: true,
            can_rename: true,
            ..
        })
    ));
    assert!(matches!(
        run(&mut j, &r, &c, Some(Decision::Rename("spare".into()))).await?,
        Outcome::Blocked(_)
    ));
    assert!(matches!(
        run(&mut j, &r, &c, Some(Decision::Skip)).await?,
        Outcome::Blocked(_)
    ));
    r.listings
        .lock()
        .unwrap()
        .get_mut(&tree.id)
        .unwrap()
        .iter_mut()
        .find(|e| e.name == "c")
        .unwrap()
        .id = "newer".into();
    assert!(matches!(
        run(&mut j, &r, &c, Some(Decision::Replace)).await?,
        Outcome::Blocked(_)
    ));
    assert!(matches!(
        run(&mut j, &r, &c, Some(Decision::Replace)).await?,
        Outcome::Complete
    ));
    let list = r.list(&tree).await?;
    assert!(list.iter().any(|e| e.name == "empty" && e.is_dir));
    assert_eq!(r.writes.load(Ordering::Relaxed), 2);
    let contents =
        |n: &str| r.bytes.lock().unwrap()[&list.iter().find(|e| e.name == n).unwrap().id].clone();
    assert_eq!(contents("spare"), b"aaa");
    assert_eq!(contents("a"), b"old");
    assert_eq!(contents("b"), b"old");
    assert_eq!(contents("c"), b"ccc");
    assert_eq!(contents("extra"), b"extra");
    Ok(())
}
