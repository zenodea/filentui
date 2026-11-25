use super::*;
use std::fs;

fn have(program: &str, flag: &str) -> bool {
    Command::new(program)
        .arg(flag)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn image() -> PreviewImage {
    PreviewImage {
        width: 320,
        height: 160,
        generation: 1,
        encoded: "A".repeat(4096 + 16),
    }
}

#[test]
fn known_direct_terminals_only() {
    for term in ["xterm-kitty", "xterm-ghostty", "xterm-rex"] {
        assert!(known_terminal(true, term, false));
        assert!(!known_terminal(false, term, false));
        assert!(!known_terminal(true, term, true));
    }
    for term in ["", "tmux-256color", "screen", "dumb", "xterm-256color"] {
        assert!(!known_terminal(true, term, false));
    }
}

#[test]
fn placement_never_crosses_the_given_pane() {
    for (w, h) in [(1, 640), (640, 1), (640, 640)] {
        let mut i = image();
        (i.width, i.height) = (w, h);
        for (cols, rows) in [(1, 1), (1, 8), (10, 1), (35, 19)] {
            let pane = Rect::new(51, 4, cols, rows);
            let d = placement(&i, pane, 0.5);
            assert!(!d.is_empty() && pane.intersection(d) == d);
        }
    }
}

#[test]
fn byte_stream_uses_quiet_chunks_scoped_delete_and_restores_cursor() {
    let mut display = KittyDisplay {
        id: 1234,
        last: None,
        supported: true,
    };
    let mut out = Vec::new();
    let image = image();
    let area = Rect::new(50, 4, 1, 1);
    display.draw(&mut out, &image, area).unwrap();
    let text = std::str::from_utf8(&out).unwrap();
    assert!(text.starts_with("\x1b7\x1b[5;51H\x1b_Ga=T,f=100,t=d,i=1234,C=1,c=1,r=1,q=2,m=1;"));
    assert!(text.contains("\x1b\\\x1b_Gq=2,m=0;"));
    assert!(text.ends_with("\x1b\\\x1b8"));
    out.clear();
    display.draw(&mut out, &image, area).unwrap();
    assert!(out.is_empty());
    display.draw(&mut out, &image, Rect::default()).unwrap();
    assert_eq!(out, b"\x1b_Ga=d,d=I,i=1234,q=2\x1b\\");
    out.clear();
    display.clear(&mut out).unwrap();
    assert!(out.is_empty());
}

#[test]
fn invalidation_drops_completed_and_pending_work() {
    let worker = PreviewWorker::new();
    let dir = tempfile::tempdir().unwrap();
    let request = dir.path().join("unknown.txt");
    worker.request(Some(request.clone()));
    let start = Instant::now();
    while worker.shared.0.lock().unwrap().ready.is_none() {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(5));
    }
    worker.request(None);
    assert!(worker.poll().is_none());
    worker.request(Some(request));
    worker.request(None);
    thread::sleep(Duration::from_millis(40));
    assert!(worker.poll().is_none());
}

#[test]
fn oversized_and_special_inputs_are_rejected_before_decoding() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("large.png");
    File::create(&file).unwrap().set_len(MAX_INPUT + 1).unwrap();
    assert!(
        render(&file, 1, || false)
            .unwrap_err()
            .to_string()
            .contains("64 MiB")
    );
    let folder = dir.path().join("folder.pdf");
    fs::create_dir(&folder).unwrap();
    assert!(render(&folder, 1, || false).is_err());
    assert!(open_external(&folder).is_err());
    let link = dir.path().join("redirected");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    assert!(open_local(&link.join("large.png")).is_err());
    assert!(!is_previewable(Path::new("archive.svg")));
}

#[test]
fn both_actions_reject_a_substituted_symlink_or_fifo_without_waiting_for_a_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("verified.png");
    let original = dir.path().join("moved.png");
    fs::write(&path, b"fixture").unwrap();
    fs::rename(&path, &original).unwrap();
    std::os::unix::fs::symlink(&original, &path).unwrap();
    assert_eq!(
        open_local(&path).unwrap_err().raw_os_error(),
        Some(libc::ELOOP)
    );
    assert!(render(&path, 1, || false).is_err());
    assert!(open_external(&path).is_err());

    fs::remove_file(&path).unwrap();
    use rustix::fs::{CWD, Mode, mkfifoat};
    mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let rejected = open_local(&path).is_err()
            && render(&path, 1, || false).is_err()
            && open_external(&path).is_err();
        let _ = tx.send(rejected);
    });
    assert!(
        rx.recv_timeout(Duration::from_secs(2))
            .expect("blocked on a FIFO")
    );
}

#[test]
fn raster_pipeline_resizes_synthetic_bmp_if_magick_is_available() {
    if !have("magick", "-version") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("-weird:'[3]'.BMP");
    let (width, height) = (1024_u32, 32_u32);
    let pixels = width * height * 3;
    let mut bmp = Vec::from(&b"BM"[..]);
    for n in [54 + pixels, 0, 54, 40, width, height] {
        bmp.extend(n.to_le_bytes());
    }
    bmp.extend([1, 0, 24, 0]);
    bmp.resize((54 + pixels) as usize, 0);
    fs::write(&file, bmp).unwrap();
    let i = render(&file, 1, || false).unwrap();
    assert_eq!((i.width, i.height), (EDGE, 20));
}

#[test]
fn pdf_pipeline_renders_only_first_synthetic_page_if_poppler_is_available() {
    if !have("pdftoppm", "-v") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fixture.pdf");
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for object in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Resources << >> >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 100] /Resources << >> >>",
    ] {
        offsets.push(pdf.len());
        pdf += &format!("{} 0 obj\n{object}\nendobj\n", offsets.len());
    }
    let xref = pdf.len();
    pdf += "xref\n0 5\n0000000000 65535 f \n";
    for offset in offsets {
        pdf += &format!("{offset:010} 00000 n \n");
    }
    pdf += &format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n");
    fs::write(&file, pdf).unwrap();
    let i = render(&file, 1, || false).unwrap();
    assert_eq!((i.width, i.height), (EDGE, EDGE / 2));
    let bytes = STANDARD.decode(i.encoded).unwrap();
    assert_eq!(
        bytes
            .windows(8)
            .filter(|w| *w == b"\x89PNG\r\n\x1a\n")
            .count(),
        1
    );
}
