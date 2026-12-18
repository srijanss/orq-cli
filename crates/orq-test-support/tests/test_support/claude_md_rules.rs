//! CLAUDE.md tells a session the rules the gate checks, so it does not learn them from a failed gate.

use std::path::{Path, PathBuf};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn claude_md() -> String {
    std::fs::read_to_string(workspace().join("CLAUDE.md"))
        .expect("CLAUDE.md exists at the workspace root")
}

/// The test files `text` names, as `crates/<crate>/tests/<file>.rs` paths.
fn named_test_files(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || "`,;:()".contains(c))
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| {
            word.starts_with("crates/") && word.contains("/tests/") && word.ends_with(".rs")
        })
        .map(str::to_owned)
        .collect()
}

/// The named test files that do not exist under `root`.
fn missing_test_files(root: &Path, text: &str) -> Vec<String> {
    named_test_files(text)
        .into_iter()
        .filter(|file| !root.join(file).is_file())
        .collect()
}

/// A stale name is caught, in a tree made under the process temp dir as the guard requires.
#[test]
fn a_named_test_file_that_is_gone_is_reported_and_a_present_one_is_not_and_scratch_paths_come_from_process_temp_dir(
) {
    let root = orq_test_support::process_temp_dir().join("claude-md-rules");
    let present = "crates/some-crate/tests/present.rs";
    std::fs::create_dir_all(root.join("crates/some-crate/tests")).unwrap();
    std::fs::write(root.join(present), "").unwrap();
    let text = format!("- one rule. Enforced by {present}.\n- another, enforced by `crates/some-crate/tests/gone.rs`\n");
    assert_eq!(
        missing_test_files(&root, &text),
        ["crates/some-crate/tests/gone.rs"]
    );
    let guide = claude_md();
    assert!(
        guide.contains("process_temp_dir().join("),
        "CLAUDE.md shows a scratch path made from process_temp_dir()"
    );
    assert!(guide.lines().count() < 40, "CLAUDE.md stays under 40 lines");
}

#[test]
fn every_source_guard_test_file_claude_md_names_exists_and_the_guards_are_all_named() {
    let named = named_test_files(&claude_md());
    for file in [
        "crates/orq-test-support/tests/test_support/no_shared_temp_dirs.rs",
        "crates/orq-cli/tests/cli/remote_docs.rs",
        "crates/orq-cli/tests/cli/feature_kind.rs",
        "crates/orq-orchestrator/tests/orchestrator/format_only_own_files.rs",
    ] {
        assert!(named.iter().any(|n| n == file), "CLAUDE.md names {file}");
    }
    assert_eq!(
        missing_test_files(&workspace(), &claude_md()),
        Vec::<String>::new(),
        "named in CLAUDE.md but missing"
    );
}

#[test]
fn claude_md_exists_at_the_workspace_root_and_names_the_temp_dir_rule_and_its_guard() {
    let text = claude_md();
    for needle in ["process_temp_dir", "no_shared_temp_dirs"] {
        assert!(text.contains(needle), "CLAUDE.md mentions {needle}");
    }
}
