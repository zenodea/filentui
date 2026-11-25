use super::*;
use tempfile::NamedTempFile;

pub(super) async fn download(
    r: &impl Storage,
    checks: &Checks,
    e: &Entry,
    path: &Path,
    approved: Option<&Observed>,
    cancel: &CancellationToken,
    events: &Events,
) -> Result<Step> {
    let place = Place::resolve(path, true)?;
    let old = place.stamp()?;
    if e.is_dir {
        if let Some(s) = old
            && s.kind != Kind::Dir
        {
            return Ok(Step::Blocked(Observed::Local(s), false));
        }
        place.mkdir()?;
        return Ok(Step::Done);
    }
    if let Some(s) = old {
        let status = interrupt(cancel, checks.file(e, path)).await?;
        events(Event::Checked {
            entry: e.clone(),
            path: path.to_owned(),
            status,
        });
        if status == Status::Verified {
            return Ok(Step::Done);
        }
        if s.kind != Kind::File || approved != Some(&Observed::Local(s)) {
            return Ok(Step::Blocked(Observed::Local(s), s.kind == Kind::File));
        }
    }
    let temp = NamedTempFile::new_in(local::fd_path(&place.dir))?;
    // Writing through the fd also keeps the SDK from following a substituted
    // temporary symlink. Only a verified, still-named inode may be published.
    r.download(
        e,
        &local::fd_path(temp.as_file()),
        progress(events, e.size),
        cancel,
    )
    .await?;
    let (stamp, digest) = interrupt(cancel, local::hash(temp.as_file())).await?;
    ensure!(
        stamp.len == e.size,
        "incomplete download: expected {} bytes, got {}",
        e.size,
        stamp.len
    );
    if let Some(expected) = checks.expected(e).await {
        ensure!(
            expected.eq_ignore_ascii_case(&digest),
            "download failed BLAKE3 verification"
        );
    }
    tokio::fs::File::from_std(temp.as_file().try_clone()?)
        .sync_all()
        .await?;
    ensure!(!cancel.is_cancelled(), "download cancelled");
    ensure!(
        place.still_parent_of(path)? && place.stamp()? == old,
        "download destination changed; kept local data"
    );
    let staged = Place {
        dir: place.dir.try_clone()?,
        name: temp.path().file_name().unwrap().to_owned(),
    };
    ensure!(
        staged.stamp()? == Some(stamp),
        "download staging file changed"
    );
    if old.is_none() {
        temp.persist_noclobber(place.anchored())?;
    } else {
        temp.persist(place.anchored())?;
    }
    checks.downloaded(e, digest).await;
    events(Event::Checked {
        entry: e.clone(),
        path: path.to_owned(),
        status: Status::Verified,
    });
    Ok(Step::Done)
}

pub(super) async fn upload(
    r: &impl Storage,
    checks: &Checks,
    item: &Item,
    (parent, name): (&Entry, &str),
    approved: Option<&Observed>,
    cancel: &CancellationToken,
    events: &Events,
) -> Result<Step> {
    let place = Place::resolve(&item.path, false)?;
    let stamp = place.stamp()?.context("upload source disappeared")?;
    ensure!(
        stamp.kind == if item.dir { Kind::Dir } else { Kind::File },
        "upload source changed type"
    );
    let folded = name.to_lowercase();
    let existing = interrupt(cancel, listing(r, parent))
        .await?
        .into_iter()
        .find(|e| e.name.to_lowercase() == folded);
    let mut collision = Collision::Fail;
    if let Some(e) = existing {
        if item.dir && e.is_dir {
            return Ok(Step::Dir(e));
        }
        let both_files = !item.dir && !e.is_dir;
        if both_files && interrupt(cancel, checks.file(&e, &item.path)).await? == Status::Verified {
            return Ok(Step::Done);
        }
        if !both_files || approved != Some(&Observed::Remote(e.id.clone())) {
            return Ok(Step::Blocked(Observed::Remote(e.id), both_files));
        }
        collision = Collision::Replace(e.id);
    }
    if item.dir {
        return Ok(Step::Dir(r.mkdir(parent, name, cancel).await?));
    }
    let file = place.open_file()?;
    r.upload(
        parent,
        name,
        &local::fd_path(&file),
        collision,
        progress(events, stamp.len),
        cancel,
    )
    .await?;
    Ok(Step::Done)
}
