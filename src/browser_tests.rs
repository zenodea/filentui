#[path = "../tests/support/offline.rs"]
pub(super) mod offline;

use crate::{App, Message, StorageState, browser::prepare, view};
use crossterm::event::{KeyCode, KeyEvent};
use filen_tui::remote::Entry;
use ratatui::{Terminal, backend::TestBackend};
use tempfile::TempDir;

fn entry(name: &str, is_dir: bool) -> Entry {
    Entry {
        id: format!("id-{name}"),
        name: name.into(),
        is_dir,
        size: 0,
        recent_ms: 0,
        favourite: false,
        hash: None,
    }
}

pub(super) fn app() -> (TempDir, App) {
    let home = tempfile::tempdir().unwrap();
    let app = App::new(offline::Remote::default(), home.path().into());
    (home, app)
}

pub(super) fn press(app: &mut App, code: KeyCode) {
    assert!(app.key(KeyEvent::from(code)));
}

pub(super) fn screen(app: &mut App, width: u16) -> String {
    screen_at(app, width, 16)
}

fn screen_at(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| view::draw(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width.into())
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn ctrl(app: &mut App, c: char) {
    assert!(app.key(KeyEvent::new(
        KeyCode::Char(c),
        crossterm::event::KeyModifiers::CONTROL
    )));
}

#[tokio::test]
async fn slash_filters_locally_and_cancel_restores_the_list() {
    let (_home, mut app) = app();
    let entries = (0..50)
        .map(|i| entry(&format!("{i:02}-Étude.txt"), false))
        .collect();
    app.browser.install(prepare(entries).unwrap());
    press(&mut app, KeyCode::End);
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char(' '));
    screen(&mut app, 25);
    let offset = app.browser.table.offset();
    press(&mut app, KeyCode::Char('/'));
    for c in "q2du?".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Enter);
    let frame = screen(&mut app, 25);
    assert!(frame.contains("No matches") && frame.contains("/q2du?") && !app.details);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.browser.table.offset(), offset);
    assert_eq!(app.browser.table.selected(), Some(49));
    assert_eq!(app.browser.selection.as_ref().unwrap().len(), 1);
    assert!(app.work.file_manager.is_none() && app.work.queue.rows().is_empty() && !app.help);
    press(&mut app, KeyCode::Char('/'));
    app.filter_paste("03-étUDX\nignored");
    press(&mut app, KeyCode::Backspace);
    let frame = screen(&mut app, 25);
    assert!(frame.contains("03-Étude.txt") && !frame.contains("04-Étude.txt"));
    press(&mut app, KeyCode::Enter);
    assert!(app.details && app.filter.is_none());
    assert_eq!(app.browser.selected().unwrap().name, "03-Étude.txt");
    assert!(app.remote.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn slash_only_searches_visible_favourites_and_uses_the_latest_listing() {
    let (_home, mut app) = app();
    let fav = |name| Entry {
        favourite: true,
        ..entry(name, true)
    };
    app.browser
        .install(prepare(vec![fav("older"), entry("hidden", false)]).unwrap());
    press(&mut app, KeyCode::Char('F'));
    press(&mut app, KeyCode::Char('/'));
    assert!(!screen(&mut app, 90).contains("hidden"));
    app.filter_paste("folder");
    app.tx
        .send(Message::Listing(
            app.browser.generation,
            prepare(vec![fav("new folder"), entry("hidden folder", false)]),
        ))
        .unwrap();
    app.messages();
    let frame = screen(&mut app, 90);
    assert!(frame.contains("new folder/") && !frame.contains("hidden folder"));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.browser.folder().name, "new folder");
}

