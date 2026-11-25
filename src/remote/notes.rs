//! Notes never put SDK objects (which contain decrypted keys) or note bodies in list rows.
use super::{Remote, sdk_error};
use anyhow::{Context, Result, anyhow, bail, ensure};
use filen_sdk_rs::notes::Note as SdkNote;
use std::{cmp::Reverse, collections::HashSet};

#[derive(Clone)]
pub struct Note {
    pub id: String,
    pub title: String,
    /// The SDK wire type: text, md, code, rich, or checklist.
    pub kind: String,
    /// Safe to offer the plain-text editor; the server still decides write permission.
    pub editable: bool,
}

fn active(note: &SdkNote) -> bool {
    !note.trashed() && !note.archived()
}

fn kind(note: &SdkNote) -> String {
    // NoteType isn't re-exported by the SDK. Serialize only the enum, never the record.
    match serde_json::to_value(note.note_type()) {
        Ok(serde_json::Value::String(s)) => s,
        _ => "unknown".into(),
    }
}

fn can_edit(kind: &str, participant_count: usize, has_title: bool) -> bool {
    // Creation adds the owner as a participant. The pinned native SDK does not expose
    // participants' permissions_write, so don't offer editing for collaborative notes.
    has_title && participant_count <= 1 && matches!(kind, "text" | "md" | "code")
}

fn row(note: &SdkNote) -> Note {
    let kind = kind(note);
    Note {
        id: note.uuid().to_string(),
        title: note.title().unwrap_or("(title unavailable)").to_owned(),
        editable: can_edit(&kind, note.participants().len(), note.title().is_some()),
        kind,
    }
}

fn decrypted(body: Option<String>) -> Result<String> {
    // An actually empty note is Some(""). None means the SDK could not decrypt the body.
    body.context("Filen could not decrypt this note's content")
}

fn needs_write(current: &str, expected: &str, draft: &str) -> Result<bool> {
    if current == draft {
        return Ok(false); // A previous save may have succeeded without its reply reaching us.
    }
    ensure!(
        current == expected,
        "Note changed on Filen · draft kept; Ctrl+Y to copy before reloading"
    );
    Ok(true)
}

impl Remote {
    /// Most recently edited first, with the UUID as a stable tie-breaker. No body requests.
    pub async fn list_notes(&self) -> Result<Vec<Note>> {
        let mut notes = self.client.list_notes().await.map_err(sdk_error)?;
        notes.retain(active);
        notes.sort_by_key(|n| (Reverse(n.edited()), *n.uuid()));
        Ok(notes.iter().map(row).collect())
    }

    async fn active_note(&self, id: &str) -> Result<SdkNote> {
        let id = id.parse().map_err(|_| anyhow!("invalid Filen note ID"))?;
        self.client
            .get_note(id)
            .await
            .map_err(sdk_error)?
            .filter(active)
            .context("Note no longer exists in active Filen notes")
    }

    async fn note_body(&self, note: &mut SdkNote) -> Result<String> {
        decrypted(
            self.client
                .get_note_content(note)
                .await
                .map_err(sdk_error)?,
        )
    }

    /// Returns the original stored body, including markup for structured read-only formats.
    pub async fn read_note(&self, id: &str) -> Result<String> {
        self.note_body(&mut self.active_note(id).await?).await
    }

    /// Visit each wanted active note's full body or its read error, one at a time.
    /// Missing IDs are not visited. Only a failure to list metadata fails the whole batch.
    pub async fn read_note_bodies(
        &self,
        wanted: &HashSet<String>,
        mut visit: impl AsyncFnMut(String, Result<String>),
    ) -> Result<()> {
        if wanted.is_empty() {
            return Ok(());
        }
        let notes = self.client.list_notes().await.map_err(sdk_error)?;
        for mut note in notes.into_iter().filter(active) {
            let id = note.uuid().to_string();
            if wanted.contains(&id) {
                visit(id, self.note_body(&mut note).await).await;
            }
        }
        Ok(())
    }

    pub async fn create_note(&self, title: &str) -> Result<Note> {
        ensure!(!title.trim().is_empty(), "A note title is required");
        let _serial = self.writing_notes.lock().await;
        // The SDK creates an empty Text note and registers its owner; don't synthesize a body.
        let note = self
            .client
            .create_note(Some(title.to_owned()))
            .await
            .map_err(sdk_error)
            .context("Note creation not confirmed; refresh before retrying")?;
        Ok(row(&note))
    }

    pub async fn save_note(&self, id: &str, expected: &str, body: &str) -> Result<()> {
        let _serial = self.writing_notes.lock().await;
        let lease = self.client.lock_notes().await.map_err(sdk_error)?;
        let mut note = self.active_note(id).await?;
        let current = self.note_body(&mut note).await?; // also refreshes note_type
        ensure!(
            row(&note).editable,
            "Shared notes, unavailable metadata, and structured note formats are read-only here"
        );
        if !needs_write(&current, expected, body)? {
            return Ok(());
        }
        let preview = body
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(128)
            .collect();
        ensure!(
            lease.is_valid(),
            "Filen notes lock expired; reload before saving"
        );
        // The SDK reuses this lease, but its edit endpoint has no atomic compare-and-swap.
        tokio::select! {
            biased;
            _ = lease.wait_for_loss() => bail!("Filen notes lock lost; reload to check save outcome"),
            result = self.client.set_note_content(&mut note, body, preview) => {
                result.map_err(sdk_error).context("Save not confirmed; reload before retrying")
            }
        }
    }

    /// Copies the full body and native type under a fresh UUID/key, not the source's ACL/history.
    pub async fn duplicate_note(&self, id: &str) -> Result<Note> {
        let _serial = self.writing_notes.lock().await;
        let lease = self.client.lock_notes().await.map_err(sdk_error)?;
        let mut source = self.active_note(id).await?;
        ensure!(
            source.title().is_some(),
            "Cannot copy a note with an unavailable title"
        );
        ensure!(
            lease.is_valid(),
            "Filen notes lock expired; refresh before duplicating"
        );
        // SDK duplicate reads/decrypts the full body, confirms its lease, then writes only to
        // the new note. A later error can leave a partial copy; don't retry automatically.
        let copy = self
            .client
            .duplicate_note(&mut source)
            .await
            .map_err(sdk_error)
            .context("Note copy not confirmed; refresh before retrying")?;
        Ok(row(&copy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_is_not_empty_and_conflicts_do_not_disclose_content() {
        assert!(decrypted(None).is_err());
        assert_eq!(decrypted(Some(String::new())).unwrap(), "");
        assert!(needs_write("line\n", "line\n", "edit").unwrap());
        assert!(!needs_write("edit", "line\n", "edit").unwrap());
        let err = needs_write("private new", "private old", "private draft").unwrap_err();
        assert!(!err.to_string().contains("private"));
    }

    #[test]
    fn editor_only_accepts_personal_plain_string_formats() {
        for kind in ["text", "md", "code"] {
            assert!(can_edit(kind, 1, true));
            assert!(!can_edit(kind, 2, true));
            assert!(!can_edit(kind, 1, false));
        }
        for kind in ["rich", "checklist", "unknown"] {
            assert!(!can_edit(kind, 1, true));
        }
    }
}
