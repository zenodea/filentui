//! Only an empty opt-in marker lives in the state directory. The dated SDK export is
//! a single Secret Service item, so copying or losing the marker cannot extend a login.
use anyhow::{Result, anyhow, ensure};
use filen_sdk_rs::{
    ErrorKind,
    auth::{Client, StringifiedClient, unauth::UnauthClient},
    fs::HasUUID,
};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::{Zeroize, Zeroizing};

const ATTRIBUTES: [&str; 4] = ["application", "filentui", "purpose", "remembered-login"];
const WEEK: u64 = 7 * 24 * 60 * 60;
// libsecret's secret-tool reads at most 8192 stdin bytes, and can report success after truncation.
const MAX_SECRET: usize = 8191;
const UNAVAILABLE: &str = "desktop Secret Service is unavailable";

pub(super) struct Keyring {
    program: PathBuf,
    home: PathBuf,
    bus: String,
    marker: PathBuf,
}

/// Remove this application's local login, not the server session. Never claims success
/// if the keyring could not be inspected (including a locked item that could not be cleared).
pub fn forget_login() -> Result<()> {
    Keyring::desktop()
        .ok_or_else(|| anyhow!(UNAVAILABLE))?
        .forget()
}

impl Keyring {
    pub(super) fn desktop() -> Option<Self> {
        // In a sandbox libsecret can force its file/portal backend even with SECRET_BACKEND set.
        if Path::new("/.flatpak-info").exists() || env::var_os("SNAP_NAME").is_some() {
            return None;
        }
        let home = PathBuf::from(env::var_os("HOME")?);
        let bus = env::var("DBUS_SESSION_BUS_ADDRESS").ok()?;
        let program = PathBuf::from("/usr/bin/secret-tool"); // never feed a secret to a PATH override
        if !program.is_file()
            || !home.is_absolute()
            || !bus.split(';').all(|addr| addr.starts_with("unix:"))
        {
            return None;
        }
        let marker = env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"))
            .join("filen-tui/remember-login");
        Some(Self {
            program,
            home,
            bus,
            marker,
        })
    }

