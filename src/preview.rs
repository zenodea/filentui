//! Local previews only. The worker never reads/writes the terminal; the UI owns graphics.
mod picker;
#[cfg(test)]
mod tests;
pub use picker::{pick_yazi, reveal_local};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ratatui::layout::Rect;
use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{self, IsTerminal, Read, Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const EDGE: u32 = 640;
const MAX_INPUT: u64 = 64 << 20;
const MAX_PNG: u64 = 2 << 20;
const DEADLINE: Duration = Duration::from_secs(8);

fn format(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some("pdf"),
        "jpg" | "jpeg" => Some("jpeg"),
        "png" => Some("png"),
        "gif" => Some("gif"),
        "webp" => Some("webp"),
        "bmp" => Some("bmp"),
        _ => None,
    }
}

pub fn is_previewable(path: &Path) -> bool {
    format(path).is_some()
}

fn open_local(path: &Path) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    // Don't follow a symlink substituted since the UI's last verification.
    let file: File = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?
    .into();
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular local file"));
    }
    Ok(file)
}

/// Success means xdg-open started, not that the desktop viewer finished.
/// Viewers reopen filenames, so this cannot pin the contents against later local edits.
pub fn open_external(path: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    open_local(&path)?;
    let mut child = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    thread::spawn(move || child.wait());
    Ok(())
}

#[derive(Debug)]
pub struct PreviewImage {
    width: u32,
    height: u32,
    encoded: String,
    generation: u64,
}

type ResultImage = Result<PreviewImage, String>;

#[derive(Default)]
struct Work {
    generation: u64,
    pending: Option<PathBuf>,
    ready: Option<ResultImage>,
    stopping: bool,
}

/// Single worker, one pending selection and one result. No backlog while navigating.
pub struct PreviewWorker {
    shared: Arc<(Mutex<Work>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
}

impl PreviewWorker {
    pub fn new() -> Self {
        let shared = Arc::new((Mutex::new(Work::default()), Condvar::new()));
        let worker = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            let (lock, wake) = &*worker;
            loop {
                let mut work = wake
                    .wait_while(lock.lock().unwrap(), |w| w.pending.is_none() && !w.stopping)
                    .unwrap();
                if work.stopping {
                    break;
                }
                let path = work.pending.take().unwrap();
                let generation = work.generation;
                drop(work);
                let result = render(&path, generation, || {
                    lock.lock().unwrap().generation != generation
                });
                let mut work = lock.lock().unwrap();
                if generation == work.generation {
                    work.ready = Some(result.map_err(|e| e.to_string()));
                }
            }
        });
        Self {
            shared,
            thread: Some(thread),
        }
    }

    /// Invalidates *both* pending and completed work. The caller also drops its old image.
    pub fn request(&self, path: Option<PathBuf>) {
        let (lock, wake) = &*self.shared;
        let mut work = lock.lock().unwrap();
        work.generation = work.generation.wrapping_add(1);
        work.pending = path;
        work.ready = None;
        wake.notify_one();
    }

    pub fn poll(&self) -> Option<ResultImage> {
        self.shared.0.lock().unwrap().ready.take()
    }
}

impl Drop for PreviewWorker {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        {
            let mut work = lock.lock().unwrap();
            work.generation = work.generation.wrapping_add(1);
            work.stopping = true;
            wake.notify_one();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join(); // Reap an in-flight converter before the application exits.
        }
    }
}

fn render(path: &Path, generation: u64, cancelled: impl Fn() -> bool) -> io::Result<PreviewImage> {
    let fmt = format(path).ok_or_else(|| io::Error::other("no image preview for this format"))?;
    let input = open_local(path)?;
    if input.metadata()?.len() > MAX_INPUT {
        return Err(io::Error::other(
            "preview requires a regular file of at most 64 MiB",
        ));
    }
    let mut out = tempfile::tempfile()?;
    let mut cmd;
    let tool;
    if fmt == "pdf" {
        tool = "pdftoppm";
        cmd = Command::new(tool);
        cmd.args([
            "-f",
            "1",
            "-l",
            "1",
            "-singlefile",
            "-scale-to",
            &EDGE.to_string(),
            "-png",
            "-",
        ]);
    } else {
        tool = "magick";
        cmd = Command::new(tool);
        // Force a raster decoder; don't dispatch on file contents, names, URLs or shell syntax.
        cmd.env("MAGICK_OCL_DEVICE", "OFF").args([
            "-limit",
            "thread",
            "1",
            "-limit",
            "memory",
            "128MiB",
            "-limit",
            "map",
            "0",
            "-limit",
            "disk",
            "0",
            &format!("{fmt}:-[0]"),
            "-auto-orient",
            "-thumbnail",
            &format!("{EDGE}x{EDGE}>"),
            "-strip",
            "-depth",
            "8",
            "PNG32:-",
        ]);
    }
    cmd.stdin(input)
        .stdout(out.try_clone()?)
        .stderr(Stdio::null());
    // SAFETY: child-only Linux resource limits; no allocation, locks, or shared state after fork.
    unsafe {
        cmd.pre_exec(|| {
            for (resource, cap) in [
                (libc::RLIMIT_CORE, 0),
                (libc::RLIMIT_AS, 768 << 20),
                (libc::RLIMIT_CPU, 5),
                (libc::RLIMIT_FSIZE, MAX_PNG as libc::rlim_t),
            ] {
                let mut limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::getrlimit(resource, &mut limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                limit.rlim_max = limit.rlim_max.min(cap);
                limit.rlim_cur = limit.rlim_cur.min(limit.rlim_max);
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("couldn't start {tool}: {e}")))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if !cancelled() && start.elapsed() < DEADLINE => {
                thread::sleep(Duration::from_millis(20))
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result
                    .err()
                    .unwrap_or_else(|| io::Error::other("preview cancelled or timed out")));
            }
        }
    };
    if !status.success() {
        return Err(io::Error::other(format!(
            "{tool} couldn't render this file within preview limits"
        )));
    }
    out.rewind()?;
    let mut png = Vec::new();
    out.take(MAX_PNG + 1).read_to_end(&mut png)?;
    if png.len() as u64 > MAX_PNG
        || png.len() < 24
        || !png.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
    {
        return Err(io::Error::other("invalid preview output"));
    }
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    if !(1..=EDGE).contains(&width) || !(1..=EDGE).contains(&height) {
        return Err(io::Error::other("preview dimensions exceed limits"));
    }
    Ok(PreviewImage {
        width,
        height,
        encoded: STANDARD.encode(png),
        generation,
    })
}

