//! `web_source()` gives a test the whole web source as one text, so a check on the page's code holds
//! whichever file under crates/orq-remote/web-src/src the code lives in.

use std::path::{Path, PathBuf};

fn web_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../orq-remote/web-src/src")
}

/// The `.js` and `.jsx` files under `dir` and its folders, each as its path from `root` with `/` between
/// the parts.
fn modules(root: &Path, dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            modules(root, &path, found);
        } else if matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("js" | "jsx")
        ) {
            found.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
}

/// The paths the `// file:` lines of `source` name, in the order they come.
fn file_lines(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|line| line.strip_prefix("// file: "))
        .collect()
}

#[test]
fn the_files_of_a_source_folder_are_its_js_and_jsx_ones_in_every_folder_in_path_order_but_for_the_worker(
) {
    let src = orq_test_support::process_temp_dir().join("web-source-files");
    for (name, text) in [
        ("main.jsx", "function App() {}\n"),
        ("api.js", "export function get() {}\n"),
        // The service worker, built on its own.
        ("sw.js", "self.addEventListener(\"install\", () => {});\n"),
        ("pages/runs.jsx", "export function Runs() {}\n"),
        ("pages/deep/list.js", "export const LIST = [];\n"),
        // Only the folder's own sw.js is the worker.
        ("components/sw.js", "export const SW = 1;\n"),
        ("notes.md", "not source\n"),
        ("pages/app.css", ".not-source {}\n"),
        ("pages/data.json", "{}\n"),
    ] {
        let path = src.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::create_dir_all(src.join("empty")).unwrap();

    let files = orq_test_support::web_source_files_in(&src);

    let pairs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("api.js", "export function get() {}\n"),
            ("components/sw.js", "export const SW = 1;\n"),
            ("main.jsx", "function App() {}\n"),
            ("pages/deep/list.js", "export const LIST = [];\n"),
            ("pages/runs.jsx", "export function Runs() {}\n"),
        ]
    );
}

#[test]
fn a_file_that_ends_without_a_newline_leaves_the_next_files_line_on_its_own_line() {
    let files = [
        ("api.js".to_string(), "const a = 1;".to_string()),
        ("main.jsx".to_string(), "const b = 2;\n".to_string()),
        ("pages/empty.js".to_string(), String::new()),
        ("pages/runs.jsx".to_string(), "const c = 3;".to_string()),
    ];
    assert_eq!(
        orq_test_support::web_source_text(&files),
        "// file: api.js\nconst a = 1;\n// file: main.jsx\nconst b = 2;\n// file: pages/empty.js\n// file: pages/runs.jsx\nconst c = 3;\n"
    );
}

/// The gate rule for the web feature view follows the page's code wherever it lives: CLAUDE.md names the
/// web source, any file, and the rule's check reads it through `web_source()`.
#[test]
fn the_web_feature_view_rule_and_its_check_read_the_web_source_not_main_jsx_alone() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let guide = std::fs::read_to_string(workspace.join("CLAUDE.md")).unwrap();
    let rule: String = guide
        .split("\n- ")
        .find(|rule| rule.starts_with("Web feature view:"))
        .expect("CLAUDE.md has the web feature view rule")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        rule,
        "Web feature view: the web source (crates/orq-remote/web-src/src, any file) and the built bundle \
         crates/orq-remote/web/app.react.js both keep `data-ledger-kind`, `data-field-kind` and `ledger_kind`, \
         and the draft editor offers the kinds `tdd`, `refactor`, `chore` and `investigate`. After editing the \
         source, rebuild the bundle with `node build.mjs` in crates/orq-remote/web-src. Enforced by \
         crates/orq-cli/tests/feature_kind.rs."
    );

    let check =
        std::fs::read_to_string(workspace.join("crates/orq-cli/tests/feature_kind.rs")).unwrap();
    assert!(
        check.contains("orq_test_support::web_source()"),
        "the rule's check reads the web source, any file"
    );
    assert!(
        !check.contains("main.jsx"),
        "the rule's check does not read main.jsx alone"
    );
}

#[test]
fn test_acceptance_web_source_reads_every_file() {
    let source = orq_test_support::web_source();

    assert!(
        source.contains("\nexport function Shell(props) {"),
        "shell.jsx's Shell is in the web source"
    );
    assert!(
        source.contains("\nfunction App() {")
            && source.contains("createRoot(document.getElementById(\"app\"))"),
        "main.jsx's App and its mount are in the web source"
    );

    // The service worker is built on its own, so its text is no part of the page's source.
    let worker = std::fs::read_to_string(web_src().join("sw.js")).unwrap();
    for line in worker.lines().filter(|line| line.len() > 40) {
        assert!(!source.contains(line), "sw.js's text is left out: {line}");
    }

    let mut expected = Vec::new();
    modules(&web_src(), &web_src(), &mut expected);
    expected.retain(|name| name != "sw.js");
    expected.sort();
    assert!(
        expected.iter().any(|name| name == "main.jsx")
            && expected.iter().any(|name| name == "shell.jsx"),
        "the real tree was read: {expected:?}"
    );
    assert_eq!(
        file_lines(&source),
        expected,
        "each file once, in path order, sw.js left out"
    );
    for name in &expected {
        let text = std::fs::read_to_string(web_src().join(name)).unwrap();
        assert!(
            source.contains(&format!("// file: {name}\n{text}")),
            "{name}'s text follows its `// file:` line"
        );
    }
}
