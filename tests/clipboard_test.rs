use assert_cmd::Command;
use predicates::prelude::*;

#[test]
fn test_paste_help_and_convert_clipboard_help() {
    Command::cargo_bin("martini")
        .unwrap()
        .args(["paste", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Read an image from the system clipboard",
        ));

    Command::cargo_bin("martini")
        .unwrap()
        .args(["convert", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--clipboard"));
}

#[test]
fn test_list_formats_includes_clipboard() {
    Command::cargo_bin("martini")
        .unwrap()
        .arg("list-formats")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "clipboard -> [webp/avif/both/png/jpg/bmp/tiff/qoi/favicon]",
        ));

    Command::cargo_bin("martini")
        .unwrap()
        .args(["list-formats", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"from\": \"clipboard\""));
}

#[test]
fn test_clipboard_flag_conflicts_with_input() {
    Command::cargo_bin("martini")
        .unwrap()
        .args(["convert", "--clipboard", "-i", "tests/fixtures/sample.svg"])
        .assert()
        .failure();
}

#[test]
fn test_paste_rejects_incompatible_stdout_and_target_combinations() {
    for args in [
        &["paste", "--to", "both", "-o", "-"][..],
        &["paste", "--json", "-o", "-"][..],
        &["paste", "--to", "favicon", "--package", "-o", "-"][..],
        &["paste", "--to", "clipboard"][..],
    ] {
        Command::cargo_bin("martini")
            .unwrap()
            .args(args)
            .assert()
            .failure();
    }
}
