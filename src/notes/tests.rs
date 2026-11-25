use super::{LOCAL_DIFFERS, Page, Reply};
use crate::{
    App, Message, Tab,
    browser_tests::{app as test_app, ctrl, press, screen},
    work::MATCH,
};
use crossterm::event::KeyCode as K;
use std::fs;

fn app() -> (tempfile::TempDir, App) {
    let (home, mut app) = test_app();
    // A leaked drive shortcut would have a real selection to act on.
    let file = crate::remote::Entry {
        id: "drive-file".into(),
        name: "drive-only.txt".into(),
        is_dir: false,
        ..app.remote.root()
    };
    app.browser
        .install(crate::browser::prepare(vec![file]).unwrap());
    (home, app)
}

async fn finish(app: &mut App) {
    let (_, task) = app
        .notes
        .request
        .as_mut()
        .expect("expected a Notes request");
    task.await.unwrap();
    app.messages();
}

async fn enter(app: &mut App) {
    press(app, K::Char('2'));
    assert!(app.tab == Tab::Notes);
    finish(app).await;
    if let Some(scan) = app.notes.scan.take() {
        scan.await.unwrap();
        app.messages();
    }
}

fn reader(app: &App) -> &str {
    match &app.notes.page {
        Page::Read { body, .. } => body,
        _ => panic!("expected the reader"),
    }
}

fn no_drive_actions(app: &App) {
    assert!(app.work.file_manager.is_none() && app.work.queue.rows().is_empty());
    assert!(app.work.dialog.is_none() && app.browser.selection.is_none());
    let calls = app.remote.0.lock().unwrap();
    assert!(
        calls.iter().all(|&c| matches!(
            c,
            "list_notes" | "read_note" | "create_note" | "save_note" | "duplicate_note"
        )),
        "{calls:?}"
    );
}

#[tokio::test]
async fn create_type_paste_and_save_only_on_ctrl_s() {
    let (_home, mut app) = app();
    enter(&mut app).await;
    press(&mut app, K::Char('n'));
    for c in "5qh".chars() {
        press(&mut app, K::Char(c));
    }
    app.notes.paste(" notes\nnot part of title");
    press(&mut app, K::Enter);
    finish(&mut app).await;
    let note = app.notes.selected().unwrap().clone();
    assert_eq!(note.title, "5qh notes");
    for c in "12345qudOh?".chars() {
        press(&mut app, K::Char(c));
    }
    press(&mut app, K::Tab);
    press(&mut app, K::Enter);
    app.notes.paste("日本語\nline 3");
    let expected = "12345qudOh?\t\n日本語\nline 3";
    assert!(app.tab == Tab::Notes && !app.help);
    assert_eq!(app.remote.read_note(&note.id).await.unwrap(), "");

    press(&mut app, K::Esc);
    assert!(screen(&mut app, 100).contains("NORMAL"));
    press(&mut app, K::Esc);
    assert!(matches!(app.notes.page, Page::Edit { discard: true, .. }));
    press(&mut app, K::Char('n')); // keep editing
    assert!(
        matches!(&app.notes.page, Page::Edit { text, discard:false, .. } if text.matches(expected))
    );
    ctrl(&mut app, 's');
    finish(&mut app).await;
    assert_eq!(reader(&app), expected);
    assert_eq!(app.remote.read_note(&note.id).await.unwrap(), expected);

    press(&mut app, K::Char('e'));
    assert!(screen(&mut app, 100).contains("NORMAL"));
    press(&mut app, K::Char('i'));
    app.notes.paste("unsaved");
    press(&mut app, K::Esc);
    press(&mut app, K::Esc);
    press(&mut app, K::Char('y')); // discard without writing
    assert_eq!(reader(&app), expected);
    assert_eq!(app.remote.read_note(&note.id).await.unwrap(), expected);
    no_drive_actions(&app);
}

