use super::*;
use crate::browser_tests::{app, press, screen};

async fn listed(app: &mut App, dir: Direction) {
    app.shares.get(dir).request.take().unwrap().await.unwrap();
    app.messages();
    assert!(app.shares.get(dir).error.is_none());
}

#[tokio::test]
async fn browsing_uses_the_share_handle_and_preserves_each_tab() {
    let (_home, mut app) = app();
    let mut first = app.remote.root();
    first.id = "personal1".into();
    let mut second = first.clone();
    second.id = "personal2".into();
    second.name = "Personal folder".into();
    first.name = "First folder".into();
    app.browser
        .install(crate::browser::prepare(vec![first, second]).unwrap());
    press(&mut app, KeyCode::Down);
    for (key, dir, peer) in [
        ('3', Direction::Incoming, "owner2@example.test"),
        ('4', Direction::Outgoing, "recipient2@example.test"),
    ] {
        press(&mut app, KeyCode::Char(key));
        listed(&mut app, dir).await;
        press(&mut app, KeyCode::Down);
        for _ in 0..2 {
            press(&mut app, KeyCode::Enter);
            listed(&mut app, dir).await;
        }
        let view = screen(&mut app, 90);
        assert!(
            view.contains("/ Album / Archive /")
                && view.contains(peer)
                && view.contains("› \u{f15b} Photo"),
            "{view}"
        );
        press(&mut app, KeyCode::Enter);
        assert!(screen(&mut app, 60).contains("File · 123 B"));
        press(&mut app, KeyCode::Esc);
        for code in ['u', 'd', 'v', 'p', 'o', 'O', 'x', 'R'] {
            press(&mut app, KeyCode::Char(code));
        }
        assert!(
            app.work.dialog.is_none()
                && app.work.file_manager.is_none()
                && app.work.queue.rows().is_empty()
        );
        press(&mut app, KeyCode::Left);
        listed(&mut app, dir).await;
        press(&mut app, KeyCode::Backspace);
        listed(&mut app, dir).await;
        let view = app.shares.get(dir);
        assert_eq!(view.rows[view.cursor].email, peer); // both album rows have the same UUID and name
    }
    press(&mut app, KeyCode::Char('1'));
    assert_eq!(app.browser.selected().unwrap().id, "personal2");
    press(&mut app, KeyCode::Tab);
    assert!(app.tab == Tab::Files && app.downloads_focus);
    press(&mut app, KeyCode::Tab);
    assert!(app.tab == Tab::Files && !app.downloads_focus);
    assert_eq!(
        *app.remote.0.lock().unwrap(),
        [
            "incoming shares",
            "share children",
            "share children",
            "share children",
            "incoming shares",
            "outgoing shares",
            "share children",
            "share children",
            "share children",
            "outgoing shares"
        ]
    );
}

#[tokio::test]
async fn slash_preserves_duplicate_shares_and_uses_the_chosen_peer() {
    let (_home, mut app) = app();
    for (key, d, peer) in [
        ('3', Direction::Incoming, "owner2@example.test"),
        ('4', Direction::Outgoing, "recipient2@example.test"),
    ] {
        press(&mut app, KeyCode::Char(key));
        listed(&mut app, d).await;
        app.remote.0.lock().unwrap().clear();
        press(&mut app, KeyCode::Char('/'));
        app.filter_paste("ALB");
        let frame = screen(&mut app, 90);
        assert!(frame.contains("2 matches") && frame.contains(peer));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.shares.get(d).cursor, 0);
        press(&mut app, KeyCode::Char('/'));
        app.filter_paste("alb");
        press(&mut app, KeyCode::Down);
        let browser = app.shares.get(d);
        let mut refreshed = browser.rows.clone();
        let mut new_peer = refreshed[0].clone();
        new_peer.peer_id = 99;
        new_peer.email = "another@example.test".into();
        refreshed.insert(0, new_peer);
        app.tx
            .send(Message::Shares(d, browser.generation, Ok(refreshed)))
            .unwrap();
        app.messages();
        assert!(app.remote.0.lock().unwrap().is_empty());
        press(&mut app, KeyCode::Enter);
        listed(&mut app, d).await;
        assert_eq!(app.shares.get(d).place.folder.as_ref().unwrap().email, peer);
        assert!(app.work.queue.rows().is_empty());
    }
}

