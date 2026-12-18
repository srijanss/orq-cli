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
         crates/orq-cli/tests/cli/feature_kind.rs."
    );

    let check = std::fs::read_to_string(workspace.join("crates/orq-cli/tests/cli/feature_kind.rs"))
        .unwrap();
    assert!(
        check.contains("orq_test_support::web_source()"),
        "the rule's check reads the web source, any file"
    );
    assert!(
        !check.contains("main.jsx"),
        "the rule's check does not read main.jsx alone"
    );
}

/// The function `name` of `source` as the tests that search the page's code cut it out: from its
/// `function` line to the next function or its file's end.
fn function_text<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(&format!("\nfunction {name}("))
        .unwrap_or_else(|| panic!("no function {name}"));
    let rest = &source[start + 1..];
    let rest = &rest[..rest.find("\n// file: ").unwrap_or(rest.len())];
    &rest[..rest.find("\nfunction ").unwrap_or(rest.len())]
}

#[test]
fn an_exported_declaration_reads_as_a_plain_one_and_nothing_else_changes() {
    let files = [
        (
            "components/badge.jsx".to_string(),
            // A file that starts with an exported function and ends with one.
            "export function Badge(props) {\n  return props.text;\n}\n\nexport function Dot() {\n  return \".\";\n}\n".to_string(),
        ),
        (
            "lib/ask.js".to_string(),
            "import { get } from \"../api.js\";\n\nexport const ASK_KEY = \"orq.ask\";\nexport let asked = 0;\n\nexport async function ask(token) {\n  return get(token);\n}\n\nexport class Asked {}\n".to_string(),
        ),
        (
            "main.jsx".to_string(),
            "function helper() {\n  const text = \"export function inText() {}\";\n  return text;\n}\n\nexport default function App() {\n  return helper();\n}\n\nexport default async function load() {}\n".to_string(),
        ),
        (
            "pages/runs.jsx".to_string(),
            // What is no declaration keeps its `export`: a list of names, a re-export, a default value,
            // a line that is not at the top level, and a name that only starts like a keyword.
            "function Runs() {}\nexport { Runs };\nexport * from \"./more.js\";\nexport default Runs;\n  export function inner() {}\nexport functional;\nexport constant;\n".to_string(),
        ),
    ];
    let source = orq_test_support::web_source_text(&files);

    let plain = orq_test_support::without_exports(&source);

    assert_eq!(
        plain,
        "// file: components/badge.jsx\n\
         function Badge(props) {\n  return props.text;\n}\n\nfunction Dot() {\n  return \".\";\n}\n\
         // file: lib/ask.js\n\
         import { get } from \"../api.js\";\n\nconst ASK_KEY = \"orq.ask\";\nlet asked = 0;\n\nasync function ask(token) {\n  return get(token);\n}\n\nclass Asked {}\n\
         // file: main.jsx\n\
         function helper() {\n  const text = \"export function inText() {}\";\n  return text;\n}\n\nfunction App() {\n  return helper();\n}\n\nasync function load() {}\n\
         // file: pages/runs.jsx\n\
         function Runs() {}\nexport { Runs };\nexport * from \"./more.js\";\nexport default Runs;\n  export function inner() {}\nexport functional;\nexport constant;\n"
    );
    // So a test cuts out an exported function as it does a plain one: the first of its file, the last
    // of its file, and one between two others.
    assert_eq!(
        function_text(&plain, "Badge"),
        "function Badge(props) {\n  return props.text;\n}\n"
    );
    assert_eq!(
        function_text(&plain, "Dot"),
        "function Dot() {\n  return \".\";\n}"
    );
    assert_eq!(
        function_text(&plain, "helper"),
        "function helper() {\n  const text = \"export function inText() {}\";\n  return text;\n}\n"
    );

    // A text that does not end its last line keeps that: no newline is added.
    assert_eq!(
        orq_test_support::without_exports("export const A = 1;\nexport function b() {}"),
        "const A = 1;\nfunction b() {}"
    );
    assert_eq!(orq_test_support::without_exports(""), "");
}

/// A test that finds a function by `\nfunction Name(` finds it whether or not its file exports it: a
/// component moved out of main.jsx is exported from its new file.
#[test]
fn a_test_finds_a_function_of_the_web_source_whether_or_not_its_file_exports_it() {
    let source = orq_test_support::web_source();
    let plain = orq_test_support::web_source_without_exports();

    assert!(
        plain.contains("\nfunction Shell(props) {"),
        "shell.jsx's exported Shell reads as a plain function"
    );
    assert!(
        plain.contains("\nfunction App() {"),
        "main.jsx's App, not exported, reads as it did"
    );
    for exported in [
        "export function ",
        "export async function ",
        "export const ",
    ] {
        assert!(
            source.lines().any(|line| line.starts_with(exported)),
            "the web source has a line that starts with `{exported}`"
        );
        assert!(
            !plain.lines().any(|line| line.starts_with(exported)),
            "no declaration keeps its `export`: {exported}"
        );
    }
    // Nothing else changes: taking each `export ` off a line's start in the source gives the same text.
    let expected: String = source
        .lines()
        .map(|line| {
            let rest = line.strip_prefix("export ").unwrap_or(line);
            // lib/connection.js exports a `let`, which reads as a plain one too.
            let declared = ["function ", "async function ", "const ", "let "]
                .iter()
                .any(|declared| rest.starts_with(declared));
            format!("{}\n", if declared { rest } else { line })
        })
        .collect();
    assert_eq!(plain, expected);
    assert_eq!(file_lines(&plain), file_lines(&source));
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
