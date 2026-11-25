use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const MAX_CHOOSER: u64 = 1024 * 1024;

/// Reveal an existing local entry. The caller suspends its TUI and restores it on all exits.
/// Yazi inherits the terminal; the desktop fallback receives only a directory and no terminal I/O.
/// Both launchers take paths, so a concurrent rename after the metadata check is possible.
pub fn reveal_local(path: &Path) -> io::Result<()> {
    if let Some(mut child) = run_reveal(path, Command::new("yazi"), Command::new("xdg-open"))? {
        // Some desktop managers live until their window closes; give the TUI back immediately.
        std::thread::spawn(move || child.wait());
    }
    Ok(())
}

fn run_reveal(path: &Path, mut yazi: Command, mut desktop: Command) -> io::Result<Option<Child>> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    if !path.is_absolute()
        || path
            .as_os_str()
            .as_bytes()
            .split(|&b| b == b'/')
            .any(|c| c == b".." || c == b".")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reveal requires an absolute local path without traversal",
        ));
    }
    // O_PATH fetches metadata only: no content reads, device activation, or FIFO waits.
    let fd = openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|e| match e {
        rustix::io::Errno::NOENT => {
            io::Error::new(io::ErrorKind::NotFound, "local item does not exist")
        }
        rustix::io::Errno::LOOP => io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot reveal through a symlink",
        ),
        e => io::Error::other(format!("cannot inspect local item: {e}")),
    })?;
    let meta = fs::File::from(fd).metadata()?;
    let folder = if meta.is_dir() {
        path
    } else if meta.is_file() {
        path.parent().expect("absolute regular file has a parent")
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only regular files and directories can be revealed",
        ));
    };
    match yazi.arg("--").arg(path).status() {
        Ok(s) if s.success() => return Ok(None),
        Ok(s) => return Err(io::Error::other(format!("Yazi exited with {s}"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(io::Error::other(format!("could not start Yazi: {e}"))),
    }
    // A trailing slash requires a directory even if the name was replaced with a regular file.
    desktop
        .arg(folder.join(""))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(Some)
        .map_err(|e| io::Error::other(format!("Yazi unavailable; could not start xdg-open: {e}")))
}

/// Run in the foreground **after** the caller suspends its TUI. Empty means cancelled.
/// The caller must restore its TUI even if launching Yazi fails.
pub fn pick_yazi(start: &Path) -> io::Result<Vec<PathBuf>> {
    run_picker(start, Command::new("yazi"))
}

fn run_picker(start: &Path, mut cmd: Command) -> io::Result<Vec<PathBuf>> {
    // A private directory also handles chooser implementations that replace the output file.
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let chooser = std::path::absolute(dir.path().join("selection"))?;
    let status = cmd
        .arg("--chooser-file")
        .arg(&chooser)
        .arg("--")
        .arg(std::path::absolute(start)?)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("Yazi exited with {status}")));
    }
    let file = match super::open_local(&chooser) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(MAX_CHOOSER + 1).read_to_end(&mut bytes)?;
    parse_selection(&bytes)
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn parse_selection(bytes: &[u8]) -> io::Result<Vec<PathBuf>> {
    if bytes.len() as u64 > MAX_CHOOSER {
        return Err(invalid("Yazi selection exceeds 1 MiB"));
    }
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    let mut lines = bytes.split(|&c| c == b'\n').peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() && lines.peek().is_none() && !paths.is_empty() {
            break; // Optional trailing terminator, already checked below.
        }
        let path = Path::new(OsStr::from_bytes(line));
        if !path.is_absolute() || line.contains(&0) {
            return Err(invalid("Yazi returned a nonlocal or ambiguous path"));
        }
        if lines.peek().is_some() {
            // If this LF belonged to a name, the next absolute line's '/' would
            // traverse a directory named `line + LF` (or this is a final LF).
            // Reject even if both separated paths also exist; never guess intent.
            let mut with_lf = path.as_os_str().to_owned();
            with_lf.push("\n");
            match fs::symlink_metadata(with_lf) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Ok(_) => return Err(invalid("ambiguous newline in Yazi selection")),
                Err(e) => return Err(e),
            }
        }
        // Keep bytes (including whitespace/non-UTF-8) and never expand shell syntax.
        fs::symlink_metadata(path)?;
        paths.push(path.to_owned());
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    // The shell is only a fake executable in tests; its script never evaluates path bytes.
    fn recorder(log: &Path, exit: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.env("LOG", log).env("RESULT", exit).args([
            "-c",
            r#"printf '%s\0' "$@" > "$LOG"; exit "$RESULT""#,
            "fake-launcher",
        ]);
        cmd
    }

    #[test]
    fn reveal_passes_exact_file_or_folder_without_chooser_and_fallback_only_gets_directory() {
        let d = tempfile::tempdir().unwrap();
        let folder = d.path().join("--one dir; $(false)");
        fs::create_dir(&folder).unwrap();
        let file = folder.join(OsStr::from_bytes(b"one file\n'\xff'"));
        File::create(&file).unwrap();
        let log = d.path().join("argv");
        let absent = d.path().join("absent-launcher");
        for target in [&file, &folder] {
            run_reveal(target, recorder(&log, "0"), Command::new(&absent)).unwrap();
            assert_eq!(
                fs::read(&log).unwrap(),
                [b"--\0", target.as_os_str().as_bytes(), b"\0"].concat()
            );
            let mut desktop = run_reveal(target, Command::new(&absent), recorder(&log, "0"))
                .unwrap()
                .unwrap();
            assert!(desktop.wait().unwrap().success());
            assert_eq!(
                fs::read(&log).unwrap(),
                [folder.as_os_str().as_bytes(), b"/\0"].concat()
            );
        }
        let err = run_reveal(&file, recorder(&log, "1"), recorder(&log, "0")).unwrap_err();
        assert!(err.to_string().contains("Yazi exited")); // nonzero is not a missing executable
        let err = run_reveal(&file, Command::new(&absent), Command::new(&absent)).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
        assert!(err.to_string().contains("xdg-open"));
    }

    #[test]
    fn reveal_refuses_missing_unsafe_or_special_items_before_any_launcher() {
        use rustix::fs::{CWD, Mode, mkfifoat};
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("argv");
        let reveal =
            |p: &Path| run_reveal(p, recorder(&log, "0"), recorder(&log, "0")).unwrap_err();
        let file = d.path().join("file");
        assert_eq!(reveal(&file).kind(), io::ErrorKind::NotFound);
        assert!(!file.exists());
        File::create(&file).unwrap();
        let symlink = d.path().join("link");
        let via = d.path().join("via");
        std::os::unix::fs::symlink(&file, &symlink).unwrap();
        std::os::unix::fs::symlink(d.path(), &via).unwrap();
        let fifo = d.path().join("pipe");
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        for p in [
            Path::new("relative"),
            &d.path().join("absent/../file"),
            &symlink,
            &via.join("file"),
            &fifo,
        ] {
            assert_eq!(reveal(p).kind(), io::ErrorKind::InvalidInput);
        }
        assert!(!log.exists());
    }

    #[test]
    fn multiselect_keeps_literal_bytes_and_accepts_cancellation() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("-- file; $(id) ");
        let b = d.path().join(OsStr::from_bytes(b"\xff\r"));
        File::create(&a).unwrap();
        File::create(&b).unwrap();
        let mut selection = [a.as_os_str().as_bytes(), b.as_os_str().as_bytes()].join(&b'\n');
        for _ in 0..2 {
            assert_eq!(parse_selection(&selection).unwrap(), [a.clone(), b.clone()]);
            selection.push(b'\n');
        }
        assert!(parse_selection(b"").unwrap().is_empty());
        assert!(parse_selection(b"relative\nname").is_err());
        assert!(parse_selection(&vec![b'A'; MAX_CHOOSER as usize + 1]).is_err());
    }

    #[test]
    fn fake_picker_receives_separate_args_and_private_chooser_is_removed() {
        let d = tempfile::tempdir().unwrap();
        let start = d.path().join("a dir; not shell");
        fs::create_dir(&start).unwrap();
        let a = start.join("a");
        let b = start.join("b");
        File::create(&a).unwrap();
        File::create(&b).unwrap();
        let log = d.path().join("chooser-path");
        let mut fake = Command::new("sh");
        fake.env("LOG", &log).env("START", &start).args(["-c", r#"
            [ "$#" = 4 ] && [ "$1" = --chooser-file ] && [ "$3" = -- ] && [ "$4" = "$START" ] || exit 1
            [ "$(stat -c '%a' "${2%/*}")" = 700 ] || exit 2
            printf %s "$2" > "$LOG"
            printf '%s\n%s' "$4/a" "$4/b" > "$2"
        "#, "mock-yazi"]);
        assert_eq!(run_picker(&start, fake).unwrap(), [a, b]);
        assert!(!Path::new(&fs::read_to_string(log).unwrap()).exists());
        assert!(run_picker(&start, Command::new("true")).unwrap().is_empty());
        assert!(run_picker(&start, Command::new("false")).is_err());
    }

    #[test]
    fn newline_does_not_turn_one_selection_into_two() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("file");
        let b = d.path().join("other");
        let bytes = [a.as_os_str().as_bytes(), b.as_os_str().as_bytes()].join(&b'\n');
        File::create(&a).unwrap();
        File::create(&b).unwrap();
        let ambiguous = Path::new(OsStr::from_bytes(&bytes));
        fs::create_dir_all(ambiguous.parent().unwrap()).unwrap();
        File::create(ambiguous).unwrap();
        assert!(parse_selection(&bytes).is_err());
        let mut suffix = a.as_os_str().as_bytes().to_vec();
        suffix.push(b'\n');
        assert!(parse_selection(&suffix).is_err());
    }
}
