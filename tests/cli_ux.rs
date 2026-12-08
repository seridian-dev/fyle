//! Command-line wording regressions for the shipped binaries.
use std::process::Command;

fn cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fyle-cli"))
        .args(args)
        .output()
        .expect("run fyle-cli")
}

#[test]
fn logs_tail_rejects_non_numbers_with_a_plain_message() {
    for bad in ["abc", "-5", "1.5"] {
        let out = cli(&["logs", "--tail", bad]);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("--tail needs a whole number from 1 to 1000"),
            "unclear error for {bad}: {err}"
        );
        assert!(!err.contains("invalid digit"), "{err}");
    }
}

#[test]
fn cli_help_credits_seridian() {
    let out = cli(&["--help"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("by Seridian · seridian.dev"));
}

#[cfg(feature = "gui")]
#[test]
fn gui_help_credits_seridian() {
    let out = Command::new(env!("CARGO_BIN_EXE_fyle"))
        .arg("--help")
        .output()
        .expect("run fyle");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("by Seridian · seridian.dev"));
}