#[tokio::test]
async fn vim_navigation_and_view_do_not_change_raw_cloud_body() {
    let (_home, mut app) = app();
    let original = "界\r\nunsafe \x1b\u{202e}\0\n";
    let n = app.remote.create_note("raw").await.unwrap();
    app.remote.save_note(&n.id, "", original).await.unwrap();
    enter(&mut app).await;
    press(&mut app, K::Char('e'));
    finish(&mut app).await;
    assert!(screen(&mut app, 90).contains("NORMAL"));
    for c in ['/', '\u{202e}', '\x1b'] {
        press(&mut app, K::Char(c));
    }
    let search = screen(&mut app, 90);
    assert!(search.contains("SEARCH /�") && !search.contains(['\x1b', '\u{202e}']));
    press(&mut app, K::Esc);
    press(&mut app, K::Char('v'));
    press(&mut app, K::Char('j'));
    let shown = screen(&mut app, 90);
    assert!(shown.contains("VISUAL") && !shown.contains('\x1b') && !shown.contains('\u{202e}'));
    press(&mut app, K::Char('i')); // partial `vi…` must not swallow Esc
    press(&mut app, K::Esc);
    assert!(screen(&mut app, 90).contains("NORMAL"));
    press(&mut app, K::Esc); // nothing changed: no discard prompt or remote save
    assert_eq!(reader(&app), original);
    press(&mut app, K::Char('e'));
    ctrl(&mut app, 's');
    finish(&mut app).await;
    assert_eq!(app.remote.read_note(&n.id).await.unwrap(), original);
    no_drive_actions(&app);
}

#[tokio::test]
async fn different_local_copy_does_not_block_a_cloud_save_or_get_overwritten() {
    let (home, mut app) = app();
    let note = app.remote.create_note("example").await.unwrap();
    enter(&mut app).await;
    press(&mut app, K::Char('d'));
    finish(&mut app).await;
    let path = super::local::path(home.path(), &note.id).unwrap();
    fs::write(&path, "local edit").unwrap();

    press(&mut app, K::Char('e'));
    finish(&mut app).await;
    assert_eq!(app.notes.marks[&note.id], LOCAL_DIFFERS);
    app.notes.paste("cloud edit");
    ctrl(&mut app, 's');
    finish(&mut app).await;
    assert_eq!(app.remote.read_note(&note.id).await.unwrap(), "cloud edit");
    assert_eq!(reader(&app), "cloud edit");
    assert!(
        app.notes
            .status
            .contains("Saved to Filen · local copy differs")
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "local edit");
    press(&mut app, K::Esc);
    assert!(screen(&mut app, 90).contains(LOCAL_DIFFERS));
    assert!(screen(&mut app, 25).contains("Differs"));
}

#[tokio::test]
async fn stale_save_preserves_the_draft_and_the_other_writers_change() {
    let (_home, mut app) = app();
    let note = app.remote.create_note("conflict").await.unwrap();
    enter(&mut app).await;
    press(&mut app, K::Char('e'));
    finish(&mut app).await;
    app.notes.paste("my unsaved draft");
    app.remote
        .save_note(&note.id, "", "newer body")
        .await
        .unwrap();
    ctrl(&mut app, 's');
    finish(&mut app).await;
    assert!(
        matches!(&app.notes.page, Page::Edit{text,original,..} if text.matches("my unsaved draft") && original.is_empty())
    );
    assert!(app.notes.status.contains("changed"));
    assert_eq!(app.remote.read_note(&note.id).await.unwrap(), "newer body");
}

#[tokio::test]
async fn readonly_source_cannot_be_edited_but_its_duplicate_is_selected_and_independent() {
    let (_home, mut app) = app();
    let source = app.remote.seed_readonly_note("shared", "unchanged");
    enter(&mut app).await;
    press(&mut app, K::Char('e'));
    assert!(matches!(app.notes.page, Page::List) && app.notes.request.is_none());
    assert!(app.notes.status.contains("Read-only"));
    press(&mut app, K::Enter);
    finish(&mut app).await;
    press(&mut app, K::Char('e'));
    assert_eq!(reader(&app), "unchanged");
    press(&mut app, K::Char('D'));
    finish(&mut app).await;
    let copy = app.notes.selected().unwrap().clone();
    assert_ne!(copy.id, source.id);
    assert_eq!(copy.title, source.title);
    assert_eq!(app.notes.rows.len(), 2);
    press(&mut app, K::Char('e'));
    finish(&mut app).await;
    press(&mut app, K::Char('A'));
    app.notes.paste(" copy");
    ctrl(&mut app, 's');
    finish(&mut app).await;
    assert_eq!(
        app.remote.read_note(&copy.id).await.unwrap(),
        "unchanged copy"
    );
    assert_eq!(app.remote.read_note(&source.id).await.unwrap(), "unchanged");
    no_drive_actions(&app);
}