#[tokio::test]
async fn half_page_moves_only_the_active_share_cursor() {
    use crate::browser_tests::ctrl;
    let (_home, mut app) = app();
    for (key, d) in [('3', Direction::Incoming), ('4', Direction::Outgoing)] {
        press(&mut app, KeyCode::Char(key));
        listed(&mut app, d).await;
        let view = app.shares.get(d);
        view.rows = vec![view.rows[0].clone(); 30];
        screen(&mut app, 90);
        ctrl(&mut app, 'd');
        let half = usize::from(app.hit.rows.height / 2);
        assert!(half > 1);
        assert_eq!(app.shares.get(d).cursor, half);
        ctrl(&mut app, 'u');
        assert_eq!(app.shares.get(d).cursor, 0);
    }
    assert!(app.work.queue.rows().is_empty());
}

#[tokio::test]
async fn both_share_tabs_are_discoverable_at_minimum_width() {
    let (_home, mut app) = app();
    for (key, title) in [('3', "Shared with me"), ('4', "Shared with others")] {
        press(&mut app, KeyCode::Char(key));
        let view = screen(&mut app, 25);
        let header = view.lines().next().unwrap();
        for label in ["1 F", "2 N", "3 In", "4 Out"] {
            assert!(header.contains(label), "{header}");
        }
        assert!(view.contains(title), "{view}");
    }
}

#[tokio::test]
async fn rendered_tab_labels_are_mouse_targets_after_resize() {
    let (_home, mut app) = app();
    for width in [25, 29, 30, 35, 40, 43, 44, 45, 53, 54, 72, 80, 81, 120] {
        let frame = screen(&mut app, width);
        let header = frame.lines().next().unwrap();
        assert!(
            !header.contains("Downloads") && !header.contains('5'),
            "{header}"
        );
        if width >= 30 {
            assert!(
                header.contains("1 Files") && header.contains("2 Notes"),
                "{header}"
            );
        }
        if width >= 81 {
            assert!(
                header.contains("3 Shared with me") && header.contains("4 Shared with others"),
                "{header}"
            );
        }
        let mut previous = None;
        for (digit, tab) in [
            ('1', Tab::Files),
            ('2', Tab::Notes),
            ('3', Tab::Shares(Direction::Incoming)),
            ('4', Tab::Shares(Direction::Outgoing)),
        ] {
            let x = header.chars().position(|c| c == digit).unwrap() as u16;
            assert!(previous.is_none_or(|last| x > last));
            previous = Some(x);
            assert!(app.hit.tab_at(x, 0) == Some(tab));
            assert!(app.hit.tab_at(x, 1).is_none());
        }
    }
}

#[tokio::test]
async fn late_replies_never_change_the_current_folder_or_other_tabs() {
    let (_home, mut app) = app();
    let d = Direction::Incoming;
    press(&mut app, KeyCode::Char('3'));
    listed(&mut app, d).await;
    let root = app.shares.get(d).generation;
    press(&mut app, KeyCode::Enter);
    let child = app.shares.get(d).generation;
    press(&mut app, KeyCode::Backspace);
    listed(&mut app, d).await;
    for old in [root, child] {
        app.tx.send(Message::Shares(d, old, Ok(vec![]))).unwrap();
    }
    app.messages();
    assert!(screen(&mut app, 90).contains("› \u{f07b} Album/"));
    let generation = app.shares.get(d).generation;
    press(&mut app, KeyCode::Char('4'));
    listed(&mut app, Direction::Outgoing).await;
    app.tx
        .send(Message::Shares(
            d,
            generation,
            Err(anyhow::anyhow!("late error")),
        ))
        .unwrap();
    app.messages();
    assert!(app.shares.get(d).error.is_none());
    let view = screen(&mut app, 90);
    assert!(view.contains("Recipient") && !view.contains("late error"));
    let current = app.shares.get(Direction::Outgoing).generation;
    app.tx
        .send(Message::Shares(
            Direction::Outgoing,
            current,
            Err(anyhow::anyhow!("revoked")),
        ))
        .unwrap();
    app.messages();
    let view = screen(&mut app, 90);
    assert!(view.contains("revoked") && !view.contains("Album/"));
    press(&mut app, KeyCode::Char('r'));
    listed(&mut app, Direction::Outgoing).await;
    assert!(screen(&mut app, 90).contains("› \u{f07b} Album/"));
}
