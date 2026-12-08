//! The React source builds, offline, to the bundle that is committed and served.

use crate::web_deps;

use std::path::{Path, PathBuf};
use std::process::Command;

fn crate_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn sources() -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("js" | "jsx")
            ) {
                let text = std::fs::read_to_string(&path).unwrap();
                out.push((path, text));
            }
        }
    }
    let mut out = Vec::new();
    walk(&crate_dir().join("web-src/src"), &mut out);
    assert!(!out.is_empty(), "web-src/src has no source files");
    out
}

#[test]
fn the_committed_bundle_is_what_the_source_builds_to() {
    let committed =
        std::fs::read(crate_dir().join("web/app.react.js")).expect("the bundle is committed");
    assert!(!committed.is_empty());
    if !web_deps::ready() {
        return;
    }
    let out = orq_test_support::process_temp_dir()
        .join(format!("orq-react-build-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let built = Command::new("node")
        .arg(crate_dir().join("web-src/build.mjs"))
        .arg("--out")
        .arg(out.join("app.react.js"))
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    assert_eq!(
        std::fs::read(out.join("app.react.js")).unwrap(),
        committed,
        "web/app.react.js is out of date: run `node crates/orq-remote/web-src/build.mjs`"
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// SHA-256 over every build input (the script, both package files, the sources), each as
/// its path relative to web-src, a zero byte, its bytes, a zero byte, in path order.
fn source_fingerprint() -> String {
    use sha2::{Digest, Sha256};
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let root = crate_dir().join("web-src");
    let mut files: Vec<PathBuf> = ["build.mjs", "package.json", "package-lock.json"]
        .iter()
        .map(|name| root.join(name))
        .collect();
    walk(&root.join("src"), &mut files);
    let mut names: Vec<(String, PathBuf)> = files
        .into_iter()
        .map(|path| {
            (
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                path,
            )
        })
        .collect();
    names.sort();
    let mut hasher = Sha256::new();
    for (name, path) in names {
        hasher.update(name.as_bytes());
        hasher.update([0u8]);
        hasher.update(std::fs::read(path).unwrap());
        hasher.update([0u8]);
    }
    hex(&hasher.finalize())
}

#[test]
fn the_stamp_ties_the_committed_bundle_to_the_sources_without_node() {
    use sha2::{Digest, Sha256};
    let stamp = std::fs::read_to_string(crate_dir().join("web/app.react.js.stamp"))
        .expect("the build writes web/app.react.js.stamp");
    let bundle = hex(&Sha256::digest(
        std::fs::read(crate_dir().join("web/app.react.js")).unwrap(),
    ));
    let worker = crate_dir().join("web/sw.js");
    let sw = if worker.exists() {
        format!(
            "sw {}\n",
            hex(&Sha256::digest(std::fs::read(&worker).unwrap()))
        )
    } else {
        String::new()
    };
    let expected = format!("sources {}\nbundle {bundle}\n{sw}", source_fingerprint());
    assert_eq!(stamp, expected, "the sources, the bundle or the worker changed without a rebuild: run `node crates/orq-remote/web-src/build.mjs`");
}

/// SHA-256 over the app shell (every file under web/ but the worker and the stamps), hashed like the sources.
fn shell_fingerprint() -> String {
    use sha2::{Digest, Sha256};
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let root = crate_dir().join("web");
    let mut files = Vec::new();
    walk(&root, &mut files);
    let mut names: Vec<(String, PathBuf)> = files
        .into_iter()
        .map(|path| {
            (
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                path,
            )
        })
        .filter(|(name, _)| name != "sw.js" && !name.ends_with(".stamp"))
        .collect();
    names.sort();
    let mut hasher = Sha256::new();
    for (name, path) in names {
        hasher.update(name.as_bytes());
        hasher.update([0u8]);
        hasher.update(std::fs::read(path).unwrap());
        hasher.update([0u8]);
    }
    hex(&hasher.finalize())
}

#[test]
fn the_committed_worker_names_its_cache_after_the_shell_it_was_built_with() {
    // A shell file changed without a rebuild would leave the worker serving the old cache to installed apps.
    let worker = std::fs::read_to_string(crate_dir().join("web/sw.js"))
        .expect("the build writes web/sw.js from web-src/src/sw.js");
    let version = &shell_fingerprint()[..16];
    assert!(
        worker.contains(version),
        "web/sw.js is stale against web/: run `node crates/orq-remote/web-src/build.mjs`"
    );
}

#[test]
fn the_source_never_stores_anything_or_writes_html_from_text() {
    let without_comments = |text: &str| {
        text.lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // Ask orq keeps its picked project once, whichever of the page's files holds the picker.
    let page = without_comments(&web_deps::page_source());
    assert!(
        page.contains("const ASK_PROJECT_KEY = \"orq.ask.project\";"),
        "Ask orq keeps its project under its own key"
    );
    const ASK_PROJECT_STORE: [&str; 3] = [
        "localStorage.getItem(ASK_PROJECT_KEY)",
        "localStorage.removeItem(ASK_PROJECT_KEY)",
        "localStorage.setItem(ASK_PROJECT_KEY, next)",
    ];
    for line in ASK_PROJECT_STORE {
        assert_eq!(
            page.matches(line).count(),
            1,
            "the picked project is kept once: {line}"
        );
    }
    let src = crate_dir().join("web-src/src");
    for (path, text) in sources() {
        // The worker alone keeps the app shell in the Cache API, and worker.js alone registers it.
        let name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        // The page's own code: main.jsx and the files its pages and components live in.
        let from_src = path
            .strip_prefix(&src)
            .expect("a source file is under the source folder")
            .to_string_lossy()
            .replace('\\', "/");
        let is_page = web_deps::is_page_file(&from_src);
        // The page's web push only asks whether a service worker exists and waits for it to be ready.
        let text = if is_page {
            without_comments(&text)
                .replace("!!navigator.serviceWorker &&", "workerExists &&")
                .replace("navigator.serviceWorker.ready.then(", "workerReady.then(")
        } else {
            text
        };
        for banned in [
            "indexedDB",
            "document.cookie",
            "caches.",
            "serviceWorker",
            "innerHTML",
            "dangerouslySetInnerHTML",
            "eval(",
        ] {
            if (banned == "caches." && name == "sw.js")
                || (banned == "serviceWorker" && name == "worker.js")
            {
                continue;
            }
            assert!(!text.contains(banned), "{} uses {banned}", path.display());
        }
        // Only the theme switch, the Dashboard's pins, Ask orq's project picker and the phone tab bar's second row
        // keep anything on the device (the last under "orq.tabbar.more"):
        // the theme's one choice under "orq.theme", the pinned project ids under "orq.pinned" and the project
        // picked outside a project under "orq.ask.project".
        let is_theme = path.file_name().map_or(false, |n| n == "theme.jsx");
        let is_pins = path.file_name().map_or(false, |n| n == "pins.js");
        let text = if is_page {
            // Each of the three is in the page once (checked above), so a mask hides no second use.
            let mut masked = text.clone();
            for line in ASK_PROJECT_STORE {
                masked = masked.replace(line, "askProjectStore");
            }
            masked
        } else if from_src == "shell.jsx" {
            // The phone tab bar keeps whether its second row was left open under "orq.tabbar.more".
            assert!(
                text.contains("const MORE_KEY = \"orq.tabbar.more\";"),
                "the tab bar keeps its second row under its own key"
            );
            let mut masked = text.clone();
            for line in [
                "window.localStorage.getItem(MORE_KEY)",
                "window.localStorage.setItem(MORE_KEY, ",
            ] {
                assert_eq!(
                    masked.matches(line).count(),
                    1,
                    "the second row is kept once: {line}"
                );
                masked = masked.replace(line, "moreStore");
            }
            masked
        } else {
            text
        };
        assert!(
            is_theme || is_pins || !text.contains("localStorage"),
            "{} uses localStorage",
            path.display()
        );
        if is_theme {
            assert_eq!(
                text.matches("localStorage.").count(),
                3,
                "theme.jsx only reads, writes and clears its one key"
            );
            assert!(text.contains("const KEY = \"orq.theme\""));
        }
        if is_pins {
            assert_eq!(
                text.matches("localStorage.").count(),
                2,
                "pins.js only reads and writes its one key"
            );
            assert!(text.contains("const KEY = \"orq.pinned\""));
        }
        // The tab's own session storage holds the token across a refresh, and only main.jsx may touch it.
        // This stays a rule on main.jsx alone, not on the page's other files: `App` keeps the token, and
        // `App` stays in main.jsx when the pages and components move out.
        let is_main = from_src == "main.jsx";
        assert!(
            is_main || !text.contains("sessionStorage"),
            "{} uses sessionStorage",
            path.display()
        );
    }
}