#[tokio::test]
async fn switching_away_during_open_ignores_its_reply_on_return() {
    let (_home, mut app) = app();
    let note = app.remote.seed_readonly_note("old", "late body");
    enter(&mut app).await;
    press(&mut app, K::Enter);
    let pending = app.notes.generation;
    assert!(app.notes.request.is_some());
    press(&mut app, K::Char('1'));
    assert!(app.tab == Tab::Files);
    enter(&mut app).await;
    app.tx
        .send(Message::Notes(
            pending,
            Ok(Reply::Open(note, "late body".into(), false, "Remote only")),
        ))
        .unwrap();
    app.messages();
    assert!(matches!(app.notes.page, Page::List));
    assert!(!screen(&mut app, 90).contains("late body"));
}

#[tokio::test]
async fn half_page_moves_in_the_list_and_reader_without_drive_actions() {
    let (home, mut app) = app();
    let body = (0..60)
        .map(|i| format!("row-{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    for i in 0..25 {
        app.remote.seed_readonly_note(&format!("Note {i}"), &body);
    }
    enter(&mut app).await;
    screen(&mut app, 90);
    let half = usize::from((app.hit.rows.height / 2).max(1));
    ctrl(&mut app, 'd');
    assert_eq!(app.notes.cursor, half);
    ctrl(&mut app, 'u');
    assert_eq!(app.notes.cursor, 0);
    for c in ['u', 'f', 'v', 'o', 'p'] {
        press(&mut app, K::Char(c));
    }
    tokio::task::yield_now().await;
    app.messages();
    assert!(app.notes.request.is_none());
    assert_eq!(*app.remote.0.lock().unwrap(), ["list_notes"]);
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    press(&mut app, K::Enter);
    finish(&mut app).await;
    assert!(screen(&mut app, 90).contains("row-00"));
    let half = usize::from((app.hit.rows.height / 2).max(1));
    ctrl(&mut app, 'd');
    assert!(matches!(app.notes.page, Page::Read{top,..} if top == half));
    assert!(!screen(&mut app, 90).contains("row-00"));
    ctrl(&mut app, 'u');
    assert!(screen(&mut app, 90).contains("row-00"));
    assert_eq!(*app.remote.0.lock().unwrap(), ["list_notes", "read_note"]);
    no_drive_actions(&app);
}

#[tokio::test]
async fn local_download_preserves_bytes_and_rechecks_only_existing_copies_on_tab_entry() {
    let (home, mut app) = app();
    app.remote
        .seed_readonly_note("remote only", "never fetched");
    let body = "é\r\nline\twith tab\n";
    let note = app.remote.seed_readonly_note("my note", body);
    let path = home
        .path()
        .join("Filen Notes")
        .join(format!("{}.txt", note.id));
    enter(&mut app).await;
    assert!(!path.parent().unwrap().exists());
    press(&mut app, K::Char('d'));
    finish(&mut app).await;
    assert_eq!(fs::read(&path).unwrap(), body.as_bytes());
    assert_eq!(app.notes.marks.get(&note.id), Some(&MATCH));
    for expected in [MATCH, LOCAL_DIFFERS] {
        if expected == LOCAL_DIFFERS {
            fs::write(&path, b"my local edit").unwrap();
        }
        press(&mut app, K::Char('1'));
        app.remote.0.lock().unwrap().clear();
        enter(&mut app).await;
        assert_eq!(app.notes.marks.get(&note.id), Some(&expected));
        assert_eq!(*app.remote.0.lock().unwrap(), ["list_notes", "read_note"]);
        assert!(screen(&mut app, 90).contains(expected));
    }
    press(&mut app, K::Char('d'));
    finish(&mut app).await;
    assert_eq!(fs::read(&path).unwrap(), b"my local edit");
    assert_eq!(app.notes.marks.get(&note.id), Some(&LOCAL_DIFFERS));
    assert_eq!(app.remote.read_note(&note.id).await.unwrap(), body);
    no_drive_actions(&app);
}
