use super::Remote;
use anyhow::{Context, Result, ensure};
pub use filen_tui::remote::notes::Note;
use std::sync::MutexGuard;

pub(super) type Store = Vec<(Note, String)>;

fn insert(store: &mut Store, title: String, kind: String, editable: bool, body: String) -> Note {
    let note = Note {
        id: format!("00000000-0000-4000-8000-{:012x}", store.len() + 1),
        title,
        kind,
        editable,
    };
    store.push((note.clone(), body));
    note
}

fn index(store: &Store, id: &str) -> Result<usize> {
    store
        .iter()
        .position(|(note, _)| note.id == id)
        .context("note not found")
}

impl Remote {
    fn note_call(&self, method: &'static str) -> MutexGuard<'_, Store> {
        self.0.lock().unwrap().push(method);
        self.2.lock().unwrap()
    }

    pub fn seed_readonly_note(&self, title: &str, body: &str) -> Note {
        insert(
            &mut self.2.lock().unwrap(),
            title.into(),
            "text".into(),
            false,
            body.into(),
        )
    }

    pub async fn list_notes(&self) -> Result<Vec<Note>> {
        Ok(self
            .note_call("list_notes")
            .iter()
            .rev()
            .map(|(n, _)| n.clone())
            .collect())
    }

    pub async fn read_note(&self, id: &str) -> Result<String> {
        let store = self.note_call("read_note");
        Ok(store[index(&store, id)?].1.clone())
    }

    pub async fn read_note_bodies(
        &self,
        wanted: &std::collections::HashSet<String>,
        mut visit: impl AsyncFnMut(String, Result<String>),
    ) -> Result<()> {
        for id in wanted {
            visit(id.clone(), self.read_note(id).await).await;
        }
        Ok(())
    }

    pub async fn create_note(&self, title: &str) -> Result<Note> {
        let mut store = self.note_call("create_note");
        ensure!(!title.trim().is_empty(), "A note title is required");
        Ok(insert(
            &mut store,
            title.into(),
            "text".into(),
            true,
            String::new(),
        ))
    }

    pub async fn save_note(&self, id: &str, expected: &str, body: &str) -> Result<()> {
        let mut store = self.note_call("save_note");
        let i = index(&store, id)?;
        let (note, current) = &store[i];
        ensure!(note.editable, "note is read-only");
        if current == body {
            return Ok(());
        }
        ensure!(
            current == expected,
            "Note changed on Filen · draft kept; Ctrl+Y to copy before reloading"
        );
        let (note, _) = store.remove(i);
        store.push((note, body.into())); // list_notes returns most recently edited first
        Ok(())
    }

    pub async fn duplicate_note(&self, id: &str) -> Result<Note> {
        let mut store = self.note_call("duplicate_note");
        let (note, body) = store[index(&store, id)?].clone();
        let editable = matches!(note.kind.as_str(), "text" | "md" | "code");
        Ok(insert(&mut store, note.title, note.kind, editable, body))
    }
}

#[tokio::test]
async fn note_copies_are_independent_and_rejected_saves_preserve_content() -> Result<()> {
    let remote = Remote::default();
    let original = remote.create_note("Example").await?;
    remote.clone().save_note(&original.id, "", "draft").await?;
    let copy = remote.duplicate_note(&original.id).await?;
    assert_eq!(original.id, "00000000-0000-4000-8000-000000000001");
    assert_eq!(copy.id, "00000000-0000-4000-8000-000000000002");
    assert_eq!(copy.title, original.title);
    remote.save_note(&copy.id, "draft", "copy only").await?;
    assert!(remote.save_note(&original.id, "", "stale").await.is_err());
    assert_eq!(remote.read_note(&original.id).await?, "draft");
    assert_eq!(remote.read_note(&copy.id).await?, "copy only");
    let readonly = remote.seed_readonly_note("Shared", "unchanged");
    assert!(
        remote
            .save_note(&readonly.id, "unchanged", "updated")
            .await
            .is_err()
    );
    assert_eq!(remote.read_note(&readonly.id).await?, "unchanged");
    assert_eq!(remote.list_notes().await?.len(), 3);
    assert!(Remote::default().list_notes().await?.is_empty());
    Ok(())
}
