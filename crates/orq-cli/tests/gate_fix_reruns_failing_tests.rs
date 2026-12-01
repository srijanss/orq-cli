//! A gate-fix session can re-run the tests the gate log names as failing, one crate at a time, before it
//! commits its fix: it is marked with `ORQ_GATE_FIX=1`, told the command form, and allowed it. Implement
//! sessions are not.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use orq_test_support::{write_ledger, FakeAgent, FakeProvider, GitFixture, LedgerEntry};

const PR_URL: &str = "https://github.example/o/r/pull/7";
const RERUN_FORM: &str = "cargo nextest run -p <crate> <test name>";

struct World {
    repo: GitFixture,
    state: PathBuf,
    config: PathBuf,
    ssh: PathBuf,
    base: PathBuf,
    /// Where the fake sessions leave what they saw.
    seen: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A failing gate that runs cargo-nextest, as the gate orq detects for a Rust project with it installed
/// does. The `cargo` it runs is the test's stub, which fails.
const NEXTEST_GATE: &str = "gate = [\"cargo\", \"nextest\", \"run\", \"--workspace\"]\n";

/// A failing gate that runs no cargo-nextest, as a JavaScript or Python project's does.
const OTHER_GATE: &str = "gate = [\"sh\", \"-c\", \"echo npm test said boom; false\"]\n";

/// A failing gate that only mentions cargo-nextest: it echoes it and has it commented out.
const MENTIONS_NEXTEST_GATE: &str =
    "gate = [\"sh\", \"-c\", \"echo try cargo nextest run; # cargo nextest run\\nfalse\"]\n";

fn world(tag: &str, gate: &str) -> World {
    let repo = GitFixture::new();
    let remote = repo.add_bare_remote();
    git(repo.root(), &["branch", "-M", "main"]);
    git(repo.root(), &["push", "--quiet", "origin", "main"]);
    git(
        repo.root(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("forge.example:{}", remote.display()),
        ],
    );
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-gate-fix-reruns-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("config/orq")).unwrap();
    std::fs::create_dir_all(base.join("state")).unwrap();
    std::fs::create_dir_all(base.join("seen")).unwrap();
    let ssh = base.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do last=$a; done\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    write_ledger(repo.root(), &[LedgerEntry::new("COM-01", "pending")]);
    std::fs::create_dir_all(repo.root().join(".orq")).unwrap();
    std::fs::write(repo.root().join(".orq/run.toml"), gate).unwrap();
    World {
        repo,
        state: base.join("state"),
        config: base.join("config"),
        ssh,
        seen: base.join("seen"),
        base,
    }
}

