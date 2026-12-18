//! `scripts/test-speed.sh` run against a made-up checkout, so no test here measures the real one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A folder laid out like the repository, holding a copy of the script and the files given.
fn checkout(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = orq_test_support::process_temp_dir().join(name);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-speed.sh");
    let script = fs::read_to_string(script).unwrap();
    for (path, body) in files
        .iter()
        .copied()
        .chain([("scripts/test-speed.sh", script.as_str())])
    {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    root
}

fn run(root: &Path, command: &mut Command) -> String {
    let out = command.current_dir(root).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    said
}

/// The number of milliseconds on the line the script starts with `label`.
fn milliseconds(said: &str, label: &str) -> i64 {
    said.lines()
        .find_map(|line| line.trim().strip_prefix(label))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no `{label}` line in: {said}"))
}

/// A harness that is busy for 600 ms setting up its page, runs a bundle with vm.Script, as the real one does, busy for
/// 100 ms, then spends 200 ms on its scenario.
#[test]
fn web_times_the_real_harness_and_splits_it_where_the_bundle_has_been_evaluated() {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let root = checkout(
        "web-split",
        &[
            ("crates/orq-remote/web-src/package.json", "{}"),
            (
                "crates/orq-remote/web-src/node_modules/jsdom/index.js",
                "exports.JSDOM = class { constructor() { this.window = { eval: (source) => (0, eval)(source) }; } };",
            ),
            (
                "crates/orq-remote/web/app.react.js",
                "for (const until = Date.now() + 100; Date.now() < until; ) {}",
            ),
            (
                "crates/orq-remote/tests/web_react_harness.mjs",
                r#"import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import vm from "node:vm";
const require = createRequire(new URL("../web-src/package.json", import.meta.url));
const { JSDOM } = require("jsdom");
const { window } = new JSDOM();
for (const until = Date.now() + 600; Date.now() < until; ) {}
// A script of its own first, as jsdom runs while it builds a window: it is not the bundle.
new vm.Script("1", { filename: "internal.js" }).runInContext(vm.createContext({}));
for (const until = Date.now() + 300; Date.now() < until; ) {}
new vm.Script(readFileSync(process.argv[2], "utf8"), { filename: process.argv[2] }).runInContext(vm.createContext({ Date }));
await new Promise((resolve) => setTimeout(resolve, 200));
"#,
            ),
        ],
    );

    let said = run(
        &root,
        Command::new("bash").args(["scripts/test-speed.sh", "web", "1"]),
    );

    let node = milliseconds(&said, "node start:");
    let loaded = milliseconds(&said, "jsdom and bundle:");
    let scenario = milliseconds(&said, "scenario:");
    let whole = milliseconds(&said, "whole harness:");
    assert!(
        loaded >= 950,
        "the harness's own setup is part of loading: {said}"
    );
    assert!(scenario >= 190, "the scenario's timer is in it: {said}");
    assert!(node >= 0, "{said}");
    // Only lower bounds on wall-clock time: a busy machine can make any phase slower. The parts
    // fitting in the whole is what keeps the 600 ms of setup out of the scenario, as counting it
    // twice would overrun the whole by that much.
    assert!(
        node + loaded + scenario <= whole + 2,
        "the parts fit in the whole: {said}"
    );
}

/// A `cargo` that builds and tests nothing: its target folder is `$FAKE_TARGET`, as a Cargo setting
/// can put it anywhere, and its test run writes the JUnit file the config asks for, a relative path
/// being under that folder. It reads the config as TOML, as nextest does, so a config that is not
/// valid TOML fails the run.
const FAKE_CARGO: &str = r#"cargo() {
    case "$1 $2" in
        "metadata --format-version")
            printf '{"target_directory":"%s"}\n' "$FAKE_TARGET" ;;
        "nextest run")
            [ "$3" = --config-file ] || return 0
            local junit
            junit=$(python3 -I -c 'import sys, tomllib
print(tomllib.load(open(sys.argv[1], "rb"))["profile"]["default"]["junit"]["path"], end="")' "$4") || return 1
            case $junit in /*) ;; *) junit=$FAKE_TARGET/nextest/default/$junit ;; esac
            mkdir -p "$(dirname "$junit")"
            echo '<testsuites><testsuite><testcase classname="a::b" name="one" time="2.0"/></testsuite></testsuites>' >"$junit" ;;
    esac
}
"#;

#[test]
fn gate_reports_and_keeps_the_junit_file_when_cargo_puts_its_target_folder_elsewhere() {
    let root = checkout(
        "gate-target",
        &[
            ("Cargo.toml", "[profile.dev]\ndebug = false\n"),
            (".config/nextest.toml", "[profile.default]\n"),
            ("fake-cargo.sh", FAKE_CARGO),
        ],
    );
    let target = root.join("elsewhere");
    fs::create_dir_all(&target).unwrap();

    let said = run(
        &root,
        Command::new("bash")
            .args(["scripts/test-speed.sh", "gate"])
            .env("BASH_ENV", root.join("fake-cargo.sh"))
            .env("FAKE_TARGET", &target)
            .env_remove("CARGO_TARGET_DIR"),
    );

    assert!(said.contains("| a::b | 1 | 2.0 |"), "{said}");
    assert!(target.join("test-speed-junit.xml").is_file(), "{said}");
    assert!(
        said.contains(&format!("{}", target.display())),
        "it says where the file is kept: {said}"
    );
}

/// `mktemp` makes its folder under `$TMPDIR`, and the JUnit path goes into a TOML string, so what
/// a folder name may hold has to be escaped there. Runs the gate with `$TMPDIR` named `tmp_name`.
fn gate_with_tmpdir_named(name: &str, tmp_name: &str) {
    let root = checkout(
        name,
        &[
            ("Cargo.toml", "[profile.dev]\ndebug = false\n"),
            (".config/nextest.toml", "[profile.default]\n"),
            ("fake-cargo.sh", FAKE_CARGO),
        ],
    );
    let target = root.join("target");
    let tmpdir = root.join(tmp_name);
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&tmpdir).unwrap();

    let said = run(
        &root,
        Command::new("bash")
            .args(["scripts/test-speed.sh", "gate"])
            .env("BASH_ENV", root.join("fake-cargo.sh"))
            .env("FAKE_TARGET", &target)
            .env("TMPDIR", &tmpdir)
            .env_remove("CARGO_TARGET_DIR"),
    );

    assert!(said.contains("| a::b | 1 | 2.0 |"), "{said}");
    assert!(target.join("test-speed-junit.xml").is_file(), "{said}");
}

#[test]
fn gate_finds_the_junit_file_when_the_temporary_folder_has_a_quote_and_a_backslash() {
    gate_with_tmpdir_named("gate-quoted-tmp", r#"tmp "quoted" \n back\slash"#);
}

#[test]
fn gate_finds_the_junit_file_when_the_temporary_folder_has_a_tab_and_a_newline() {
    gate_with_tmpdir_named("gate-control-tmp", "tmp\twith a tab\nand a newline");
}
