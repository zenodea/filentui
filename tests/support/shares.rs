use super::Remote;
use anyhow::{Result, ensure};
pub use filen_tui::remote::shares::{Direction, Item, Share};

#[derive(Clone)]
pub struct Folder(Direction, u64, usize);
pub type Row = Share<Folder>;

impl Remote {
    pub async fn list_shares(
        &self,
        direction: Direction,
        parent: Option<&Folder>,
    ) -> Result<Vec<Row>> {
        let label = if direction == Direction::Incoming {
            "owner"
        } else {
            "recipient"
        };
        let make = |id: &str, name: &str, peer, item| Row {
            id: id.into(),
            name: name.into(),
            peer_id: peer,
            email: format!("{label}{peer}@example.test"),
            item,
        };
        if let Some(Folder(dir, peer, depth)) = parent {
            ensure!(*dir == direction, "wrong share direction");
            self.0.lock().unwrap().push("share children");
            if *depth == 1 {
                Ok(vec![make(
                    "child",
                    "Archive",
                    *peer,
                    Item::Folder(Folder(direction, *peer, 2)),
                )])
            } else {
                Ok(vec![make("photo", "Photo", *peer, Item::File(123))])
            }
        } else {
            self.0.lock().unwrap().push(match direction {
                Direction::Incoming => "incoming shares",
                Direction::Outgoing => "outgoing shares",
            });
            Ok(vec![
                make("album", "Album", 2, Item::Folder(Folder(direction, 2, 1))),
                make("album", "Album", 1, Item::Folder(Folder(direction, 1, 1))),
                make("note", "Note", 1, Item::File(5)),
            ])
        }
    }
}
