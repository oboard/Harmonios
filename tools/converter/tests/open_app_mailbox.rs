#![cfg(unix)]

use std::{path::Path, process::Command};

#[test]
fn latest_open_app_mailbox_preserves_payload_sequence() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let binary =
        std::env::temp_dir().join(format!("harmonios-open-mailbox-{}", std::process::id()));
    let compiler = Command::new("c++")
        .args([
            "-std=c++17",
            "-pthread",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
        ])
        .arg(root.join("native/platform"))
        .arg(root.join("tests/native_open_app_mailbox.cpp"))
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("compile mailbox fixture");
    assert!(
        compiler.status.success(),
        "{}",
        String::from_utf8_lossy(&compiler.stderr)
    );
    let output = Command::new(&binary).output().expect("run mailbox fixture");
    let _ = std::fs::remove_file(&binary);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "Open app mailbox: latest wins, same-target reopen, coherent concurrent sequence passed"
    );
}
