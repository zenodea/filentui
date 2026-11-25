//! Read-only share APIs. A folder handle retains its SDK category and the root's sharing role.
use super::{Remote, sdk_error};
use anyhow::{Result, ensure};
use filen_sdk_rs::{
    connect::fs::SharingRole,
    fs::{
        HasName, HasUUID,
        categories::{DirType, Shared},
        file::traits::HasFileInfo,
    },
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Incoming,
    Outgoing,
}

#[derive(Clone)]
pub enum Item<D> {
    Folder(D),
    File(u64),
}

#[derive(Clone)]
pub struct Share<D> {
    pub id: String,
    pub name: String,
    pub peer_id: u64,
    pub email: String,
    pub item: Item<D>,
}

/// Opaque to the UI: no shared file keys or personal-drive entries leave this adapter.
#[derive(Clone)]
pub struct Folder {
    dir: Arc<DirType<'static, Shared>>,
    role: Arc<SharingRole>,
}
pub type Row = Share<Folder>;

fn display_name(item: &impl HasName) -> String {
    item.name().unwrap_or("(name unavailable)").to_owned()
}

fn row(id: String, name: String, role: &SharingRole, item: Item<Folder>) -> Row {
    let peer_id = match role {
        SharingRole::Sharer(p) | SharingRole::Receiver(p) => p.id,
    };
    Row {
        id,
        name,
        peer_id,
        email: role.email().to_owned(),
        item,
    }
}

fn folder(
    dir: impl HasUUID + HasName + Into<DirType<'static, Shared>>,
    role: Arc<SharingRole>,
) -> Row {
    row(
        dir.uuid().to_string(),
        display_name(&dir),
        &role,
        Item::Folder(Folder {
            dir: Arc::new(dir.into()),
            role: role.clone(),
        }),
    )
}

fn file(f: &(impl HasUUID + HasName + HasFileInfo), role: &SharingRole) -> Row {
    row(
        f.uuid().to_string(),
        display_name(f),
        role,
        Item::File(f.size()),
    )
}

impl Remote {
    pub async fn list_shares(
        &self,
        direction: Direction,
        parent: Option<&Folder>,
    ) -> Result<Vec<Row>> {
        let progress = None::<&fn(u64, Option<u64>)>;
        let mut rows = Vec::new();
        if let Some(parent) = parent {
            ensure!(
                matches!(
                    (direction, &*parent.role),
                    (Direction::Incoming, SharingRole::Sharer(_))
                        | (Direction::Outgoing, SharingRole::Receiver(_))
                ),
                "folder belongs to another share view"
            );
            let (dirs, files) = self
                .client
                .list_shared_dir(&parent.dir, &parent.role, progress)
                .await
                .map_err(sdk_error)?;
            rows.extend(dirs.into_iter().map(|d| folder(d, parent.role.clone())));
            rows.extend(files.iter().map(|f| file(f, &parent.role)));
        } else {
            let (dirs, files) = match direction {
                Direction::Incoming => self.client.list_in_shared_root(progress).await,
                Direction::Outgoing => self.client.list_out_shared(None, progress).await,
            }
            .map_err(sdk_error)?;
            for dir in dirs {
                let role = Arc::new(dir.sharing_role().clone());
                rows.push(folder(dir, role));
            }
            rows.extend(files.iter().map(|f| file(f, f.sharing_role())));
        }
        Ok(rows)
    }
}
