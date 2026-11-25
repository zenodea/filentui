use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use anyhow::{Result, ensure};
use filen_tui::remote::Entry;
use ratatui::widgets::TableState;

pub struct Place {
    pub folder: Entry,
    selected: Option<String>,
    offset: usize,
}

#[derive(Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    by_name: Vec<usize>,
    by_recent: Vec<usize>,
}

pub struct Browser {
    pub trail: Vec<Place>,
    pub listing: Listing,
    pub recent: bool,
    // Indices into this listing, in the active sort order. None means show all.
    favourites: Option<Vec<usize>>,
    pub table: TableState,
    pub generation: u64,
    pub loading: bool,
    pub marks: HashMap<String, &'static str>,
    // Some(empty) is still multi-select: d must not download an unmarked row.
    pub selection: Option<HashSet<String>>,
}

impl Browser {
    pub fn new(root: Entry) -> Self {
        Self {
            trail: vec![Place {
                folder: root,
                selected: None,
                offset: 0,
            }],
            listing: Listing::default(),
            recent: false,
            favourites: None,
            table: TableState::default(),
            generation: 0,
            loading: true,
            marks: HashMap::new(),
            selection: None,
        }
    }

    pub fn folder(&self) -> &Entry {
        &self.trail.last().unwrap().folder
    }
    fn order(&self) -> &[usize] {
        if self.recent {
            &self.listing.by_recent
        } else {
            &self.listing.by_name
        }
    }
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &Entry> {
        self.favourites
            .as_deref()
            .unwrap_or_else(|| self.order())
            .iter()
            .map(|&i| &self.listing.entries[i])
    }
    pub fn favourites_only(&self) -> bool {
        self.favourites.is_some()
    }
    pub fn toggle_filter(&mut self) {
        self.remember();
        self.favourites = (!self.favourites_only()).then(Vec::new);
        self.restore_selection();
    }
    pub fn set_favourite(&mut self, id: &str, value: bool) {
        self.remember();
        if let Some(entry) = self.listing.entries.iter_mut().find(|e| e.id == id) {
            entry.favourite = value;
        }
        self.restore_selection();
    }
    pub fn selected(&self) -> Option<&Entry> {
        self.rows().nth(self.table.selected()?)
    }
    pub fn toggle_sort(&mut self) {
        self.remember();
        self.recent = !self.recent;
        self.restore_selection();
    }
    pub fn toggle_mark(&mut self) {
        let id = self.selected().map(|entry| entry.id.clone());
        let Some(ids) = &mut self.selection else {
            self.selection = Some(HashSet::new());
            return;
        };
        let Some(id) = id else {
            return;
        };
        if !ids.remove(&id) {
            ids.insert(id);
        }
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
        self.listing = Listing::default();
        if let Some(rows) = &mut self.favourites {
            rows.clear();
        }
        self.table = TableState::default();
        self.marks.clear();
        self.selection = None;
    }
    pub fn refresh(&mut self) -> u64 {
        self.remember();
        self.generation += 1;
        self.loading = true;
        self.generation
    }
    pub fn install(&mut self, listing: Listing) {
        // The user can move while a refresh is running. Preserve that selection too.
        self.remember();
        self.listing = listing;
        self.restore_selection();
        self.marks.clear();
        self.loading = false;
    }
    fn restore_selection(&mut self) {
        if self.favourites_only() {
            self.favourites = Some(
                self.order()
                    .iter()
                    .copied()
                    .filter(|&i| self.listing.entries[i].favourite)
                    .collect(),
            );
        }
        // Marks belong to visible revisions. Filtering or refreshing must never queue hidden files.
        if let Some(mut ids) = self.selection.take() {
            if !ids.is_empty() {
                ids = self.rows().filter_map(|e| ids.take(&e.id)).collect();
            }
            self.selection = Some(ids);
        }
        let place = self.trail.last().unwrap();
        let selected = place
            .selected
            .as_ref()
            .and_then(|id| self.rows().position(|f| &f.id == id))
            .unwrap_or(0);
        let len = self.rows().len();
        self.table.select((len > 0).then_some(selected));
        *self.table.offset_mut() = place.offset.min(len.saturating_sub(1));
    }
    pub fn step(&mut self, delta: isize) {
        let len = self.rows().len();
        if len > 0 {
            self.table.select(Some(
                self.table
                    .selected()
                    .unwrap_or(0)
                    .saturating_add_signed(delta)
                    .min(len - 1),
            ));
        }
    }
}

// A remote name is data, never a path or a terminal control sequence.
pub fn prepare(entries: Vec<Entry>) -> Result<Listing> {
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
    // Build both orders on the listing worker, never on a keypress or redraw.
    let mut by_name: Vec<_> = (0..entries.len()).collect();
    by_name.sort_by_cached_key(|&i| {
        let e = &entries[i];
        (!e.is_dir, e.name.to_lowercase(), &e.name)
    });
    let mut by_recent = by_name.clone();
    by_recent.sort_by_key(|&i| std::cmp::Reverse(entries[i].recent_ms));
    Ok(Listing {
        entries,
        by_name,
        by_recent,
    })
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