/// A `claude` that records, for the implement session and for a fix session (told by
/// `ORQ_UNRELATED_FAILURE_FILE`), the `ORQ_GATE_FIX` it was given and its arguments. The fix session
/// then says the failure is not the run's, so the run ends there.
fn fake_claude(w: &World, agent: &FakeAgent) -> PathBuf {
    let bin = w.base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let seen = w.seen.display();
    let script = format!(
        "#!/bin/sh\n\
         case \"$*\" in *'orq run of this worktree has failed'*) exit 0;; esac\n\
         if [ -z \"$ORQ_UNRELATED_FAILURE_FILE\" ]; then\n\
           printf '%s' \"${{ORQ_GATE_FIX-unset}}\" > '{seen}'/implement-env\n\
           exec '{agent}' \"$@\"\n\
         fi\n\
         printf '%s' \"${{ORQ_GATE_FIX-unset}}\" > '{seen}'/fix-env\n\
         printf '%s\\n' \"$@\" > '{seen}'/fix-argv\n\
         echo 'billing clock test is flaky' > \"$ORQ_UNRELATED_FAILURE_FILE\"\n",
        agent = agent.path().display(),
    );
    // The gate's `cargo`: it says the tests failed.
    let cargo = "#!/bin/sh\necho the gate said boom\nexit 1\n";
    for (name, text) in [("claude", script.as_str()), ("cargo", cargo)] {
        std::fs::write(bin.join(name), text).unwrap();
        std::fs::set_permissions(bin.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    bin
}

fn run(w: &World) -> Output {
    let agent = FakeAgent::builder()
        .write_file("feature.txt", "done\n")
        .commit("feat: add the feature")
        .build();
    let provider = FakeProvider::builder()
        .reply(&["pr", "list"], "[]\n")
        .reply(&["pr", "create"], &format!("{PR_URL}\n"))
        .reply(
            &["pr", "view"],
            &format!("{{\"number\":7,\"url\":\"{PR_URL}\"}}\n"),
        )
        .build();
    let mut dirs = vec![fake_claude(w, &agent), provider.bin_dir()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    orq_test_support::sandboxed_command(env!("CARGO_BIN_EXE_orq"))
        .args(["run", "--repo"])
        .arg(w.repo.root())
        .args([
            "--feature",
            "COM-01",
            "--remote",
            "origin",
            "--target",
            "main",
            "--no-ci-check",
        ])
        .env("XDG_CONFIG_HOME", &w.config)
        .env("XDG_STATE_HOME", &w.state)
        .env("ORQ_FORGE", "gh")
        .env("GIT_SSH_COMMAND", &w.ssh)
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env_remove("HERDR_ACTIVE_PANE_CWD")
        .env_remove("ORQ_GATE_FIX")
        .output()
        .unwrap()
}

fn seen(w: &World, name: &str) -> String {
    std::fs::read_to_string(w.seen.join(name)).unwrap_or_else(|_| panic!("no session left {name}"))
}

#[test]
fn a_gate_fix_session_is_marked_told_how_to_rerun_a_failing_test_and_allowed_it_and_the_implement_session_is_not(
) {
    let w = world("env", NEXTEST_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        seen(&w, "fix-env"),
        "1",
        "the gate-fix session holds ORQ_GATE_FIX=1: {stderr}"
    );
    assert_eq!(
        seen(&w, "implement-env"),
        "unset",
        "the implement session does not"
    );
    let argv = seen(&w, "fix-argv");
    assert!(
        argv.contains(RERUN_FORM),
        "the task names the re-run command: {argv}"
    );
    assert!(
        argv.contains("re-run the failing tests before you commit"),
        "{argv}"
    );
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(
        allowed,
        Some("Bash(cargo nextest run -p:*)"),
        "the session is allowed the form: {argv}"
    );
}

#[test]
fn a_gate_fix_session_whose_gate_runs_no_nextest_is_neither_told_nor_allowed_the_nextest_rerun() {
    let w = world("other-gate", OTHER_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest"), "a gate without nextest gets no nextest re-run: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

#[test]
fn a_gate_that_only_mentions_nextest_offers_its_fix_session_no_nextest_rerun() {
    let w = world("mentions", MENTIONS_NEXTEST_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest run -p"), "an echo or a comment is not a nextest run: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// A failing gate script that has the nextest command after a `;` only inside quotes and a comment.
const NEXTEST_IN_QUOTES_GATE: &str = "gate = [\"sh\", \"-c\", \"echo 'see; cargo nextest run' \\\"or; cargo nextest run\\\" # x; cargo nextest run\\nfalse\"]\n";

#[test]
fn a_gate_script_with_the_nextest_text_only_in_quotes_or_a_comment_offers_its_fix_session_no_nextest_rerun() {
    let w = world("quoted", NEXTEST_IN_QUOTES_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest run -p"), "quoted or commented text is not a command: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// A failing gate whose command is not cargo: one of its arguments only holds the nextest command's text.
const NEXTEST_AS_ARGUMENT_GATE: &str = "gate = [\"false\", \"see; cargo nextest run\"]\n";

#[test]
fn a_gate_whose_argument_only_holds_the_nextest_text_offers_its_fix_session_no_nextest_rerun() {
    let w = world("argument", NEXTEST_AS_ARGUMENT_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest run -p"), "an argument is not a command: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// A failing gate that runs cargo-nextest through a login shell, its `-c` combined with another option.
const NEXTEST_IN_LOGIN_SHELL_GATE: &str = "gate = [\"bash\", \"-lc\", \"cargo nextest run --workspace\"]\n";

#[test]
fn a_gate_running_nextest_through_bash_lc_offers_its_fix_session_the_nextest_rerun() {
    let w = world("bash-lc", NEXTEST_IN_LOGIN_SHELL_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(argv.contains(RERUN_FORM), "`bash -lc` runs the script: {argv}\n{stderr}");
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(allowed, Some("Bash(cargo nextest run -p:*)"), "{argv}");
}

/// A failing gate that runs cargo-nextest through a shell given an option before its `-c`.
const NEXTEST_AFTER_SHELL_OPTION_GATE: &str = "gate = [\"bash\", \"-e\", \"-c\", \"cargo nextest run --workspace\"]\n";

#[test]
fn a_gate_running_nextest_through_bash_e_c_offers_its_fix_session_the_nextest_rerun() {
    let w = world("bash-e-c", NEXTEST_AFTER_SHELL_OPTION_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(argv.contains(RERUN_FORM), "`bash -e -c` runs the script: {argv}\n{stderr}");
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(allowed, Some("Bash(cargo nextest run -p:*)"), "{argv}");
}

/// A failing gate script whose nextest command is only a line of a here-document's text.
const NEXTEST_IN_HEREDOC_GATE: &str =
    "gate = [\"sh\", \"-c\", \"printf '%s\\\\n' example <<'EOF'\\ncargo nextest run\\nEOF\\nfalse\"]\n";

#[test]
fn a_gate_script_with_the_nextest_text_only_in_a_here_document_offers_its_fix_session_no_nextest_rerun() {
    let w = world("heredoc", NEXTEST_IN_HEREDOC_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest run -p"), "a here-document's text is not a command: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// A failing gate script whose nextest command is only in a tab-stripped (`<<-`) here-document, ended by
/// an indented delimiter.
const NEXTEST_IN_TAB_HEREDOC_GATE: &str =
    "gate = [\"sh\", \"-c\", \"cat <<-END >/dev/null\\n\\tcargo nextest run\\n\\tEND\\nfalse\"]\n";

#[test]
fn a_gate_script_with_the_nextest_text_only_in_a_tab_stripped_here_document_offers_its_fix_session_no_nextest_rerun() {
    let w = world("tab-heredoc", NEXTEST_IN_TAB_HEREDOC_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest run -p"), "a here-document's text is not a command: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// A failing gate script whose unquoted here-document has a delimiter-looking line joined to the line before
/// it by a backslash-newline, so the here-document, and its nextest text, goes on to the next delimiter.
const NEXTEST_AFTER_CONTINUED_DELIMITER_GATE: &str =
    "gate = [\"sh\", \"-c\", \"cat <<EOF >/dev/null\\ntext\\\\\\nEOF\\ncargo nextest run\\nEOF\\nfalse\"]\n";

#[test]
fn a_here_document_line_continued_onto_a_delimiter_looking_line_does_not_end_it() {
    let w = world("continued-heredoc", NEXTEST_AFTER_CONTINUED_DELIMITER_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(!argv.contains("cargo nextest run -p"), "the nextest line is still the here-document's text: {argv}\n{stderr}");
    assert!(!argv.lines().any(|a| a == "--allowedTools"), "{argv}");
}

/// A failing gate script that runs cargo-nextest in a command substitution of an unquoted here-document.
const NEXTEST_SUBSTITUTED_IN_HEREDOC_GATE: &str =
    "gate = [\"sh\", \"-c\", \"cat <<EOF >/dev/null\\nran: $(cargo nextest run --workspace)\\nEOF\\nfalse\"]\n";

#[test]
fn a_command_substitution_in_an_unquoted_here_document_that_runs_nextest_offers_its_fix_session_the_nextest_rerun() {
    let w = world("heredoc-substitution", NEXTEST_SUBSTITUTED_IN_HEREDOC_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(argv.contains(RERUN_FORM), "the substitution runs nextest: {argv}\n{stderr}");
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(allowed, Some("Bash(cargo nextest run -p:*)"), "{argv}");
}

/// A failing gate script that runs cargo-nextest in a command substitution spanning lines of an unquoted
/// here-document.
const NEXTEST_IN_MULTILINE_HEREDOC_SUBSTITUTION_GATE: &str =
    "gate = [\"sh\", \"-c\", \"cat <<EOF >/dev/null\\n$(\\ncargo nextest run --workspace\\n)\\nEOF\\nfalse\"]\n";

#[test]
fn a_command_substitution_spanning_here_document_lines_that_runs_nextest_offers_its_fix_session_the_nextest_rerun() {
    let w = world("multiline-substitution", NEXTEST_IN_MULTILINE_HEREDOC_SUBSTITUTION_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(argv.contains(RERUN_FORM), "the substitution runs nextest: {argv}\n{stderr}");
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(allowed, Some("Bash(cargo nextest run -p:*)"), "{argv}");
}

/// A failing gate script whose here-document's command substitution has a quoted and an escaped `)` before
/// the nextest command it runs.
const NEXTEST_AFTER_QUOTED_PARENTHESIS_GATE: &str =
    "gate = [\"sh\", \"-c\", \"cat <<EOF >/dev/null\\n$(printf ')' \\\")\\\" \\\\); cargo nextest run --workspace)\\nEOF\\nfalse\"]\n";

#[test]
fn a_quoted_or_escaped_parenthesis_does_not_end_a_here_document_substitution_that_runs_nextest() {
    let w = world("quoted-parenthesis", NEXTEST_AFTER_QUOTED_PARENTHESIS_GATE);

    let out = run(&w);

    let stderr = String::from_utf8_lossy(&out.stderr);
    let argv = seen(&w, "fix-argv");
    assert!(argv.contains(RERUN_FORM), "the substitution runs nextest: {argv}\n{stderr}");
    let allowed = argv.lines().skip_while(|a| *a != "--allowedTools").nth(1);
    assert_eq!(allowed, Some("Bash(cargo nextest run -p:*)"), "{argv}");
}
