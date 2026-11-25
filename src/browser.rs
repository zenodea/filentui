use std::{collections::HashMap, path::PathBuf};

use anyhow::{Result, ensure};
use filen_tui::remote::Entry;
use ratatui::widgets::TableState;

pub struct Place {
    pub folder: Entry,
    selected: Option<String>,
    offset: usize,
}

pub struct Browser {
    pub trail: Vec<Place>,
    pub files: Vec<Entry>,
    pub table: TableState,
    pub generation: u64,
    pub loading: bool,
    pub marks: HashMap<String, &'static str>,
}

impl Browser {
    pub fn new(root: Entry) -> Self {
        Self {
            trail: vec![Place {
                folder: root,
                selected: None,
                offset: 0,
            }],
            files: vec![],
            table: TableState::default(),
            generation: 0,
            loading: true,
            marks: HashMap::new(),
        }
    }

    pub fn folder(&self) -> &Entry {
        &self.trail.last().unwrap().folder
    }
    pub fn selected(&self) -> Option<&Entry> {
        self.table.selected().and_then(|i| self.files.get(i))
    }
    pub fn relative(&self) -> PathBuf {
        self.trail.iter().skip(1).map(|p| &p.folder.name).collect()
    }
    pub fn breadcrumb(&self) -> String {
        let mut s = String::from("Filen /");
        for p in self.trail.iter().skip(1) {
            s.push(' ');
            s.push_str(&visible(&p.folder.name));
            s.push_str(" /");
        }
        s
    }
    fn remember(&mut self) {
        if let Some(id) = self.selected().map(|entry| entry.id.clone()) {
            let place = self.trail.last_mut().unwrap();
            place.selected = Some(id);
            place.offset = self.table.offset();
        }
    }
    pub fn enter(&mut self) -> bool {
        let Some(entry) = self.selected().filter(|e| e.is_dir).cloned() else {
            return false;
        };
        self.remember();
        self.trail.push(Place {
            folder: entry,
            selected: None,
            offset: 0,
        });
        self.clear();
        true
    }
    pub fn back(&mut self) -> bool {
        if self.trail.len() == 1 {
            return false;
        }
        self.trail.pop();
        self.clear();
        true
    }
    fn clear(&mut self) {
        self.files.clear();
        self.table = TableState::default();
        self.marks.clear();
    }
    pub fn refresh(&mut self) -> u64 {
        self.remember();
        self.generation += 1;
        self.loading = true;
        self.generation
    }
    pub fn install(&mut self, entries: Vec<Entry>) {
        // The user can move while a refresh is running. Preserve that selection too.
        self.remember();
        self.files = entries;
        let place = self.trail.last().unwrap();
        let selected = place
            .selected
            .as_ref()
            .and_then(|id| self.files.iter().position(|f| &f.id == id))
            .unwrap_or(0);
        self.table
            .select((!self.files.is_empty()).then_some(selected));
        *self.table.offset_mut() = place.offset.min(self.files.len().saturating_sub(1));
        self.marks.clear();
        self.loading = false;
    }
    pub fn step(&mut self, delta: isize) {
        if !self.files.is_empty() {
            self.table.select(Some(
                self.table
                    .selected()
                    .unwrap_or(0)
                    .saturating_add_signed(delta)
                    .min(self.files.len() - 1),
            ));
        }
    }
}

// A remote name is data, never a path or a terminal control sequence.
pub fn prepare(mut entries: Vec<Entry>) -> Result<Vec<Entry>> {
    use std::collections::HashSet;
    let mut names = HashSet::new();
    for e in &entries {
        ensure!(
            valid_name(&e.name),
            "Filen returned an unsafe filename; no local path was used"
        );
        ensure!(
            names.insert(e.name.as_str()),
            "Filen returned duplicate names; folder is ambiguous"
        );
    }
    entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    Ok(entries)
}
fn valid_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\0'])
}
pub fn visible(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect()
}
pub fn size(n: u64) -> String {
    for (power, unit) in [(40, "TiB"), (30, "GiB"), (20, "MiB"), (10, "KiB")] {
        if n >= (1 << power) {
            return format!("{:.1} {unit}", n as f64 / (1u64 << power) as f64);
        }
    }
    format!("{n} B")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_single_components_and_inert_on_screen() {
        for bad in ["", ".", "..", "x/y", "/tmp/x", "a\0b"] {
            assert!(!valid_name(bad));
        }
        assert!(valid_name(" my notes.pdf "));
        assert_eq!(visible("a\x1b\n\u{202e}b"), "a���b");
    }
    #[test]
    fn sizes_have_units() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1536), "1.5 KiB");
    }
}