#[tokio::test]
async fn half_page_uses_visible_height_and_never_picks_or_queues() {
    let (home, mut app) = app();
    let entries: Vec<_> = (0..80).map(|n| entry(&format!("{n:02}"), false)).collect();
    app.browser.install(prepare(entries.clone()).unwrap());
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('v'));
    for height in [9, 22, 39] {
        screen_at(&mut app, 80, height);
        let half = usize::from((app.hit.rows.height / 2).max(1));
        ctrl(&mut app, 'd');
        assert_eq!(app.browser.table.selected(), Some(half));
        ctrl(&mut app, 'u');
        ctrl(&mut app, 'u');
        assert_eq!(app.browser.table.selected(), Some(0));
    }
    assert_eq!(app.browser.selection.as_ref().unwrap().len(), 1);
    assert!(app.work.file_manager.is_none() && app.work.queue.rows().is_empty());
    assert!(app.remote.0.lock().unwrap().is_empty());
    for e in entries {
        app.work
            .queue
            .enqueue(crate::queue::Job::download(e, home.path().join("Filen")).unwrap());
    }
    press(&mut app, KeyCode::Tab);
    screen_at(&mut app, 80, 20);
    ctrl(&mut app, 'd');
    let queue_half = usize::from((app.hit.download_rows.height / 2).max(1));
    assert_eq!(app.work.qcursor, queue_half);
    press(&mut app, KeyCode::End);
    ctrl(&mut app, 'd');
    assert_eq!(app.work.qcursor, 79);
    ctrl(&mut app, 'u');
    assert_eq!(app.work.qcursor, 79 - queue_half);
}

#[tokio::test]
async fn back_restores_a_large_folder_and_ignores_a_late_child_listing() {
    let (_home, mut app) = app();
    let mut parent: Vec<_> = (0..10_000)
        .map(|n| entry(&format!("folder-{n:05}"), true))
        .collect();
    app.browser.install(prepare(parent.clone()).unwrap());
    press(&mut app, KeyCode::End);
    assert!(screen(&mut app, 80).contains("› \u{f07b} folder-09999/"));
    let offset = app.browser.table.offset();
    assert!(offset > 0);
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.browser.folder().name, "folder-09999");
    let child_request = app.browser.generation;
    press(&mut app, KeyCode::Backspace);

    // The selected entry is no longer at the end. A stale child reply arrives last.
    parent.remove(0);
    parent.push(entry("new-sibling", true));
    app.tx
        .send(Message::Listing(app.browser.generation, prepare(parent)))
        .unwrap();
    app.tx
        .send(Message::Listing(
            child_request,
            prepare(vec![entry("outdated.pdf", false)]),
        ))
        .unwrap();
    app.messages();
    let restored = screen(&mut app, 80);
    assert_eq!(app.browser.folder().name, "root");
    assert!(restored.contains("› \u{f07b} folder-09999/"), "{restored}");
    assert_eq!(app.browser.table.offset(), offset);
    assert!(!app.browser.loading);
    app.work.stop_checks();
}

#[tokio::test]
async fn icons_precede_the_filename_even_in_the_narrow_browser() {
    let (_home, mut app) = app();
    app.browser.install(
        prepare(vec![
            entry("a.PDF", false),
            entry("b.png", false),
            entry("c.zip", true),
        ])
        .unwrap(),
    );
    let shown = screen(&mut app, 25);
    for name in ["\u{f1c1} a.PDF", "\u{f1c5} b.png", "\u{f07b} c.zip/"] {
        assert!(shown.contains(name), "{shown}");
    }
}

#[tokio::test]
async fn sort_toggles_locally_and_keeps_selection_across_refresh() {
    let (_home, mut app) = app();
    let timed = |name, dir, recent_ms| Entry {
        recent_ms,
        ..entry(name, dir)
    };
    let items = vec![
        timed("z", false, 3),
        timed("b", true, 1),
        timed("A", false, 3),
    ];
    app.browser.install(prepare(items.clone()).unwrap());
    assert_eq!(
        app.browser
            .rows()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["b", "A", "z"]
    );
    press(&mut app, KeyCode::Char('s'));
    assert_eq!(
        app.browser
            .rows()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "z", "b"]
    );
    assert!(screen(&mut app, 90).contains("Recent"));
    assert_eq!(app.browser.selected().unwrap().id, "id-b");
    app.browser.install(prepare(items).unwrap());
    assert_eq!(app.browser.table.selected(), Some(2));
    press(&mut app, KeyCode::Char('s'));
    assert_eq!(app.browser.table.selected(), Some(0));
    assert!(app.listing.is_none());
}

