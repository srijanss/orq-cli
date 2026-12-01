//! The herdr popup's crate is gone: the workspace neither builds nor locks it.

use std::path::PathBuf;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_workspace_members_leave_out_orq_tui() {
    let manifest =
        std::fs::read_to_string(workspace_root().join("Cargo.toml")).expect("workspace Cargo.toml");
    let members: Vec<&str> = manifest
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("\"crates/"))
        .collect();
    assert!(
        members.len() > 5,
        "found only {members:?} as workspace members"
    );
    assert!(!members.contains(&"\"crates/orq-tui\","), "{members:?}");
}

#[test]
fn the_workspace_has_no_orq_tui_crate() {
    let root = workspace_root();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("workspace Cargo.toml");
    assert!(
        !manifest.contains("orq-tui"),
        "Cargo.toml still names orq-tui"
    );
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock");
    assert!(
        !lock.contains("\"orq-tui\""),
        "Cargo.lock still locks orq-tui"
    );
    assert!(
        !root.join("crates/orq-tui").exists(),
        "crates/orq-tui still exists"
    );
}
