use super::*;
use std::{cell::Cell, os::unix::fs::symlink};
use tempfile::TempDir;

// Fake process + synthetic SDK fields only. Every mutable path, including the child's HOME,
// is inside the tempdir; the child never inherits the user's environment or D-Bus address.
struct Desktop {
    home: TempDir,
    ring: Keyring,
}
impl Desktop {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let program = home.path().join("mock-secret-tool");
        fs::write(
            program.with_extension("sh"),
            r#"#!/bin/sh
set -eu
cd "$HOME"
test "$SECRET_BACKEND" = service
test "$DBUS_SESSION_BUS_ADDRESS" = not-a-real-bus
printf '%s\n' "$*" >> calls
op="$1"; shift
case "$op" in
  store) test "$1" = '--label=filentui remembered login'; shift;;
  search) test "$1" = '--all'; shift;;
esac
test "$*" = 'application filentui purpose remembered-login'
printf '%s\n' secret-diagnostic-must-not-be-reported >&2
test ! -f unavailable || exit 1
case "$op" in
  store) cat > item;;
  lookup) test -f item; cat item;;
  clear) test ! -f locked && test -f item && rm item;;
  search) if test -f item; then printf 'secret = '; cat item; fi;;
  *) exit 2;;
esac
"#,
        )
        .unwrap();
        symlink(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/run-fixture.sh"),
            &program,
        )
        .unwrap();
        let ring = Keyring {
            program,
            home: home.path().into(),
            bus: "not-a-real-bus".into(),
            marker: home.path().join(".local/state/filen-tui/remember-login"),
        };
        Self { home, ring }
    }
    fn path(&self, file: &str) -> PathBuf {
        self.home.path().join(file)
    }
    fn save(&self, weeks: u64) {
        self.ring.save(export(), 123, weeks).unwrap();
    }
    fn item(&self) -> Vec<u8> {
        fs::read(self.path("item")).unwrap()
    }
}
fn export() -> StringifiedClient {
    StringifiedClient {
        email: "fake@example.invalid".into(),
        user_id: 123,
        root_uuid: "fake-root".into(),
        auth_info: "fake-auth-info".into(),
        private_key: "fake-private-key".into(),
        api_key: "fake-api-key".into(),
        auth_version: 3,
        max_parallel_requests: None,
        max_io_memory_usage: None,
    }
}

#[tokio::test]
async fn default_neither_contacts_keyring_nor_creates_files() {
    let d = Desktop::new();
    for no in ["", "\n", "no", "yes", "0", "5", "1.5", "01"] {
        assert_eq!(weeks(no), None);
    }
    let got = d.ring.restore_with(|| panic!(), async |_| panic!()).await;
    assert_eq!(got, None::<()>);
    assert!(!d.ring.marker.exists());
    assert!(!d.path("calls").exists());
}

#[tokio::test]
async fn all_four_deadlines_are_absolute_and_restore_is_read_only() {
    let d = Desktop::new();
    for w in 1..=4 {
        assert_eq!(weeks(&format!("{w}\n")), Some(w));
        d.save(w);
        let bytes = d.item();
        let end = 123 + w * 7 * 86400;
        assert_eq!(
            split_record(&bytes).map(|(s, e, _)| (s, e)),
            Some((123, end))
        );
        for t in [123, end - 1] {
            let got = d
                .ring
                .restore_with(|| Some(t), async |s| Ok(s.api_key == "fake-api-key"))
                .await;
            assert_eq!(got, Some(true));
            assert_eq!(d.item(), bytes);
        }
        let got = d
            .ring
            .restore_with(
                || Some(end),
                async |_| panic!("expired session passed to SDK"),
            )
            .await;
        assert_eq!(got, None::<()>);
        assert!(!d.path("item").exists());
        assert!(!d.ring.marker.exists());
    }
    let calls = fs::read_to_string(d.path("calls")).unwrap();
    for field in ["fake", "@", "filentui-v1"] {
        assert!(!calls.contains(field));
    }
    assert_eq!(calls.lines().filter(|l| l.starts_with("store")).count(), 4);
}