async fn request_favourite(app: &mut App) -> offline::FavouriteCall {
    press(app, KeyCode::Char('f'));
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(call) = app.remote.1.lock().unwrap().take() {
                return call;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("missing favourite call")
}

async fn finish_favourite(
    app: &mut App,
    ack: tokio::sync::oneshot::Sender<anyhow::Result<bool>>,
    result: anyhow::Result<bool>,
) {
    ack.send(result).unwrap();
    app.favourite.as_mut().unwrap().await.unwrap();
    app.messages();
}

#[tokio::test]
async fn favourites_use_the_acknowledged_value_and_preserve_the_highlight() {
    let (_home, mut app) = app();
    let mut dir = entry("folder", true);
    dir.favourite = true;
    app.browser
        .install(prepare(vec![dir, entry("file", false)]).unwrap());
    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    term.draw(|frame| view::draw(frame, &mut app)).unwrap();
    let heart = term
        .backend()
        .buffer()
        .content
        .iter()
        .find(|cell| cell.symbol() == "♥")
        .unwrap();
    assert_eq!(heart.fg, ratatui::style::Color::Red);
    assert!(!heart.modifier.contains(ratatui::style::Modifier::REVERSED));
    press(&mut app, KeyCode::Down);
    let (id, parent, value, ack) = request_favourite(&mut app).await;
    assert_eq!(
        (id.as_str(), parent.as_str(), value),
        ("id-file", "id-root", true)
    );
    press(&mut app, KeyCode::Char('f')); // Ignore a repeat while the write is pending.
    assert!(screen(&mut app, 80).contains("Saving favourite"));
    assert!(!app.browser.selected().unwrap().favourite);
    press(&mut app, KeyCode::Up);
    finish_favourite(&mut app, ack, Ok(true)).await;
    assert_eq!(*app.remote.0.lock().unwrap(), ["favourite"]);
    assert_eq!(app.browser.selected().unwrap().id, "id-folder");
    assert!(screen(&mut app, 80).contains("♥ \u{f15b} file"));

    press(&mut app, KeyCode::Char('F'));
    let (id, _, value, ack) = request_favourite(&mut app).await;
    assert_eq!((id.as_str(), value), ("id-folder", false));
    finish_favourite(&mut app, ack, Ok(true)).await; // Server still says on.
    assert_eq!(app.browser.rows().len(), 2);
    assert_eq!(app.status, "folder · Filen favourite: on");
    let (_, _, _, ack) = request_favourite(&mut app).await;
    finish_favourite(&mut app, ack, Err(anyhow::anyhow!("offline"))).await;
    assert!(app.status.contains("failed: offline"));
    assert_eq!(app.browser.rows().len(), 2);
    let (_, _, _, ack) = request_favourite(&mut app).await;
    finish_favourite(&mut app, ack, Ok(false)).await;
    assert_eq!(app.browser.rows().len(), 1);
    assert_eq!(app.browser.selected().unwrap().id, "id-file");
    let (_, _, _, ack) = request_favourite(&mut app).await;
    finish_favourite(&mut app, ack, Ok(false)).await;
    assert!(app.browser.selected().is_none());
    assert!(screen(&mut app, 80).contains("No favourites here"));
    press(&mut app, KeyCode::Char('F'));
    assert_eq!(app.browser.rows().len(), 2);
    assert_eq!(app.browser.selected().unwrap().id, "id-file");
}

#[tokio::test]
async fn late_favourite_reply_never_patches_a_new_folder_or_overlapping_refresh() {
    let (_home, mut app) = app();
    let dir = entry("folder", true);
    app.browser.install(prepare(vec![dir.clone()]).unwrap());
    let (_, _, _, ack) = request_favourite(&mut app).await;
    press(&mut app, KeyCode::Enter);
    let g = app.browser.generation;
    app.browser
        .install(prepare(vec![entry("child", false)]).unwrap());
    app.status = "current folder".into();
    finish_favourite(&mut app, ack, Ok(true)).await;
    assert_eq!(app.browser.generation, g);
    assert_eq!(app.status, "current folder");
    assert!(!app.browser.selected().unwrap().favourite);

    press(&mut app, KeyCode::Backspace);
    app.browser.install(prepare(vec![dir.clone()]).unwrap());
    let (_, _, _, ack) = request_favourite(&mut app).await;
    press(&mut app, KeyCode::Char('r'));
    let stale = app.browser.generation;
    finish_favourite(&mut app, ack, Ok(true)).await;
    assert!(app.browser.generation > stale); // Read again after the write.
    app.tx
        .send(Message::Listing(stale, prepare(vec![dir.clone()])))
        .unwrap();
    app.messages();
    assert!(app.browser.loading);
    let confirmed = Entry {
        favourite: true,
        ..dir
    };
    app.tx
        .send(Message::Listing(
            app.browser.generation,
            prepare(vec![confirmed]),
        ))
        .unwrap();
    app.messages();
    assert!(app.browser.selected().unwrap().favourite);
}

#[tokio::test]
async fn highlight_and_responsive_details_remain_local() {
    let (_home, mut app) = app();
    app.browser.install(
        prepare(vec![
            entry("first.txt", false),
            entry("selected.pdf", false),
        ])
        .unwrap(),
    );
    press(&mut app, KeyCode::Down);
    let wide = screen(&mut app, 120);
    assert!(
        wide.contains("first.txt") && wide.contains("File · 0 B"),
        "{wide}"
    );
    let narrow = screen(&mut app, 52);
    assert!(
        narrow.contains("selected.pdf") && !narrow.contains("File · 0 B"),
        "{narrow}"
    );
    press(&mut app, KeyCode::Char('i'));
    app.update_preview();
    let details = screen(&mut app, 52);
    assert!(
        details.contains("selected.pdf")
            && details.contains("File · 0 B")
            && !details.contains("first.txt"),
        "{details}"
    );
    press(&mut app, KeyCode::Esc);
    assert_eq!(screen(&mut app, 52), narrow);
    app.messages();
    tokio::task::yield_now().await;
    assert!(app.listing.is_none());
    assert!(app.remote.0.lock().unwrap().is_empty());
    assert!(!app.work.queue.busy());
}

#[tokio::test]
async fn bulk_download_uses_display_order_not_mark_order_or_cursor() {
    let (_home, mut app) = app();
    let music = entry("music", false);
    let alias = Entry {
        name: "z-alias".into(),
        ..music.clone()
    };
    app.browser.install(
        prepare(vec![
            entry("album", true),
            music,
            alias,
            entry("notes", false),
        ])
        .unwrap(),
    );
    press(&mut app, KeyCode::Char('v')); // enter select mode without marking
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('v')); // music
    press(&mut app, KeyCode::Char('k'));
    press(&mut app, KeyCode::Char(' ')); // album
    press(&mut app, KeyCode::End); // notes: not marked
    press(&mut app, KeyCode::Char('d'));
    assert!(app.status.contains("Queued 2"));
    press(&mut app, KeyCode::Char('d'));
    let rows = app.work.queue.rows();
    assert_eq!(rows.len(), 2);
    assert!(rows.get(0).unwrap().text.contains("↓ album"));
    assert!(rows.get(1).unwrap().text.contains("↓ music"));
    assert!(app.status.contains("2 already queued"));
}

