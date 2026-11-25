use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

/// Blocking: call from `spawn_blocking`, and only for an explicit copy action.
/// The app uses only a pipe; stock wl-copy can spool stdin internally.
pub(super) fn copy(text: &str) -> io::Result<()> {
    let present = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    copy_with(
        text,
        present("WAYLAND_DISPLAY") || present("WAYLAND_SOCKET"),
        present("DISPLAY"),
        Path::new(""), // use PATH in production; tests supply an absolute fixture directory
        Duration::from_secs(5),
    )
}

fn copy_with(
    text: &str,
    wayland: bool,
    x11: bool,
    bin: &Path,
    timeout: Duration,
) -> io::Result<()> {
    let (helpers, install): (&[(&str, &[&str])], _) = if wayland {
        (
            &[("wl-copy", &["--type", "text/plain;charset=utf-8"])],
            "install wl-clipboard (wl-copy)",
        )
    } else if x11 {
        (
            &[
                ("xclip", &["-selection", "clipboard", "-in"]),
                (
                    "xsel",
                    &["--clipboard", "--input", "--logfile", "/dev/null"],
                ),
            ],
            "install xclip or xsel",
        )
    } else {
        return Err(io::Error::new(
            ErrorKind::NotConnected,
            "Clipboard unavailable: run in a Wayland or X11 desktop session",
        ));
    };

    for &(name, args) in helpers {
        let mut child = match Command::new(bin.join(name))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("Cannot start {name}: {e}"),
                ));
            }
        };
        return match send(&mut child, text.as_bytes(), Instant::now() + timeout) {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(io::Error::other(format!(
                "{name} exited with {status}; check the desktop clipboard"
            ))),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(io::Error::new(
                    e.kind(),
                    format!("{name}: {e}; check the desktop clipboard and retry"),
                ))
            }
        };
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        format!("Clipboard unavailable: {install}"),
    ))
}

fn send(child: &mut Child, mut body: &[u8], deadline: Instant) -> io::Result<ExitStatus> {
    // A helper can wedge *before* reading stdin; a timeout on wait alone isn't enough.
    let mut stdin = child.stdin.take().expect("piped stdin");
    fcntl_setfl(&stdin, fcntl_getfl(&stdin)? | OFlags::NONBLOCK)?;
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| io::Error::new(ErrorKind::TimedOut, "clipboard helper timed out"))
    };
    let pause = Duration::from_millis(2);
    while !body.is_empty() {
        let left = remaining()?;
        match stdin.write(body) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => body = &body[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(left.min(pause)),
            Err(e) => return Err(e),
        }
    }
    drop(stdin); // EOF, including for an empty note
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(remaining()?.min(pause));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn fake(dir: &Path, name: &str, script: &str) {
        let path = dir.join(name);
        fs::write(path.with_extension("sh"), script).unwrap();
        if !path.is_symlink() {
            symlink(
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/run-fixture.sh"),
                path,
            )
            .unwrap();
        }
    }

    // Capture only fake data. The /proc checks verify both output streams are discarded.
    const RECORD: &str = r#"test /proc/self/fd/1 -ef /dev/null
        test /proc/self/fd/2 -ef /dev/null
        printf '%s\n' "$@" > "$0.args"
        /bin/cat > "$0.body""#;
    const TIMEOUT: Duration = Duration::from_secs(2);

    #[test]
    fn wayland_wins_and_only_stdin_contains_the_exact_body() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path();
        fake(bin, "wl-copy", RECORD);
        fake(bin, "xclip", "exit 1");
        for text in ["", "--literal '$(false)'  \n🎵\r\n\n", "no final newline"] {
            copy_with(text, true, true, bin, TIMEOUT).unwrap();
            assert_eq!(fs::read(bin.join("wl-copy.body")).unwrap(), text.as_bytes());
            assert_eq!(
                fs::read(bin.join("wl-copy.args")).unwrap(),
                b"--type\ntext/plain;charset=utf-8\n"
            );
        }
    }

    #[test]
    fn x11_uses_clipboard_not_primary_and_falls_back_when_xclip_is_missing() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path();
        fake(bin, "xsel", RECORD);
        fake(bin, "xclip", RECORD);
        for (name, args) in [
            ("xclip", "-selection\nclipboard\n-in\n"),
            ("xsel", "--clipboard\n--input\n--logfile\n/dev/null\n"),
        ] {
            copy_with("a\nb", false, true, bin, TIMEOUT).unwrap();
            assert_eq!(fs::read(bin.join(format!("{name}.body"))).unwrap(), b"a\nb");
            assert_eq!(
                fs::read_to_string(bin.join(format!("{name}.args"))).unwrap(),
                args
            );
            fs::remove_file(bin.join(name)).unwrap();
        }
    }

    #[test]
    fn unavailable_and_failing_helpers_give_actionable_errors_without_note_text() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path();
        for (wayland, x11, hint) in [
            (false, false, "desktop session"),
            (true, false, "wl-clipboard"),
            (false, true, "xclip or xsel"),
        ] {
            let e = copy_with("secret", wayland, x11, bin, TIMEOUT).unwrap_err();
            assert!(e.to_string().contains(hint));
        }
        fake(bin, "wl-copy", "/bin/cat >&2; exit 23");
        let e = copy_with("secret", true, false, bin, TIMEOUT)
            .unwrap_err()
            .to_string();
        assert!(e.contains("wl-copy") && e.contains("23") && !e.contains("secret"));
    }

    #[test]
    fn deadline_covers_a_full_pipe_and_a_helper_that_wedges_after_eof() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path();
        let large = "a".repeat(2 * 1024 * 1024);
        for (script, text) in [
            ("exec /bin/sleep 8", large.as_str()),
            ("/bin/cat >/dev/null; exec /bin/sleep 8", "short"),
        ] {
            fake(bin, "wl-copy", script);
            let start = Instant::now();
            let e = copy_with(text, true, false, bin, Duration::from_millis(100)).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::TimedOut);
            assert!(start.elapsed() < Duration::from_secs(4));
        }
    }
}
