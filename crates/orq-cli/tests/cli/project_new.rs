//! `orq project new <name>`: makes a new project folder with a language starter and one passing
//! test, sets it up for orq and commits it on `main`, with fake `mcpctl`, `cargo`, `uv`, `node`
//! and `npm` on PATH that record their calls and write what the real ones would. Projects are
//! made with `--no-check`, but for the acceptance test of the adapter check at the end; the
//! check's other tests are `project_setup_check.rs`'s.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use orq_test_support::{write_executable, TempDir};

/// `mcpctl setup --all`: its config, its lock and a scaffolded `.tdd-config.json`.
/// `FAKE_MCPCTL_FAIL` fails before writing anything. `mcpctl info <name>` prints
/// `FAKE_MCPCTL_INFO`.
const FAKE_MCPCTL: &str = r#"#!/bin/sh
printf '%s|mcpctl %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
if [ "$1" = info ]; then
  printf '%s' "$FAKE_MCPCTL_INFO"
  exit 0
fi
if [ -n "$FAKE_MCPCTL_FAIL" ]; then
  echo "error: catalog unreachable" >&2
  exit 1
fi
printf '[project]\nname = "repo"\n' > .mcpctl.toml
printf '{\n  "reviewers": {\n    "maxRounds": 2\n  }\n}\n' > .tdd-config.json
printf 'version = 1\n\n[[mcp]]\nname = "project-mcp"\nversion = "1.3.1"\n' > .mcpctl.lock
mkdir -p .claude && printf '{}\n' > .claude/settings.json
"#;

/// `cargo new --lib <name>` makes the crate and its git repository (on git's own default
/// branch); `cargo generate-lockfile` writes `Cargo.lock`. `FAKE_CARGO_NEW_FAIL` makes `cargo new`
/// fail before it makes anything.
const FAKE_CARGO: &str = r#"#!/bin/sh
printf '%s|cargo %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
case "$1" in
  new)
    if [ -n "$FAKE_CARGO_NEW_FAIL" ]; then
      echo "error: the registry index could not be read" >&2
      exit 101
    fi
    mkdir -p "$3/src"
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' "$3" > "$3/Cargo.toml"
    printf 'pub fn add(left: u64, right: u64) -> u64 {\n    left + right\n}\n' > "$3/src/lib.rs"
    printf '/target\n' > "$3/.gitignore"
    git init -q "$3"
    ;;
  generate-lockfile)
    printf 'version = 4\n' > Cargo.lock
    mkdir -p target/debug && printf 'x' > target/debug/build-output
    ;;
esac
"#;