#[tokio::test]
async fn bulk_download_after_sort_and_filter_never_queues_a_hidden_row() {
    let (_home, mut app) = app();
    let entries = [("a", 1, true), ("b", 2, false), ("c", 3, true)]
        .into_iter()
        .map(|(name, recent_ms, favourite)| Entry {
            recent_ms,
            favourite,
            ..entry(name, false)
        })
        .collect();
    app.browser.install(prepare(entries).unwrap());
    for code in [
        KeyCode::Char('v'),
        KeyCode::Char('v'),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char('v'),
        KeyCode::Char('F'),
        KeyCode::Char('s'),
    ] {
        press(&mut app, code);
    }
    let rendered = screen(&mut app, 100);
    assert!(
        rendered.contains("2 marked") && rendered.contains("Recent"),
        "{rendered}"
    );
    press(&mut app, KeyCode::Char('d'));
    let queued = app.work.queue.rows();
    assert_eq!(queued.len(), 2);
    assert!(queued.get(0).unwrap().text.contains("↓ c"));
    assert!(queued.get(1).unwrap().text.contains("↓ a"));
}

#[tokio::test]
async fn toggling_or_clearing_marks_is_not_verification_or_navigation() {
    let (_home, mut app) = app();
    app.browser
        .install(prepare(vec![entry("folder", true)]).unwrap());
    press(&mut app, KeyCode::Enter);
    app.browser
        .install(prepare(vec![entry("one", false), entry("two", false)]).unwrap());
    app.browser
        .marks
        .insert("id-one".into(), crate::work::MATCH);
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('d'));
    assert!(app.work.queue.rows().is_empty());
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('j'));
    let marked = screen(&mut app, 100);
    assert!(
        marked.contains("1 marked")
            && marked.contains("[*] \u{f15b} one")
            && marked.contains("› [ ] \u{f15b} two"),
        "{marked}"
    );
    assert!(marked.contains(crate::work::MATCH) && marked.contains("Esc clear"));
    press(&mut app, KeyCode::Char('V'));
    assert_eq!(app.status, "Checking two…");
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('d')); // no marks, still in multi-select
    assert!(app.work.queue.rows().is_empty());
    press(&mut app, KeyCode::Char(' '));
    assert!(screen(&mut app, 100).contains("1 marked"));
    press(&mut app, KeyCode::Esc);
    assert!(app.browser.selection.is_none());
    assert_eq!(app.browser.folder().name, "folder");
    assert_eq!(app.browser.marks.get("id-one"), Some(&crate::work::MATCH));
    press(&mut app, KeyCode::Char('d'));
    assert!(app.work.queue.rows().get(0).unwrap().text.contains("↓ one"));
    app.work.stop_checks();
}

