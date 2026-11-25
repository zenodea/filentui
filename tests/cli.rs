use std::process::{Command, Output, Stdio};

fn cli(args: &[&str]) -> Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_filentui"))
        .args(args)
        .env_clear()
        .env("HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn help_and_version_work_without_an_account_or_terminal() {
    for (flag, expected) in [
        ("--help", "Usage: filentui"),
        ("--version", concat!("filentui ", env!("CARGO_PKG_VERSION"))),
    ] {
        let out = cli(&[flag]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(expected));
        if flag == "--help" {
            assert!(text.contains("--forget-login"));
        }
        assert!(out.stderr.is_empty(), "{out:?}");
    }
}

#[test]
fn noninteractive_start_and_unknown_arguments_fail_before_sign_in() {
    for (args, expected) in [
        (&[][..], "interactive terminal"),
        (&["--unknown"][..], "--help"),
        (&["--forget-login", "unexpected"][..], "--help"),
        (&["--forget-login"][..], "Secret Service is unavailable"),
    ] {
        let out = cli(args);
        assert!(!out.status.success(), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(expected), "{out:?}");
        assert!(!err.contains("Filen email:"), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
    }
}