/// `uv init --package <name>` makes the package and its git repository; `uv add` writes
/// `uv.lock` and the `.venv`. As the real uv does, `uv init` without `--no-workspace` under an
/// enclosing `pyproject.toml` adds the new project to it as a workspace member.
/// `FAKE_UV_SRC` makes `uv init` leave `src/` as orq cannot read a package from it: `missing`
/// (no `src/`), `none` (no folder in it), `several` (two folders) or `invalid` (a folder named
/// `demo-pkg`, not a Python module name).
const FAKE_UV: &str = r#"#!/bin/sh
printf '%s|uv %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
case "$1" in
  init)
    for arg; do name=$arg; done
    pkg=$(printf '%s' "$name" | tr 'A-Z-' 'a-z_' | tr -s '_')
    case "$FAKE_UV_SRC" in
      missing) mkdir -p "$name" ;;
      none) mkdir -p "$name/src" ;;
      several) mkdir -p "$name/src/$pkg" "$name/src/other" ;;
      invalid) mkdir -p "$name/src/demo-pkg" ;;
      *)
        mkdir -p "$name/src/$pkg"
        printf 'def main() -> None:\n    print("Hello")\n' > "$name/src/$pkg/__init__.py"
        ;;
    esac
    printf '[project]\nname = "%s"\n' "$name" > "$name/pyproject.toml"
    printf '.venv\n__pycache__/\n' > "$name/.gitignore"
    git init -q "$name"
    case " $* " in
      *" --no-workspace "*) ;;
      *)
        dir=$(pwd)
        while [ -n "$dir" ]; do
          if [ -f "$dir/pyproject.toml" ]; then
            printf '\n[tool.uv.workspace]\nmembers = ["%s"]\n' "$name" >> "$dir/pyproject.toml"
            break
          fi
          dir=${dir%/*}
        done
        ;;
    esac
    ;;
  add)
    printf 'version = 1\n' > uv.lock
    mkdir -p .venv && printf 'home = /usr\n' > .venv/pyvenv.cfg
    ;;
esac
"#;

/// `npm install` writes `package-lock.json` and `node_modules`; with `FAKE_NPM_FAIL` it fails and
/// writes nothing.
const FAKE_NPM: &str = r#"#!/bin/sh
printf '%s|npm %s\n' "$(pwd)" "$*" >> "$FAKE_CALLS"
if [ "$1" = install ] && [ -n "$FAKE_NPM_FAIL" ]; then
  echo "npm error code ENOTFOUND" >&2
  exit 1
fi
if [ "$1" = install ]; then
  printf '{"lockfileVersion": 3}\n' > package-lock.json
  mkdir -p node_modules/vitest && printf '{}\n' > node_modules/vitest/package.json
fi
"#;

const FAKE_NODE: &str = "#!/bin/sh\nprintf '%s|node %s\\n' \"$(pwd)\" \"$*\" >> \"$FAKE_CALLS\"\n";

/// A cargo adapter's `run.sh <target> <root>` that reads its target as the real one does: an
/// option goes to cargo as it is, and any other token is a cargo test-name filter (the real one
/// also maps an existing `.rs` file to its test binary, which nothing here passes). It counts
/// the test functions in `tests/*.rs` whose line holds the filter, and with `--workspace` those
/// in `crates/*/tests/*.rs` too. It records its own path with its call.
const FAKE_CARGO_ADAPTER: &str = r#"#!/bin/sh
printf '%s|%s %s\n' "$(pwd)" "$0" "$*" >> "$FAKE_CALLS"
filter=
workspace=
set -f
for token in $1; do
  case "$token" in
    --workspace) workspace=1 ;;
    -*) ;;
    *) filter=$token ;;
  esac
done
set +f
passed=0
count() {
  [ -f "$1" ] || return 0
  while IFS= read -r line; do
    case "$line" in
      "fn "*) case "$line" in *"$filter"*) passed=$((passed + 1)) ;; esac ;;
    esac
  done < "$1"
}
for file in tests/*.rs; do count "$file"; done
if [ -n "$workspace" ]; then
  for file in crates/*/tests/*.rs; do count "$file"; done
fi
printf '{"passed": %s, "failed": 0, "duration_ms": 1, "failures": [], "raw_output": ""}\n' "$passed"
"#;

/// One installed version as `mcpctl info outside-in-tdd-mcp` prints it: every installed version
/// in turn, oldest first, each with the folder it is installed in and the checkout it came from.
fn info_block(version: &str, active: bool, install: &Path, source: &Path) -> String {
    format!(
        "name: outside-in-tdd-mcp\nversion: {version}\nruntime: python\nactive: {}\n\
         install_path: {}\nsource: {}\nentrypoint: outside-in-tdd-mcp\npython: >=3.10\n\
         installed_at: 2026-12-02T01:48:55Z\n",
        if active { "yes" } else { "no" },
        install.display(),
        source.display()
    )
}

/// Puts the fake cargo adapter under `adapters`, as `adapters/cargo-adapter/run.sh`.
fn install_cargo_adapter(adapters: &Path) -> PathBuf {
    let adapter = adapters.join("cargo-adapter");
    fs::create_dir_all(&adapter).unwrap();
    let script = adapter.join("run.sh");
    write_executable(&script, FAKE_CARGO_ADAPTER);
    script
}

/// A parent folder, a HOME, and a PATH holding only the given fake tools (and git).
struct Fixture {
    parent: TempDir,
    home: TempDir,
    bin: TempDir,
    calls: PathBuf,
}

impl Fixture {
    fn new(tools: &[&str]) -> Self {
        let parent = TempDir::new("orq-new-parent");
        let home = TempDir::new("orq-new-home");
        let bin = TempDir::new("orq-new-bin");
        let calls = bin.join("calls.log");
        fs::write(&calls, "").unwrap();
        // git, and what the fakes use to write their files, are the real ones.
        for program in ["mkdir", "tr"] {
            write_executable(
                &bin.join(program),
                &format!(
                    "#!/bin/sh\nexec '{}' \"$@\"\n",
                    real_program(program).display()
                ),
            );
        }
        // `FAKE_GIT_FAIL_COMMIT` makes `git commit` fail; every other git call is the real one.
        write_executable(
            &bin.join("git"),
            &format!(
                "#!/bin/sh\n\
                 if [ -n \"$FAKE_GIT_FAIL_COMMIT\" ] && [ \"$1\" = commit ]; then\n\
                 \x20 echo 'fatal: unable to write new index file' >&2\n\
                 \x20 exit 128\n\
                 fi\n\
                 exec '{}' \"$@\"\n",
                real_program("git").display()
            ),
        );
        for tool in tools {
            let body = match *tool {
                "mcpctl" => FAKE_MCPCTL,
                "cargo" => FAKE_CARGO,
                "uv" => FAKE_UV,
                "npm" => FAKE_NPM,
                "node" => FAKE_NODE,
                other => panic!("no fake {other}"),
            };
            write_executable(&bin.join(tool), body);
        }
        Fixture {
            parent,
            home,
            bin,
            calls,
        }
    }

    fn all_tools() -> Self {
        Self::new(&["mcpctl", "cargo", "uv", "node", "npm"])
    }

    /// The parent folder, as the tools see it from inside.
    fn parent(&self) -> PathBuf {
        self.parent.path().canonicalize().unwrap()
    }

    fn parent_arg(&self) -> String {
        self.parent().display().to_string()
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(&self.calls)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn orq(&self, args: &[&str]) -> Output {
        self.orq_with(args, &[])
    }

    /// Runs it with `answer` typed on its standard input.
    fn orq_answering(&self, args: &[&str], answer: &str) -> Output {
        use std::io::Write;
        let mut command = self.command(args);
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answer.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut all = vec!["--no-check"];
        all.extend(args);
        self.checking_command(&all)
    }

    /// `orq project new <args>` with its check at the end, `mcpctl info` printing `info`.
    fn orq_checking(&self, args: &[&str], info: &str) -> Output {
        self.checking_command(args)
            .env("FAKE_MCPCTL_INFO", info)
            .output()
            .unwrap()
    }

    /// `orq project new <args>`, not yet started: the check runs unless `args` say otherwise.
    fn checking_command(&self, args: &[&str]) -> std::process::Command {
        let mut command = orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"));
        command
            .args(["project", "new"])
            .args(args)
            .env("PATH", self.bin.path())
            .env("HOME", self.home.path())
            .env("FAKE_CALLS", &self.calls)
            .stdin(std::process::Stdio::null());
        git_env(&mut command);
        command
    }

    fn orq_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = self.command(args);
        for (name, value) in env {
            command.env(name, value);
        }
        command.output().unwrap()
    }
}

/// Keeps git away from the developer's config and gives commits an author.
fn git_env(command: &mut std::process::Command) {
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com");
}

fn git(dir: &Path, args: &[&str]) -> Output {
    let mut command = std::process::Command::new("git");
    command.arg("-C").arg(dir).args(args);
    git_env(&mut command);
    command.output().unwrap()
}

fn real_program(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{name} is not on PATH"))
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn succeeded(output: &Output) -> String {
    assert!(output.status.success(), "orq failed: {}", text(output));
    text(output)
}

fn config(project: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(project.join(".tdd-config.json")).unwrap()).unwrap()
}

/// The project has exactly one commit, on `main`, holding exactly `files`: no tool files.
fn assert_one_commit_on_main(project: &Path, files: &[&str]) {
    let branch = git(project, &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "main");
    let count = git(project, &["rev-list", "--count", "HEAD"]);
    assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "1");
    let tree = git(project, &["ls-tree", "-r", "--name-only", "HEAD"]);
    let committed: Vec<String> = String::from_utf8_lossy(&tree.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    for name in &committed {
        assert!(
            !name.starts_with(".mcpctl.") && !name.starts_with(".tdd-"),
            "{name} was committed: {committed:?}"
        );
    }
    let mut expected: Vec<String> = files.iter().map(|name| name.to_string()).collect();
    expected.sort();
    let mut committed = committed;
    committed.sort();
    assert_eq!(committed, expected);
    let status = git(project, &["status", "--porcelain"]);
    assert_eq!(
        String::from_utf8_lossy(&status.stdout),
        "",
        "everything the starter made is committed or ignored"
    );
}

#[test]
fn a_rust_project_is_made_with_a_smoke_test_set_up_and_committed_on_main() {
    let new = Fixture::all_tools();

    let out = succeeded(&new.orq(&[
        "demo-lib",
        "--dir",
        &new.parent_arg(),
        "--language",
        "rust",
        "--yes",
    ]));

    let project = new.parent().join("demo-lib");
    assert_eq!(
        new.calls(),
        vec![
            format!("{}|cargo new --lib demo-lib", new.parent().display()),
            format!("{}|cargo generate-lockfile", project.display()),
            format!("{}|mcpctl setup --all", project.display()),
        ]
    );
    let smoke = fs::read_to_string(project.join("tests/smoke.rs")).unwrap();
    assert!(smoke.contains("demo_lib::add"), "{smoke}");
    assert_eq!(config(&project)["adapter"], "cargo-adapter");
    assert_one_commit_on_main(
        &project,
        &[
            ".gitignore",
            "Cargo.lock",
            "Cargo.toml",
            "src/lib.rs",
            "tests/smoke.rs",
        ],
    );
    assert!(out.contains("git remote add origin <url>"), "{out}");
}

#[test]
fn a_python_project_is_made_with_a_smoke_test_set_up_and_committed_on_main() {
    let new = Fixture::all_tools();

    succeeded(&new.orq(&[
        "demo-py",
        "--dir",
        &new.parent_arg(),
        "--language",
        "python",
        "--yes",
    ]));

    let project = new.parent().join("demo-py");
    assert_eq!(
        new.calls(),
        vec![
            format!(
                "{}|uv init --package --no-workspace demo-py",
                new.parent().display()
            ),
            format!(
                "{}|uv add --dev pytest pytest-json-report",
                project.display()
            ),
            format!("{}|mcpctl setup --all", project.display()),
        ]
    );
    let smoke = fs::read_to_string(project.join("tests/test_smoke.py")).unwrap();
    assert!(smoke.contains("import_module(\"demo_py\")"), "{smoke}");
    assert_eq!(config(&project)["adapter"], "pytest-adapter");
    assert_one_commit_on_main(
        &project,
        &[
            ".gitignore",
            "pyproject.toml",
            "src/demo_py/__init__.py",
            "tests/test_smoke.py",
            "uv.lock",
        ],
    );
}

/// uv lowercases the name, makes `-` a `_` and squeezes runs of `_`; the smoke test imports the
/// module uv made, not one orq guesses.
#[test]
fn a_python_name_uv_squeezes_gets_a_smoke_test_for_the_module_uv_made() {
    let new = Fixture::all_tools();

    succeeded(&new.orq(&[
        "Demo--Py",
        "--dir",
        &new.parent_arg(),
        "--language",
        "python",
        "--yes",
    ]));

    let project = new.parent().join("Demo--Py");
    let smoke = fs::read_to_string(project.join("tests/test_smoke.py")).unwrap();
    assert!(smoke.contains("import importlib"), "{smoke}");
    assert!(smoke.contains("import_module(\"demo_py\")"), "{smoke}");
    assert!(!smoke.contains("demo__py"), "{smoke}");
    assert_one_commit_on_main(
        &project,
        &[
            ".gitignore",
            "pyproject.toml",
            "src/demo_py/__init__.py",
            "tests/test_smoke.py",
            "uv.lock",
        ],
    );
}

#[test]
fn a_js_project_is_made_with_a_smoke_test_set_up_and_committed_on_main() {
    let new = Fixture::all_tools();

    succeeded(&new.orq(&[
        "demo-js",
        "--dir",
        &new.parent_arg(),
        "--language",
        "js",
        "--yes",
    ]));

    let project = new.parent().join("demo-js");
    assert_eq!(
        new.calls(),
        vec![
            format!(
                "{}|npm install --save-dev vitest typescript",
                project.display()
            ),
            format!("{}|mcpctl setup --all", project.display()),
        ]
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project.join("package.json")).unwrap()).unwrap();
    assert_eq!(manifest["name"], "demo-js");
    assert_eq!(manifest["type"], "module");
    assert_eq!(manifest["scripts"]["test"], "vitest run");
    let smoke = fs::read_to_string(project.join("tests/smoke.test.ts")).unwrap();
    assert!(smoke.contains("../src/index"), "{smoke}");
    assert!(smoke.contains("vitest"), "{smoke}");
    assert_eq!(config(&project)["adapter"], "vitest-adapter");
    assert_one_commit_on_main(
        &project,
        &[
            ".gitignore",
            "package-lock.json",
            "package.json",
            "src/index.ts",
            "tests/smoke.test.ts",
        ],
    );
}

#[test]
fn without_dir_the_project_is_made_under_home_code() {
    let new = Fixture::all_tools();

    let out = succeeded(&new.orq(&["demo", "--language", "rust", "--yes"]));

    let project = new.home.path().join("code").join("demo");
    assert!(project.join("tests/smoke.rs").is_file(), "{out}");
    assert_eq!(config(&project)["adapter"], "cargo-adapter");
    assert!(
        fs::read_dir(new.parent.path()).unwrap().next().is_none(),
        "nothing is made in another folder"
    );
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn an_existing_folder_stops_it_before_anything_changes() {
    let new = Fixture::all_tools();
    let existing = new.parent().join("demo");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("notes.txt"), "mine\n").unwrap();

    let output = new.orq(&[
        "demo",
        "--dir",
        &new.parent_arg(),
        "--language",
        "rust",
        "--yes",
    ]);

    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("already exists"), "{out}");
    assert!(new.calls().is_empty(), "{:?}", new.calls());
    assert_eq!(names(&new.parent()), ["demo"]);
    assert_eq!(names(&existing), ["notes.txt"]);
    assert_eq!(
        fs::read_to_string(existing.join("notes.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn a_name_with_other_characters_stops_it_before_anything_is_made() {
    for name in ["my app", "demo.lib", "../escape", "-rf", "dé", "a/b"] {
        let new = Fixture::all_tools();
        let inner = new.parent().join("inner");
        fs::create_dir(&inner).unwrap();

        let output = new.orq(&[
            name,
            "--dir",
            &inner.display().to_string(),
            "--language",
            "rust",
            "--yes",
        ]);

        let out = text(&output);
        assert!(!output.status.success(), "{name}: {out}");
        assert!(out.contains("letters, digits, - and _"), "{name}: {out}");
        assert!(new.calls().is_empty(), "{name}: {:?}", new.calls());
        assert_eq!(names(&new.parent()), ["inner"], "{name}");
        assert!(names(&inner).is_empty(), "{name}");
    }
}

#[test]
fn yes_without_a_language_stops_it_before_anything_is_made() {
    let new = Fixture::all_tools();

    let output = new.orq(&["demo", "--dir", &new.parent_arg(), "--yes"]);

    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("--yes needs --language"), "{out}");
    assert!(new.calls().is_empty(), "{:?}", new.calls());
    assert!(names(&new.parent()).is_empty());
}

#[test]
fn without_yes_or_a_language_flag_the_language_is_asked() {
    let new = Fixture::all_tools();
    let output = new.orq_answering(&["demo", "--dir", &new.parent_arg()], "Python\n");
    let out = succeeded(&output);
    assert!(out.contains("Rust, Python, JS/TS"), "{out}");
    assert_eq!(
        config(&new.parent().join("demo"))["adapter"],
        "pytest-adapter"
    );

    // An empty answer chooses nothing, and nothing is made.
    let new = Fixture::all_tools();
    let output = new.orq_answering(&["demo", "--dir", &new.parent_arg()], "\n");
    assert!(!output.status.success(), "{}", text(&output));
    assert!(new.calls().is_empty(), "{:?}", new.calls());
    assert!(names(&new.parent()).is_empty());
}

#[test]
fn a_failing_mcpctl_setup_names_the_step_and_leaves_the_folder_uncommitted() {
    let new = Fixture::all_tools();

    let output = new.orq_with(
        &[
            "demo",
            "--dir",
            &new.parent_arg(),
            "--language",
            "rust",
            "--yes",
        ],
        &[("FAKE_MCPCTL_FAIL", "1")],
    );

    let out = text(&output);
    let project = new.parent().join("demo");
    assert!(!output.status.success(), "{out}");
    assert!(out.contains("mcpctl setup --all failed"), "{out}");
    assert!(out.contains("error: catalog unreachable"), "{out}");
    assert!(
        out.contains(&format!("{} is left", project.display())),
        "{out}"
    );
    assert!(project.join("Cargo.toml").is_file(), "the folder is left");
    assert!(
        project.join("tests/smoke.rs").is_file(),
        "the folder is left"
    );
    let head = git(&project, &["rev-parse", "--verify", "HEAD"]);
    assert!(!head.status.success(), "nothing is committed");
    assert!(!out.contains("git remote add origin"), "{out}");
}

/// The arguments for a `demo` project in the fixture's parent, in `language`.
fn demo_args(new: &Fixture, language: &'static str) -> Vec<String> {
    [
        "demo",
        "--dir",
        &new.parent_arg(),
        "--language",
        language,
        "--yes",
    ]
    .map(str::to_string)
    .to_vec()
}

fn orq_failing(new: &Fixture, language: &'static str, env: (&str, &str)) -> String {
    let args = demo_args(new, language);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = new.orq_with(&args, &[env]);
    let out = text(&output);
    assert!(!output.status.success(), "{out}");
    assert!(!out.contains("created:"), "{out}");
    assert!(!out.contains("git remote add origin"), "{out}");
    out
}

#[test]
fn a_failing_cargo_new_names_the_step_and_nothing_after_it_runs() {
    let new = Fixture::all_tools();

    let out = orq_failing(&new, "rust", ("FAKE_CARGO_NEW_FAIL", "1"));

    assert!(out.contains("cargo new --lib demo failed"), "{out}");
    assert!(
        out.contains("error: the registry index could not be read"),
        "{out}"
    );
    // cargo made no folder, so none is said to be left.
    assert!(!out.contains("is left"), "{out}");
    assert!(!new.parent().join("demo").exists());
    assert_eq!(
        new.calls(),
        vec![format!("{}|cargo new --lib demo", new.parent().display())]
    );
}

#[test]
fn a_failing_npm_install_names_the_step_and_leaves_the_starter() {
    let new = Fixture::all_tools();

    let out = orq_failing(&new, "js", ("FAKE_NPM_FAIL", "1"));

    let project = new.parent().join("demo");
    assert!(
        out.contains("npm install --save-dev vitest typescript failed"),
        "{out}"
    );
    assert!(out.contains("npm error code ENOTFOUND"), "{out}");
    assert!(
        out.contains(&format!("{} is left", project.display())),
        "{out}"
    );
    for file in [
        "package.json",
        ".gitignore",
        "src/index.ts",
        "tests/smoke.test.ts",
    ] {
        assert!(project.join(file).is_file(), "{file} is left");
    }
    assert!(!project.join(".git").exists(), "no repository is made");
    assert_eq!(
        new.calls(),
        vec![format!(
            "{}|npm install --save-dev vitest typescript",
            project.display()
        )]
    );
}

#[test]
fn a_failing_git_commit_names_the_step_and_leaves_the_set_up_folder() {
    let new = Fixture::all_tools();

    let out = orq_failing(&new, "rust", ("FAKE_GIT_FAIL_COMMIT", "1"));

    let project = new.parent().join("demo");
    assert!(out.contains("git commit -q -m Start demo failed"), "{out}");
    assert!(
        out.contains("fatal: unable to write new index file"),
        "{out}"
    );
    assert!(
        out.contains(&format!("{} is left", project.display())),
        "{out}"
    );
    assert!(
        project.join("tests/smoke.rs").is_file(),
        "the starter is left"
    );
    assert!(
        project.join(".tdd-config.json").is_file(),
        "the setup is left"
    );
    let head = git(&project, &["rev-parse", "--verify", "HEAD"]);
    assert!(!head.status.success(), "nothing is committed");
    let staged = git(&project, &["diff", "--cached", "--name-only"]);
    assert!(
        String::from_utf8_lossy(&staged.stdout).contains("tests/smoke.rs"),
        "the starter stays staged"
    );
}

/// When `src/` does not hold the one package folder `uv init` makes, there is no module for the
/// smoke test to import: it stops at that step, leaves what uv made, and runs nothing after it.
#[test]
fn a_src_without_one_package_folder_names_the_step_and_nothing_after_it_runs() {
    for (layout, found) in [
        ("missing", &[][..]),
        ("none", &["found: none"][..]),
        ("several", &["demo", "other"][..]),
        ("invalid", &["found: demo-pkg"][..]),
    ] {
        let new = Fixture::all_tools();

        let out = orq_failing(&new, "python", ("FAKE_UV_SRC", layout));

        let project = new.parent().join("demo");
        assert!(
            out.contains("finding the package uv made failed"),
            "{layout}: {out}"
        );
        assert!(
            out.contains(&project.join("src").display().to_string()),
            "{layout}: {out}"
        );
        for word in found {
            assert!(out.contains(word), "{layout}: {out}");
        }
        assert!(
            out.contains(&format!("{} is left", project.display())),
            "{layout}: {out}"
        );
        assert!(
            project.join("pyproject.toml").is_file(),
            "{layout}: what uv made is left"
        );
        assert!(!project.join("tests").exists(), "{layout}: no smoke test");
        assert!(
            !project.join(".tdd-config.json").exists(),
            "{layout}: no setup"
        );
        assert_eq!(
            new.calls(),
            vec![format!(
                "{}|uv init --package --no-workspace demo",
                new.parent().display()
            )],
            "{layout}"
        );
        let head = git(&project, &["rev-parse", "--verify", "HEAD"]);
        assert!(!head.status.success(), "{layout}: nothing is committed");
    }
}

#[test]
fn a_missing_tool_stops_it_before_any_folder_is_made() {
    for (missing, present, language) in [
        ("mcpctl", &["cargo", "uv", "node", "npm"][..], "rust"),
        ("cargo", &["mcpctl", "uv", "node", "npm"][..], "rust"),
        ("uv", &["mcpctl", "cargo", "node", "npm"][..], "python"),
        ("npm", &["mcpctl", "uv", "cargo", "node"][..], "js"),
    ] {
        let new = Fixture::new(present);

        // No --dir: not even `~/code` is made.
        let output = new.orq(&["demo", "--language", language, "--yes"]);

        let out = text(&output);
        assert!(!output.status.success(), "{missing}: {out}");
        assert!(
            out.contains(&format!("{missing} is not on PATH")),
            "{missing}: {out}"
        );
        assert!(new.calls().is_empty(), "{missing}: {:?}", new.calls());
        assert!(names(new.home.path()).is_empty(), "{missing}");
    }
}

#[test]
fn a_parent_inside_a_workspace_stops_it_before_anything_changes() {
    for (language, manifest, text_of, kind) in [
        (
            "rust",
            "Cargo.toml",
            "[workspace]\nmembers = [\"packages/*\"]\n",
            "Cargo workspace",
        ),
        (
            "python",
            "pyproject.toml",
            "[project]\nname = \"ws\"\n\n[tool.uv.workspace]\nmembers = [\"packages/*\"]\n",
            "uv workspace",
        ),
        (
            "js",
            "package.json",
            "{\"name\": \"ws\", \"workspaces\": [\"packages/*\"]}\n",
            "npm workspace",
        ),
    ] {
        let new = Fixture::all_tools();
        let workspace = new.parent().join("ws");
        let packages = workspace.join("packages");
        fs::create_dir_all(&packages).unwrap();
        fs::write(workspace.join(manifest), text_of).unwrap();

        let output = new.orq(&[
            "demo",
            "--dir",
            &packages.display().to_string(),
            "--language",
            language,
            "--yes",
        ]);

        let out = text(&output);
        assert!(!output.status.success(), "{language}: {out}");
        assert!(out.contains(kind), "{language}: {out}");
        assert!(
            out.contains(&workspace.join(manifest).display().to_string()),
            "{language}: {out}"
        );
        assert!(new.calls().is_empty(), "{language}: {:?}", new.calls());
        assert_eq!(
            fs::read_to_string(workspace.join(manifest)).unwrap(),
            text_of,
            "{language}"
        );
        let mut expected = [manifest, "packages"];
        expected.sort();
        assert_eq!(names(&workspace), expected, "{language}");
        assert!(names(&packages).is_empty(), "{language}");
    }
}

#[test]
fn a_parent_under_a_plain_package_or_a_workspace_of_another_language_is_fine() {
    let new = Fixture::all_tools();
    let outer = new.parent().join("outer");
    fs::create_dir(&outer).unwrap();
    fs::write(outer.join("Cargo.toml"), "[package]\nname = \"outer\"\n").unwrap();
    fs::write(outer.join("package.json"), "{\"workspaces\": [\"*\"]}\n").unwrap();

    succeeded(&new.orq(&[
        "demo",
        "--dir",
        &outer.display().to_string(),
        "--language",
        "python",
        "--yes",
    ]));

    assert_eq!(config(&outer.join("demo"))["adapter"], "pytest-adapter");
}

/// uv would add a project made inside a plain Python project (no `[tool.uv.workspace]`) to it as
/// a workspace member; `--no-workspace` keeps it apart, so the outer project's files stay as they
/// were.
#[test]
fn a_parent_inside_a_plain_python_project_leaves_its_pyproject_byte_for_byte() {
    let new = Fixture::all_tools();
    let outer = new.parent().join("outer");
    fs::create_dir(&outer).unwrap();
    let pyproject = "[project]\nname = \"outer\"\nversion = \"0.1.0\"\n";
    fs::write(outer.join("pyproject.toml"), pyproject).unwrap();

    succeeded(&new.orq(&[
        "demo",
        "--dir",
        &outer.display().to_string(),
        "--language",
        "python",
        "--yes",
    ]));

    assert_eq!(
        fs::read(outer.join("pyproject.toml")).unwrap(),
        pyproject.as_bytes()
    );
    assert_eq!(names(&outer), ["demo", "pyproject.toml"]);
    assert_eq!(config(&outer.join("demo"))["adapter"], "pytest-adapter");
}

/// The adapter's calls among the fixture's, each `<folder>|<run.sh's path> <target> <root>`.
fn adapter_calls(new: &Fixture) -> Vec<String> {
    new.calls()
        .into_iter()
        .filter(|call| call.contains("/run.sh "))
        .collect()
}

/// How many tests the fake cargo adapter at `script` runs for `target` in `project`.
fn adapter_passes(script: &Path, target: &str, project: &Path) -> u64 {
    let output = std::process::Command::new(script)
        .arg(target)
        .arg(project)
        .current_dir(project)
        .env("FAKE_CALLS", "/dev/null")
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    result["passed"].as_u64().unwrap()
}

/// The check at the end of `orq project new --language rust`: with two installed versions, the
/// older one listed first and both made from a checkout that has the adapter too, the active
/// install's adapter runs, on a target that selects the starter's test.
#[test]
fn test_acceptance_a_new_rust_project_ends_ready_through_the_active_installs_adapter() {
    let new = Fixture::all_tools();
    let installs = TempDir::new("orq-new-installs");
    let installs = installs.path().canonicalize().unwrap();
    let checkout = installs.join("checkout");
    let old = installs.join("0.8.0");
    let active = installs.join("0.9.0");
    install_cargo_adapter(&checkout.join("adapters"));
    install_cargo_adapter(&old.join("source").join("adapters"));
    let script = install_cargo_adapter(&active.join("source").join("adapters"));
    let info = format!(
        "{}{}",
        info_block("0.8.0", false, &old, &checkout),
        info_block("0.9.0", true, &active, &checkout)
    );

    let output = new.orq_checking(
        &[
            "demo-lib",
            "--dir",
            &new.parent_arg(),
            "--language",
            "rust",
            "--yes",
        ],
        &info,
    );

    let out = succeeded(&output);
    let project = new.parent().join("demo-lib");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.lines().last(),
        Some("ready: 1 tests passed through cargo-adapter"),
        "{out}"
    );
    let target = config(&project)["defaultTestDir"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        adapter_calls(&new),
        vec![format!(
            "{project}|{script} {target} {project}",
            project = project.display(),
            script = script.display()
        )],
        "only the active install's adapter runs, once"
    );
    assert_eq!(
        adapter_passes(&script, "tests/", &project),
        0,
        "the folder's name is a test-name filter to cargo: it selects no test"
    );
}