#[tokio::test]
async fn refresh_keeps_surviving_ids_only_and_marks_never_cross_views() {
    let (_home, mut app) = app();
    let mut folder = entry("folder", true);
    app.browser.install(
        prepare(vec![
            entry("gone", false),
            folder.clone(),
            entry("keep", false),
        ])
        .unwrap(),
    );
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('r'));
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char(' ')); // marked while the listing was pending
    folder.name = "renamed".into();
    let mut replacement = entry("gone", false);
    replacement.id = "new-revision".into();
    app.tx
        .send(Message::Listing(
            app.browser.generation,
            prepare(vec![entry("keep", false), replacement, folder]),
        ))
        .unwrap();
    app.messages();
    let files = screen(&mut app, 100);
    assert!(
        files.contains("1 marked")
            && files.contains("› [*] \u{f07b} renamed/")
            && files.contains("[ ] \u{f15b} gone"),
        "{files}"
    );
    press(&mut app, KeyCode::Char('1')); // same tab
    assert!(app.browser.selection.is_some());
    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Tab);
    assert!(app.browser.selection.is_none());
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Right);
    assert!(app.browser.selection.is_none());
    app.browser
        .install(prepare(vec![entry("child", false)]).unwrap());
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Left);
    assert!(app.browser.selection.is_none());
}

#[tokio::test]
async fn storage_is_account_wide_and_refreshes_independently_of_listing() {
    let (_home, mut app) = app();
    app.browser
        .install(prepare(vec![entry("folder", true)]).unwrap());
    app.refresh();
    press(&mut app, KeyCode::Char('r')); // coalesce while storage is loading
    assert!(screen(&mut app, 90).contains("Loading…"));
    for expected_calls in 1..=2 {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while matches!(app.storage, StorageState::Loading) {
                tokio::task::yield_now().await;
                app.messages();
            }
        })
        .await
        .unwrap();
        let wide = screen_at(&mut app, 100, 24);
        assert!(wide.find(" Selected ").unwrap() < wide.find(" Storage ").unwrap());
        for label in [
            "3.0 GiB / 4.0 GiB",
            "Capacity",
            "75%",
            "Versions",
            "1.0 GiB",
            "Unfinished",
            "64 B",
        ] {
            assert!(wide.contains(label), "{wide}");
        }
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Backspace);
        tokio::task::yield_now().await;
        assert_eq!(
            app.remote
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|&&s| s == "storage")
                .count(),
            expected_calls
        );
        if expected_calls == 1 {
            press(&mut app, KeyCode::Char('r'));
        }
    }
}