    // No shell, no inherited debug variables, no credential or account identifier in argv.
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<(bool, Zeroizing<Vec<u8>>)> {
        let mut child = Command::new(&self.program)
            .args(args)
            .args(ATTRIBUTES)
            .env_clear()
            .env("HOME", &self.home)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.bus)
            .env("SECRET_BACKEND", "service")
            .env("PATH", "/usr/bin:/bin")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(if matches!(args[0], "lookup" | "search") {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| anyhow!(UNAVAILABLE))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        thread::scope(|scope| {
            let pipes = scope.spawn(move || -> io::Result<_> {
                if let (Some(mut pipe), Some(secret)) = (stdin, input) {
                    pipe.write_all(secret)?;
                }
                let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_SECRET + 1));
                if let Some(mut pipe) = stdout {
                    (&mut pipe)
                        .take((MAX_SECRET + 1) as u64)
                        .read_to_end(&mut bytes)?;
                    io::copy(&mut pipe, &mut io::sink())?;
                }
                Ok(bytes)
            });
            // A locked or non-responsive service must not indefinitely block manual sign-in.
            let start = Instant::now();
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) if start.elapsed() < Duration::from_secs(45) => {
                        thread::sleep(Duration::from_millis(20))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(anyhow!(UNAVAILABLE));
                    }
                }
            };
            let output = pipes
                .join()
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| anyhow!(UNAVAILABLE))?;
            Ok((status.success(), output))
        })
    }

    fn forget(&self) -> Result<()> {
        // `clear` skips locked items; even its miss and its D-Bus errors share exit code 1.
        // `search --all` includes locked matches without requesting unlock. Inspect *only*
        // whether it produced output; never show its result (it may include the secret).
        self.run(&["clear"], None)?;
        let (ok, matches) = self.run(&["search", "--all"], None)?;
        ensure!(
            ok && matches.is_empty(),
            "could not confirm login removal; unlock the desktop keyring and retry"
        );
        match fs::remove_dir(&self.marker) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(anyhow!(
                "login cleared but the opt-in marker could not be removed"
            )),
        }
    }

    pub(super) async fn restore(&self, unauth: &UnauthClient) -> Option<Client> {
        self.restore_with(now, async |export| {
            let client = unauth
                .from_stringified(export)
                .map_err(|_| Failure::Invalid)?;
            // The official CLI's cheap authenticated check: one name hash, no listing or writes.
            let check = client.find_dir_uuid(client.root().uuid(), "filentui-login-check");
            check_accepted(check, Duration::from_secs(10)).await?;
            Ok(client)
        })
        .await
    }

    async fn restore_with<T>(
        &self,
        clock: impl Fn() -> Option<u64>,
        check: impl AsyncFnOnce(StringifiedClient) -> std::result::Result<T, Failure>,
    ) -> Option<T> {
        if !self.marker.is_dir() {
            return None;
        }
        let result = async {
            let (ok, bytes) = self
                .run(&["lookup"], None)
                .map_err(|_| Failure::Unavailable)?;
            if !ok {
                return Err(Failure::Unavailable);
            }
            let (issued, expires, json) = split_record(&bytes).ok_or(Failure::Invalid)?;
            let valid_time = || match clock() {
                Some(t) if t >= expires => Err(Failure::Invalid),
                Some(t) if t >= issued => Ok(()),
                _ => Err(Failure::Unavailable), // unreliable wall clock: don't use or delete it
            };
            valid_time()?;
            let export = serde_json::from_slice(json).map_err(|_| Failure::Invalid)?;
            drop(bytes);
            let checked = check(export).await;
            valid_time()?;
            checked
        }
        .await;
        match result {
            Ok(client) => Some(client),
            Err(Failure::Invalid) => {
                if self.forget().is_ok() {
                    eprintln!("Remembered login expired or is invalid; please sign in again.");
                } else {
                    eprintln!(
                        "Remembered login is unusable and could not be cleared; unlock the keyring and retry --forget-login."
                    );
                }
                None
            }
            Err(Failure::Unavailable) => {
                eprintln!(
                    "Could not verify the remembered login. Nothing was cleared; please sign in manually."
                );
                None
            }
        }
    }

    pub(super) fn offer(&self, client: &Client) {
        eprint!("Remember this login in your desktop keyring? Weeks [1/2/3/4, Enter = no]: ");
        let mut answer = String::new();
        if io::stderr().flush().is_err() || io::stdin().read_line(&mut answer).is_err() {
            return;
        }
        let Some(weeks) = weeks(&answer) else { return };
        let result = now()
            .ok_or_else(|| anyhow!("system clock unavailable"))
            .and_then(|issued| self.save(client.to_stringified(), issued, weeks));
        if result.is_err() {
            eprintln!(
                "Could not confirm the login was saved. Sign-in still succeeded; use --forget-login to clear any saved login."
            );
        }
    }

    fn save(&self, mut export: StringifiedClient, issued: u64, weeks: u64) -> Result<()> {
        let mut bytes = Zeroizing::new(vec![0; MAX_SECRET]);
        let mut writer = io::Cursor::new(bytes.as_mut_slice());
        let encoded = (|| -> Result<()> {
            ensure!((1..=4).contains(&weeks), "invalid retention period");
            let expires = issued
                .checked_add(weeks * WEEK)
                .ok_or_else(|| anyhow!("invalid expiry"))?;
            writeln!(writer, "filentui-v1 {issued} {expires}")?;
            serde_json::to_writer(&mut writer, &export)
                .map_err(|_| anyhow!("session cannot be stored"))
        })();
        export.email.zeroize();
        export.root_uuid.zeroize();
        export.auth_info.zeroize();
        export.private_key.zeroize();
        export.api_key.zeroize();
        encoded?;
        let len = writer.position() as usize;
        // Create the empty marker first so an interrupted save can be retried or forgotten.
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.marker)
            .map_err(|_| anyhow!("could not enable remembered login"))?;
        let (ok, _) = self.run(
            &["store", "--label=filentui remembered login"],
            Some(&bytes[..len]),
        )?;
        ensure!(ok, "could not store remembered login");
        Ok(())
    }
}

async fn check_accepted<T>(
    check: impl Future<Output = std::result::Result<T, filen_sdk_rs::Error>>,
    timeout: Duration,
) -> std::result::Result<(), Failure> {
    match tokio::time::timeout(timeout, check).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) if e.kind() == ErrorKind::Unauthenticated => Err(Failure::Invalid),
        _ => Err(Failure::Unavailable),
    }
}

enum Failure {
    Invalid,
    Unavailable,
}

fn weeks(choice: &str) -> Option<u64> {
    match choice.trim() {
        "1" => Some(1),
        "2" => Some(2),
        "3" => Some(3),
        "4" => Some(4),
        _ => None,
    }
}

fn now() -> Option<u64> {
    Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}

fn split_record(bytes: &[u8]) -> Option<(u64, u64, &[u8])> {
    if bytes.len() > MAX_SECRET {
        return None;
    }
    let pos = bytes.iter().position(|b| *b == b'\n')?;
    let mut fields = std::str::from_utf8(&bytes[..pos]).ok()?.split(' ');
    if fields.next()? != "filentui-v1" {
        return None;
    }
    let issued: u64 = fields.next()?.parse().ok()?;
    let expires: u64 = fields.next()?.parse().ok()?;
    let duration = expires.checked_sub(issued)?;
    (fields.next().is_none() && (1..=4).any(|w| duration == w * WEEK)).then_some((
        issued,
        expires,
        &bytes[pos + 1..],
    ))
}

#[cfg(test)]
mod tests;