/// Passive allowlist, never a query/reply exchange on the TUI's input stream.
pub fn kitty_supported() -> bool {
    use std::env;
    known_terminal(
        io::stdout().is_terminal(),
        &env::var("TERM").unwrap_or_default(),
        ["TMUX", "STY", "ZELLIJ"]
            .iter()
            .any(|k| env::var_os(k).is_some()),
    )
}

fn known_terminal(tty: bool, term: &str, multiplexed: bool) -> bool {
    tty && !multiplexed && matches!(term, "xterm-kitty" | "xterm-ghostty" | "xterm-rex")
}

/// Fit in cells (not pixels). On a terminal without pixel metrics use 1:2 cells.
fn placement(image: &PreviewImage, area: Rect, cell_aspect: f64) -> Rect {
    let aspect = f64::from(image.width) / f64::from(image.height) / cell_aspect;
    let w = (f64::from(area.height) * aspect)
        .round()
        .clamp(1.0, f64::from(area.width)) as u16;
    let h = (f64::from(w) / aspect)
        .round()
        .clamp(1.0, f64::from(area.height)) as u16;
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

pub struct KittyDisplay {
    id: u32,
    last: Option<(u64, Rect)>,
    supported: bool,
}

impl Default for KittyDisplay {
    fn default() -> Self {
        Self {
            id: (RandomState::new().hash_one(std::process::id()) as u32).max(1),
            last: None,
            supported: kitty_supported(),
        }
    }
}

impl KittyDisplay {
    /// Call after Ratatui draws, passing only the unobscured *inner* preview rectangle.
    /// The same image and rectangle need no retransmission on normal UI ticks.
    pub fn draw(
        &mut self,
        out: &mut impl Write,
        image: &PreviewImage,
        area: Rect,
    ) -> io::Result<()> {
        if !self.supported || area.is_empty() {
            return self.clear(out);
        }
        let aspect = crossterm::terminal::window_size()
            .ok()
            .filter(|s| s.columns > 0 && s.rows > 0 && s.width > 0 && s.height > 0)
            .map_or(0.5, |s| {
                f64::from(s.width) * f64::from(s.rows)
                    / (f64::from(s.height) * f64::from(s.columns))
            });
        let dest = placement(image, area, aspect);
        if self.last == Some((image.generation, dest)) {
            return Ok(());
        }
        self.clear(out)?;
        self.last = Some((image.generation, dest));
        let result = send_image(out, self.id, image, dest);
        if result.is_err() {
            // Terminate a partially written APC, restore cursor, then delete only our image.
            let _ = out.write_all(b"\x1b\\\x1b8");
            let _ = self.clear(out);
        }
        result
    }

    /// Remove only our graphics. Call before overlays, resizing, suspension and exit.
    pub fn clear(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.last.is_some() {
            write!(out, "\x1b_Ga=d,d=I,i={},q=2\x1b\\", self.id)?;
            out.flush()?;
            self.last = None;
        }
        Ok(())
    }
}

fn send_image(out: &mut impl Write, id: u32, image: &PreviewImage, dest: Rect) -> io::Result<()> {
    let mut out = io::BufWriter::new(out);
    // C=1 forbids scrolling/cursor advance, q=2 suppresses all keyboard-stream replies.
    write!(
        out,
        "\x1b7\x1b[{};{}H",
        u32::from(dest.y) + 1,
        u32::from(dest.x) + 1
    )?;
    let mut chunks = image.encoded.as_bytes().chunks(4096).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        out.write_all(b"\x1b_G")?;
        if first {
            write!(
                out,
                "a=T,f=100,t=d,i={id},C=1,c={},r={},",
                dest.width, dest.height
            )?;
            first = false;
        }
        write!(out, "q=2,m={};", u8::from(chunks.peek().is_some()))?;
        out.write_all(chunk)?;
        out.write_all(b"\x1b\\")?;
    }
    out.write_all(b"\x1b8")?;
    out.flush()
}