#[tokio::test]
async fn file_styles_keep_status_labels_and_align_the_sidebar() {
    use ratatui::style::Color;
    let (home, mut app) = app();
    let mut items = vec![];
    for (name, dir, bytes, favourite, mark) in [
        ("Projects", true, 0, false, "Remote only"),
        ("Receipts", true, 0, false, "Remote only"),
        (
            "design-notes.pdf",
            false,
            2_400_000,
            true,
            crate::work::MATCH,
        ),
        (
            "field-recording.flac",
            false,
            85_000_000,
            false,
            "Remote only",
        ),
        ("itinerary.md", false, 20_000, false, "Different"),
        (
            "lake-at-dusk.jpg",
            false,
            5_800_000,
            true,
            crate::work::MATCH,
        ),
    ] {
        let e = Entry {
            size: bytes,
            favourite,
            ..entry(name, dir)
        };
        items.push((e, mark));
    }
    app.browser
        .install(prepare(items.iter().map(|(e, _)| e.clone()).collect()).unwrap());
    for (e, mark) in items {
        app.browser.marks.insert(e.id, mark);
    }
    app.browser.table.select(Some(2));
    app.storage = StorageState::Ready(offline::Storage {
        used: 37 << 30,
        limit: 100 << 30,
        versions: 5 << 30,
        unfinished: 1 << 30,
    });
    app.work.queue.enqueue(
        crate::queue::Job::download(
            entry("field-recording.flac", false),
            home.path().join("Filen"),
        )
        .unwrap(),
    );
    let mut term = Terminal::new(TestBackend::new(106, 21)).unwrap();
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    assert!(
        buf.content
            .iter()
            .any(|cell| cell.bg == Color::Cyan && cell.fg == Color::Black)
    );
    assert!(
        buf.content
            .iter()
            .any(|cell| cell.symbol() == "✓" && cell.fg == Color::Green)
    );
    assert!(
        buf.content
            .iter()
            .any(|cell| cell.symbol() == "♥" && cell.fg == Color::Red)
    );
    assert!(buf.content.iter().any(|cell| cell.bg == Color::Blue));
    let screen = screen_at(&mut app, 106, 21);
    assert!(
        screen.contains("╮ ╭") && screen.contains("2 Notes") && screen.contains("Different"),
        "{screen}"
    );
}