#[tokio::test]
async fn clock_rollback_and_transient_failure_retain_the_record_but_never_restore_it() {
    let d = Desktop::new();
    d.save(1);
    let before = d.item();
    for time in [None, Some(122)] {
        let got = d.ring.restore_with(|| time, async |_| panic!()).await;
        assert_eq!(got, None::<()>);
    }
    for kind in [
        ErrorKind::Reqwest,
        ErrorKind::TlsVerification,
        ErrorKind::RetryFailed,
        ErrorKind::Server,
    ] {
        let check = std::future::ready(Err::<(), _>(filen_sdk_rs::Error::custom(
            kind,
            "private diagnostic",
        )));
        let got = d
            .ring
            .restore_with(
                || Some(124),
                async |_| check_accepted(check, Duration::from_secs(1)).await,
            )
            .await;
        assert_eq!(got, None);
    }
    let got = d
        .ring
        .restore_with(
            || Some(124),
            async |_| check_accepted::<()>(std::future::pending(), Duration::ZERO).await,
        )
        .await;
    assert_eq!(got, None);
    fs::write(d.path("unavailable"), "").unwrap();
    let got = d.ring.restore_with(|| panic!(), async |_| panic!()).await;
    assert_eq!(got, None::<()>);
    assert_eq!(d.item(), before);
    assert!(d.ring.marker.is_dir());
    assert!(
        !fs::read_to_string(d.path("calls"))
            .unwrap()
            .contains("clear")
    );
}

#[tokio::test]
async fn rejected_export_and_expiry_during_validation_are_cleared() {
    let d = Desktop::new();
    d.save(1);
    let rejected = filen_sdk_rs::Error::custom(ErrorKind::Unauthenticated, "private diagnostic");
    let got = d
        .ring
        .restore_with(
            || Some(123),
            async |_| {
                check_accepted(
                    std::future::ready(Err::<(), _>(rejected)),
                    Duration::from_secs(1),
                )
                .await
            },
        )
        .await;
    assert_eq!(got, None::<()>);
    assert!(!d.path("item").exists());
    d.save(1);
    let t = Cell::new(123 + WEEK - 1);
    let got = d
        .ring
        .restore_with(|| Some(t.replace(t.get() + 1)), async |_| Ok(()))
        .await;
    assert!(got.is_none());
    assert!(!d.path("item").exists());
}

#[tokio::test]
async fn malformed_records_are_removed_before_sdk_restore() {
    let d = Desktop::new();
    for blob in [
        b"".as_slice(),
        b"filentui-v1 123 604923\ninvalid",
        b"filentui-v1 123 456\n{}",
        b"filentui-v99 123 604923\n{}",
    ] {
        d.save(1);
        fs::write(d.path("item"), blob).unwrap();
        let got = d.ring.restore_with(|| Some(124), async |_| panic!()).await;
        assert_eq!(got, None::<()>);
        assert!(!d.path("item").exists());
    }
}

#[test]
fn oversized_or_bad_retention_cannot_overwrite_the_previous_item() {
    let d = Desktop::new();
    d.save(1);
    let before = d.item();
    let mut big = export();
    big.auth_info = "X".repeat(MAX_SECRET);
    assert!(d.ring.save(big, 123, 1).is_err());
    assert!(d.ring.save(export(), u64::MAX, 4).is_err());
    assert!(d.ring.save(export(), 123, 5).is_err());
    assert_eq!(d.item(), before);
    assert_eq!(fs::read_dir(&d.ring.marker).unwrap().count(), 0);
}

#[test]
fn forget_checks_for_locked_matches_even_without_a_marker_and_never_returns_raw_errors() {
    let d = Desktop::new();
    d.save(1);
    fs::remove_dir(&d.ring.marker).unwrap();
    fs::write(d.path("locked"), "").unwrap();
    let err = d.ring.forget().unwrap_err().to_string();
    assert_eq!(
        err,
        "could not confirm login removal; unlock the desktop keyring and retry"
    );
    assert!(d.path("item").exists());
    fs::remove_file(d.path("locked")).unwrap();
    d.ring.forget().unwrap();
    d.ring.forget().unwrap();
    assert!(!d.path("item").exists());
    fs::write(d.path("unavailable"), "").unwrap();
    assert!(d.ring.forget().is_err());
}
