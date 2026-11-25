use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_CHOOSER: u64 = 1024 * 1024;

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
