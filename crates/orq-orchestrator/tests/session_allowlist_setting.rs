//! A project names, in `.orq/run.toml`'s `[session] allow`, the exact commands its runs' sessions
//! may run beside orq's own: each goes into the session's allow list, a bad one breaks the file, and
//! the run's settings event lists them so it is visible what a run could do.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use orq_orchestrator::{
    load_run_settings, record_session_settings, refresh_run_permissions_with_session,
    save_session_allow_setting, RunRecord, RunStore,
};
use orq_test_support::GitFixture;

fn repo_with(run_toml: &str) -> GitFixture {
    let repo = GitFixture::new();
    fs::create_dir_all(repo.root().join(".orq")).unwrap();
    fs::write(repo.root().join(".orq/run.toml"), run_toml).unwrap();
    repo
}

fn logs(tag: &str) -> PathBuf {
    let dir = orq_test_support::process_temp_dir().join(format!(
        "orq-session-allow-logs-{}-{tag}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn head(worktree: &Path) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn allowed(worktree: &Path) -> Vec<String> {
    let text = fs::read_to_string(worktree.join(".claude/settings.local.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    serde_json::from_value(json["permissions"]["allow"].clone()).unwrap()
}

#[test]
fn two_allowed_forms_are_both_in_the_written_session_settings() {
    let repo = repo_with("[session]\nallow = [\"npm run webpack\", \"uv lock *\"]\n");
    let worktree = repo.add_linked_worktree("two-forms");
    let settings = load_run_settings(repo.root(), &|_| None).unwrap();

    let permissions = refresh_run_permissions_with_session(
        &worktree,
        &[],
        &settings.session_allow,
        &logs("two-forms"),
        &head(&worktree),
    )
    .unwrap();

    let allow = allowed(&worktree);
    assert!(
        allow.contains(&"Bash(npm run webpack)".to_string()),
        "{allow:?}"
    );
    assert!(allow.contains(&"Bash(uv lock:*)".to_string()), "{allow:?}");
    assert!(permissions
        .allowed_commands
        .contains(&"Bash(npm run webpack)".to_string()));
}

fn settings_error(form: &str) -> String {
    let repo = repo_with(&format!(
        "[session]\nallow = [\"npm run webpack\", {}]\n",
        serde_json::to_string(form).unwrap()
    ));
    match load_run_settings(repo.root(), &|_| None) {
        Ok(settings) => panic!("{form:?} was accepted: {:?}", settings.session_allow),
        Err(err) => err.to_string(),
    }
}

#[test]
fn a_form_that_chains_substitutes_escalates_or_publishes_breaks_the_run_toml_with_the_reason() {
    for (form, reason) in [
        ("npm run webpack; rm -f x", "shell separator"),
        ("echo $(whoami)", "shell separator"),
        ("sudo npm ci", "sudo"),
        ("git push", "git push"),
    ] {
        let error = settings_error(form);
        assert!(
            error.starts_with(".orq/run.toml: session.allow"),
            "{form}: {error}"
        );
        assert!(error.contains(form), "{form}: names the form: {error}");
        assert!(error.contains(reason), "{form}: {error}");
    }
}

#[test]
fn an_empty_form_and_every_deny_list_command_however_spelled_break_the_run_toml() {
    for (form, reason) in [
        ("", "empty"),
        ("   ", "empty"),
        ("npm run webpack\nnpm publish", "shell separator"),
        ("cargo publish", "cargo publish"),
        ("npm publish --dry-run", "npm publish"),
        ("rm -rf build", "rm -rf"),
        ("rm -r -f build", "rm -rf"),
        ("rm --recursive build", "rm -rf"),
        ("orq serve", "orq serve"),
        ("git -C web push", "git push"),
        ("/usr/bin/git push origin", "git push"),
        ("bash -c ls", "runs another command"),
        ("npm run *build", "a last word after the command"),
        ("*", "a last word after the command"),
        ("rm *", "rm -rf"),
    ] {
        let error = settings_error(form);
        assert!(
            error.starts_with(".orq/run.toml: session.allow"),
            "{form:?}: {error}"
        );
        assert!(error.contains(reason), "{form:?}: {error}");
    }
}

/// A permission rule is matched as a shell command: quoting, escaping or a leading assignment could
/// run a wrapper or a deny list command the plain words do not show, so a form is plain words only.
#[test]
fn a_form_that_quotes_escapes_or_assigns_its_way_past_the_checks_breaks_the_run_toml() {
    for form in [
        "b\"ash\" -c ls",
        "'git' push",
        "g\\it push",
        "git pu''sh",
        "GIT_DIR=x git push",
        "npm run {a,b}",
        "ls ~root",
        "cat ?x",
        "ls [a]x",
        "npm run webpack # x",
        "npm run (x)",
    ] {
        let error = settings_error(form);
        assert!(error.starts_with(".orq/run.toml: session.allow"), "{form:?}: {error}");
        assert!(error.contains("plain words"), "{form:?}: {error}");
    }
    let repo = repo_with("[session]\nallow = [\"python manage.py makemigrations --check\", \"npx playwright test --project=chromium\", \"uv lock *\", \"make dist/app.js\"]\n");
    let settings = load_run_settings(repo.root(), &|_| None).unwrap();
    assert_eq!(settings.session_allow.len(), 4, "{:?}", settings.session_allow);
}

#[test]
fn without_a_session_table_the_settings_are_as_before() {
    let repo = repo_with("gate = [\"cargo\", \"test\"]\n");
    let settings = load_run_settings(repo.root(), &|_| None).unwrap();
    assert!(settings.session_allow.is_empty());
    let before = repo.add_linked_worktree("before");
    let after = repo.add_linked_worktree("after");

    let old =
        orq_orchestrator::refresh_run_permissions(&before, &[], &logs("before"), &head(&before))
            .unwrap();
    let new = refresh_run_permissions_with_session(
        &after,
        &[],
        &settings.session_allow,
        &logs("before"),
        &head(&after),
    )
    .unwrap();

    assert_eq!(new, old);
    assert_eq!(allowed(&after).len(), allowed(&before).len());
}

#[test]
fn saving_a_bad_form_is_refused_with_the_reason_and_a_good_list_is_read_back() {
    let repo = repo_with("");

    let refused = save_session_allow_setting(
        repo.root(),
        &["npm run webpack".to_string(), "sudo npm ci".to_string()],
    )
    .unwrap_err();
    assert!(refused.contains("sudo"), "{refused}");
    assert!(load_run_settings(repo.root(), &|_| None)
        .unwrap()
        .session_allow
        .is_empty());

    save_session_allow_setting(repo.root(), &["uv lock".to_string()]).unwrap();
    let settings = load_run_settings(repo.root(), &|_| None).unwrap();
    assert_eq!(settings.session_allow, vec!["uv lock".to_string()]);
}

fn store(tag: &str) -> (RunStore, RunRecord) {
    let root = orq_test_support::process_temp_dir().join(format!(
        "orq-session-allow-store-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let store = RunStore::new(&root);
    let record = RunRecord {
        delivery: Default::default(),
        run_id: "run-1".into(),
        project_id: "repo-1".into(),
        feature_id: "COM-02".into(),
        remote: "origin".into(),
        provider: "github".into(),
        target_branch: "main".into(),
        base_sha: "a".repeat(40),
        branch: "fix--COM-02".into(),
        worktree: PathBuf::from("/w"),
        repository: String::new(),
        profiles: BTreeMap::new(),
    };
    store.create(&record).unwrap();
    (store, record)
}

#[test]
fn the_settings_event_lists_the_allowed_forms() {
    let repo = repo_with("[session]\nallow = [\"npm run webpack\", \"uv lock *\"]\n");
    let settings = load_run_settings(repo.root(), &|_| None).unwrap();
    let (store, record) = store("event");

    record_session_settings(&store, &record, &settings.session_allow).unwrap();

    let events = store.events("run-1").unwrap();
    let event = events
        .iter()
        .find(|event| event.kind == "run.settings")
        .expect("a settings event");
    assert_eq!(
        event.payload["session_allow"],
        serde_json::json!(["npm run webpack", "uv lock *"])
    );
}
