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

// These receipt sites accept arbitrary input, not just registered bundle IDs.
// Preserve only numeric routing metadata even for identifiers or opaque URI
// forms (mailto:, tel:, facetime:) that do not contain "://".
#[test]
fn open_app_receipts_have_no_text_payload() {
    fn receipt_calls(source: &str) -> Vec<&str> {
        source
            .split("OH_LOG_Print(")
            .skip(1)
            .map(|rest| rest.split_once(");").expect("complete log call").0)
            .collect()
    }
    let queue = include_str!("../../../native/platform/vpm_simulator.cpp")
        .split_once("bool hm_ios_simulator_open_app(const")
        .unwrap()
        .1
        .split_once("extern \"C\" bool hm_ios_simulator_open_app_c")
        .unwrap()
        .0;
    let dispatch = include_str!("../../../native/platform/execution_probe/scene_refresh.cpp")
        .split_once("void SpringBoardOpenAppTimerCallback(")
        .unwrap()
        .1
        .split_once("} // namespace")
        .unwrap()
        .0;
    let queue_logs = receipt_calls(queue);
    let dispatch_logs = receipt_calls(dispatch);
    assert_eq!(queue_logs.len(), 1);
    assert_eq!(dispatch_logs.len(), 3);
    for entry in queue_logs.into_iter().chain(dispatch_logs) {
        assert!(!entry.contains("bundleId"));
        assert!(!entry.contains("logTarget"));
        assert!(!entry.contains("c_str"));
        assert!(!entry.contains("%{public}s"));
        assert!(!entry.contains("%{private}s"));
        assert!(!entry.contains("%s"));
        assert!(entry.contains("seq=%{public}llu"));
        assert!(entry.contains("url=%{public}d"));
    }
    assert!(dispatch.contains("lsOk=%{public}d uiOk=%{public}d"));
}
