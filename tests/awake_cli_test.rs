use std::process::Command;

fn martini_bin() -> &'static str {
    env!("CARGO_BIN_EXE_martini")
}

#[test]
fn test_awake_help_flags() {
    let output = Command::new(martini_bin())
        .args(["awake", "--help"])
        .output()
        .expect("failed to run martini awake --help");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--duration"), "stdout: {stdout}");
    assert!(stdout.contains("COMMAND"), "stdout: {stdout}");
}

#[test]
fn test_awake_duration_and_command_conflict() {
    let output = Command::new(martini_bin())
        .args(["awake", "--duration", "1s", "--", "echo", "hi"])
        .output()
        .expect("failed to run martini awake conflict check");
    assert!(!output.status.success());
}

#[test]
fn test_awake_invalid_duration() {
    let output = Command::new(martini_bin())
        .args(["awake", "--duration", "0s"])
        .output()
        .expect("failed to run martini awake invalid duration");
    assert!(!output.status.success());
}

#[test]
fn test_awake_short_duration_json() {
    let output = Command::new(martini_bin())
        .args(["awake", "--duration", "1s", "--json"])
        .output()
        .expect("failed to run martini awake --duration 1s --json");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout must be valid JSON");
    assert_eq!(parsed["status"], "completed");
    assert_eq!(parsed["reason"], "duration_elapsed");
    assert!(parsed["elapsed_secs"].as_f64().is_some());
}

#[test]
fn test_awake_wrap_command_propagates_exit_code() {
    let ok_out = Command::new(martini_bin())
        .args(["awake", "--quiet", "--", martini_bin(), "--version"])
        .output()
        .expect("failed to run martini awake wrapping --version");
    assert_eq!(ok_out.status.code(), Some(0));

    let fail_out = Command::new(martini_bin())
        .args([
            "awake",
            "--quiet",
            "--",
            martini_bin(),
            "convert",
            "nonexistent_file_xyz_12345.png",
        ])
        .output()
        .expect("failed to run martini awake wrapping failing command");
    assert_eq!(fail_out.status.code(), Some(2));
}

#[test]
fn test_global_keep_awake_with_list_formats() {
    let output = Command::new(martini_bin())
        .args(["--keep-awake", "list-formats"])
        .output()
        .expect("failed to run martini --keep-awake list-formats");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