#[tokio::test]
async fn downloads_and_storage_share_a_bottom_row_and_mouse_focus_tracks_the_pane() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind as M};
    let (home, mut app) = app();
    let entries: Vec<_> = (0..12)
        .map(|i| entry(&format!("file-{i:02}"), false))
        .collect();
    app.browser.install(prepare(entries.clone()).unwrap());
    for e in entries {
        app.work
            .queue
            .enqueue(crate::queue::Job::download(e, home.path().join("Filen")).unwrap());
    }
    let click = |r: ratatui::layout::Rect, dy: u16| MouseEvent {
        kind: M::Down(MouseButton::Left),
        column: r.x,
        row: r.y + dy,
        modifiers: KeyModifiers::NONE,
    };
    for (width, height) in [(100, 24), (120, 32), (90, 16)] {
        let frame = screen_at(&mut app, width, height);
        let rows: Vec<_> = frame.lines().collect();
        let d = app.hit.downloads;
        assert!(app.hit.files.bottom() <= d.top() && app.hit.files.x == d.x);
        assert!(
            rows[usize::from(d.y)].contains("Downloads")
                && rows[usize::from(d.y)].contains("Storage"),
            "{frame}"
        );
        assert_eq!(
            rows[usize::from(d.bottom() - 1)].chars().last(),
            Some('╯'),
            "{frame}"
        );
    }
    screen_at(&mut app, 120, 32);
    app.files_mouse(click(app.hit.download_rows, 1));
    assert!(app.downloads_focus && app.work.qcursor == 1);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    assert_eq!(app.work.qcursor, 2);
    assert_eq!(app.work.queue.rows().len(), 13);
    assert_eq!(app.browser.table.selected(), Some(0));
    screen_at(&mut app, 60, 18);
    app.files_mouse(click(app.hit.rows, 1));
    assert!(!app.downloads_focus);
    assert_eq!(app.browser.table.selected(), Some(1));
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.browser.selection.as_ref().unwrap().len(), 1);
    assert_eq!(app.work.qcursor, 2);
    assert!(app.remote.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn downloads_remain_reachable_below_narrow_details_at_minimum_height() {
    let (home, mut app) = app();
    app.browser
        .install(prepare(vec![entry("file", false)]).unwrap());
    app.work.queue.enqueue(
        crate::queue::Job::download(entry("short.txt", false), home.path().join("Filen")).unwrap(),
    );
    press(&mut app, KeyCode::Char('i'));
    let collapsed = screen_at(&mut app, 25, 7);
    assert!(
        collapsed.contains("Storage:") && collapsed.contains("Downloads:"),
        "{collapsed}"
    );
    press(&mut app, KeyCode::Tab);
    let active = screen_at(&mut app, 25, 7);
    assert!(
        active.contains("short.txt") && active.contains("Queued"),
        "{active}"
    );
    assert!(app.downloads_focus && app.details && app.hit.download_rows.height >= 1);
    press(&mut app, KeyCode::Esc);
    assert!(!app.downloads_focus && app.details);
    assert!(screen_at(&mut app, 25, 7).contains("Storage:"));
}

#[tokio::test]
async fn storage_handles_empty_unknown_full_and_small_screens() {
    let (_home, mut app) = app();
    app.browser.install(prepare(vec![]).unwrap());
    let mut storage = offline::Storage {
        used: 0,
        limit: 100,
        versions: 0,
        unfinished: 0,
    };
    app.storage = StorageState::Ready(storage);
    let empty = screen(&mut app, 90);
    assert!(
        empty.contains("Empty folder") && empty.contains("0 B / 100 B") && empty.contains("0%")
    );
    storage.used = 125;
    app.storage = StorageState::Ready(storage);
    let over = screen(&mut app, 90);
    assert!(
        over.contains("Over quota") && over.contains("125%") && over.contains('━'),
        "{over}"
    );
    storage.limit = 0;
    app.storage = StorageState::Ready(storage);
    let unknown = screen_at(&mut app, 90, 24);
    assert!(unknown.contains("125 B used · limit unknown") && !unknown.contains('%'));
    assert!(!screen(&mut app, 50).contains("Storage"));
    press(&mut app, KeyCode::Char('i'));
    assert!(screen(&mut app, 50).contains("Storage: 125 B used · limit unknown"));
    app.tx
        .send(Message::Storage(Err(anyhow::anyhow!("private error"))))
        .unwrap();
    app.messages();
    let small = screen_at(&mut app, 25, 7);
    assert!(
        small.contains("Storage: Unavailable") && !small.contains("private error"),
        "{small}"
    );
    assert!(screen_at(&mut app, 24, 6).contains("Enlarge terminal"));
}

#[tokio::test]
async fn reveal_uses_the_highlighted_local_path_not_marks_or_uploads() {
    use crate::work::FileManager;
    let (home, mut app) = app();
    app.browser
        .install(prepare(vec![entry("nested", true)]).unwrap());
    press(&mut app, KeyCode::Enter);
    app.browser
        .install(prepare(vec![entry("first", false), entry("notes 2.txt", false)]).unwrap());
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Down);
    let expected = home.path().join("Filen/nested/notes 2.txt");
    press(&mut app, KeyCode::Char('O'));
    assert!(matches!(app.work.file_manager.take(),Some(FileManager::Reveal(p)) if p==expected));
    assert!(app.work.queue.rows().is_empty() && app.work.dialog.is_none());
    app.file_manager_done(Ok(None));
    assert!(app.work.dialog.is_none());
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('d'));
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Char('O'));
    assert!(matches!(app.work.file_manager.take(),Some(FileManager::Reveal(p)) if p==expected));
    assert!(!expected.exists());
    app.work.queue.enqueue(
        crate::queue::Job::upload(home.path().join("source.txt"), app.remote.root()).unwrap(),
    );
    press(&mut app, KeyCode::End);
    press(&mut app, KeyCode::Char('O'));
    assert!(app.work.file_manager.is_none() && app.status.contains("upload sources"));
}

#[tokio::test]
async fn explicit_download_marks_the_right_file_while_browsing() {
    let (home, mut app) = app();
    let mut file = entry("sample.txt", false);
    file.size = offline::BODY.len() as u64;
    file.hash = Some(blake3::hash(offline::BODY).to_hex().to_string());
    let id = file.id.clone();
    app.browser
        .install(prepare(vec![file, entry("other.txt", false)]).unwrap());
    press(&mut app, KeyCode::End);
    press(&mut app, KeyCode::Char('d'));
    press(&mut app, KeyCode::Tab);
    let compact = screen(&mut app, 25);
    assert!(
        compact.contains("↓ sample.txt") && compact.contains("Queued"),
        "{compact}"
    );
    let queue = screen(&mut app, 100);
    assert!(
        queue.contains("sample.txt") && queue.contains("Queued"),
        "{queue}"
    );
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Up);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while app.work.queue.busy() {
            app.messages();
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("queued download did not finish");
    assert_eq!(
        std::fs::read(home.path().join("Filen/sample.txt")).unwrap(),
        offline::BODY
    );
    assert_eq!(app.browser.selected().unwrap().name, "other.txt");
    assert_eq!(app.browser.marks.get(&id), Some(&crate::work::MATCH));
    assert_eq!(*app.remote.0.lock().unwrap(), ["download"]);
}
