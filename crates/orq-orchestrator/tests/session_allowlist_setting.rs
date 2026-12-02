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

/// The forms are the project's to take back: a refresh after one was removed from `[session] allow`
/// takes its rule out of the worktree's settings, while a rule the settings held before orq added
/// the same form stays, being the worktree's own.
#[test]
fn a_form_removed_from_the_list_is_taken_out_of_the_settings_on_the_next_refresh() {
    let repo = repo_with("");
    let worktree = repo.add_linked_worktree("removed");
    let base = head(&worktree);
    fs::create_dir_all(worktree.join(".claude")).unwrap();
    fs::write(
        worktree.join(".claude/settings.local.json"),
        r#"{"permissions":{"allow":["Bash(make dist)"]}}"#,
    )
    .unwrap();
    let refresh = |forms: &[&str]| {
        let forms: Vec<String> = forms.iter().map(|form| form.to_string()).collect();
        refresh_run_permissions_with_session(&worktree, &[], &forms, &logs("removed"), &base)
            .unwrap()
    };

    refresh(&["npm run webpack", "uv lock *", "make dist"]);
    let first = allowed(&worktree);
    assert!(
        first.contains(&"Bash(npm run webpack)".to_string())
            && first.contains(&"Bash(uv lock:*)".to_string()),
        "{first:?}"
    );

    let second = refresh(&["uv lock *"]);
    let allow = allowed(&worktree);
    assert!(
        !allow.contains(&"Bash(npm run webpack)".to_string()),
        "{allow:?}"
    );
    assert!(allow.contains(&"Bash(uv lock:*)".to_string()), "{allow:?}");
    assert!(
        !second
            .allowed_commands
            .contains(&"Bash(npm run webpack)".to_string()),
        "{:?}",
        second.allowed_commands
    );

    refresh(&[]);
    let allow = allowed(&worktree);
    assert!(!allow.contains(&"Bash(uv lock:*)".to_string()), "{allow:?}");
    assert!(
        allow.contains(&"Bash(make dist)".to_string()),
        "the worktree's own rule stays: {allow:?}"
    );
}

fn git_dir(worktree: &Path) -> PathBuf {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
        .unwrap();
    PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
}

/// orq cannot take back a rule it does not know it added: a record of its rules it cannot read fails
/// the refresh, so no session starts with a rule the project may have taken off its list.
#[test]
fn a_record_of_the_added_rules_that_cannot_be_read_fails_the_refresh() {
    let repo = repo_with("");
    for (tag, spoil) in [("malformed", 0), ("folder", 1)] {
        let worktree = repo.add_linked_worktree(tag);
        let base = head(&worktree);
        let forms = vec!["npm run webpack".to_string()];
        refresh_run_permissions_with_session(&worktree, &[], &forms, &logs(tag), &base).unwrap();
        let record = git_dir(&worktree).join("orq-session-allow.json");
        assert!(record.exists(), "{tag}: the record is written");
        fs::remove_file(&record).unwrap();
        if spoil == 0 {
            fs::write(&record, "[\"Bash(npm run web").unwrap();
        } else {
            fs::create_dir(&record).unwrap();
        }

        let refused = refresh_run_permissions_with_session(&worktree, &[], &[], &logs(tag), &base)
            .unwrap_err();

        assert!(refused.contains("could not be read"), "{tag}: {refused}");
    }
}

/// A rule is recorded as orq's before the settings allow it: when the record cannot be written, the
/// settings are not given the new rule, and the refresh says why.
#[test]
fn a_new_form_is_not_allowed_when_orq_cannot_record_it_first() {
    use std::os::unix::fs::PermissionsExt;
    let repo = repo_with("");
    let worktree = repo.add_linked_worktree("unrecorded");
    let base = head(&worktree);
    let dir = git_dir(&worktree);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();

    let refreshed = refresh_run_permissions_with_session(
        &worktree,
        &[],
        &["npm run webpack".to_string()],
        &logs("unrecorded"),
        &base,
    );

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let notes = match refreshed {
        Ok(permissions) => {
            assert!(
                !permissions
                    .allowed_commands
                    .contains(&"Bash(npm run webpack)".to_string()),
                "{:?}",
                permissions.allowed_commands
            );
            permissions.notes
        }
        Err(why) => vec![why],
    };
    let allow =
        fs::read_to_string(worktree.join(".claude/settings.local.json")).unwrap_or_default();
    assert!(!allow.contains("npm run webpack"), "{allow}");
    assert!(
        notes
            .iter()
            .any(|note| note.contains("could not be recorded")),
        "{notes:?}"
    );
}

fn recorded(worktree: &Path) -> Vec<String> {
    let text = fs::read_to_string(git_dir(worktree).join("orq-session-allow.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// A worktree whose settings already hold its own `make dist` rule, with `npm run webpack` added and
/// recorded by orq: the starting point of the recovery tests.
fn worktree_holding_a_recorded_grant(tag: &str) -> (GitFixture, PathBuf, String) {
    let repo = repo_with("");
    let worktree = repo.add_linked_worktree(tag);
    let base = head(&worktree);
    fs::create_dir_all(worktree.join(".claude")).unwrap();
    fs::write(
        worktree.join(".claude/settings.local.json"),
        r#"{"permissions":{"allow":["Bash(make dist)"]}}"#,
    )
    .unwrap();
    refresh_run_permissions_with_session(
        &worktree,
        &[],
        &["npm run webpack".to_string()],
        &logs(tag),
        &base,
    )
    .unwrap();
    assert_eq!(recorded(&worktree), ["Bash(npm run webpack)"]);
    (repo, worktree, base)
}

/// A record that cannot be replaced stays as it was: the form the project asked for later is not
/// allowed, and the grant already recorded can still be taken back once the record can be written.
#[test]
fn a_failed_replacement_of_the_record_keeps_the_earlier_record_and_its_grant_revocable() {
    let (_repo, worktree, base) = worktree_holding_a_recorded_grant("replace-fails");
    let record = git_dir(&worktree).join("orq-session-allow.json");
    let before = fs::read(&record).unwrap();
    let blocker = record.with_extension("json.partial");
    fs::create_dir(&blocker).unwrap();
    let both = ["npm run webpack".to_string(), "uv lock *".to_string()];

    let blocked =
        refresh_run_permissions_with_session(&worktree, &[], &both, &logs("replace-fails"), &base);

    assert_eq!(
        fs::read(&record).unwrap(),
        before,
        "the earlier record is intact"
    );
    let allow = allowed(&worktree);
    assert!(!allow.contains(&"Bash(uv lock:*)".to_string()), "{allow:?}");
    assert!(
        allow.contains(&"Bash(npm run webpack)".to_string()),
        "{allow:?}"
    );
    let notes = match blocked {
        Ok(permissions) => permissions.notes,
        Err(why) => vec![why],
    };
    assert!(
        notes
            .iter()
            .any(|note| note.contains("could not be recorded")),
        "{notes:?}"
    );

    fs::remove_dir(&blocker).unwrap();
    refresh_run_permissions_with_session(&worktree, &[], &[], &logs("replace-fails"), &base)
        .unwrap();
    let allow = allowed(&worktree);
    assert!(
        !allow.contains(&"Bash(npm run webpack)".to_string()),
        "the grant orq recorded is taken back: {allow:?}"
    );
    assert!(allow.contains(&"Bash(make dist)".to_string()), "{allow:?}");
}

/// A record that cannot be rewritten after a grant was taken back still names it: a record only ever
/// loses a rule once the settings are known to be without it.
#[test]
fn a_failed_final_rewrite_of_the_record_still_names_the_grant_it_held() {
    let (_repo, worktree, base) = worktree_holding_a_recorded_grant("final-fails");
    let record = git_dir(&worktree).join("orq-session-allow.json");
    let before = fs::read(&record).unwrap();
    let blocker = record.with_extension("json.partial");
    fs::create_dir(&blocker).unwrap();

    let permissions =
        refresh_run_permissions_with_session(&worktree, &[], &[], &logs("final-fails"), &base)
            .unwrap();

    assert_eq!(fs::read(&record).unwrap(), before);
    assert!(
        permissions
            .notes
            .iter()
            .any(|note| note.contains("not recorded again")),
        "{:?}",
        permissions.notes
    );
    let allow = allowed(&worktree);
    assert!(
        !allow.contains(&"Bash(npm run webpack)".to_string()),
        "{allow:?}"
    );
    assert!(allow.contains(&"Bash(make dist)".to_string()), "{allow:?}");
}

/// A refresh cut short after it recorded a new grant, before it finalised the record, leaves the
/// record naming that grant: once the project drops the form, the next refresh takes it back, and
/// the rules the worktree held itself stay.
#[test]
fn a_grant_named_by_a_pending_record_of_an_interrupted_refresh_is_revoked_on_the_next_refresh() {
    let (_repo, worktree, base) = worktree_holding_a_recorded_grant("interrupted");
    let record = git_dir(&worktree).join("orq-session-allow.json");
    // The interrupted refresh wrote the record naming both forms, then the settings, and stopped.
    fs::write(
        &record,
        serde_json::json!(["Bash(npm run webpack)", "Bash(uv lock:*)"]).to_string(),
    )
    .unwrap();
    let settings = worktree.join(".claude/settings.local.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    json["permissions"]["allow"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!("Bash(uv lock:*)"));
    fs::write(&settings, json.to_string()).unwrap();

    refresh_run_permissions_with_session(
        &worktree,
        &[],
        &["npm run webpack".to_string()],
        &logs("interrupted"),
        &base,
    )
    .unwrap();

    let allow = allowed(&worktree);
    assert!(
        !allow.contains(&"Bash(uv lock:*)".to_string()),
        "the pending grant is revoked: {allow:?}"
    );
    assert!(
        allow.contains(&"Bash(npm run webpack)".to_string()),
        "{allow:?}"
    );
    assert!(
        allow.contains(&"Bash(make dist)".to_string()),
        "the worktree's own rule stays: {allow:?}"
    );
    assert_eq!(recorded(&worktree), ["Bash(npm run webpack)"]);
}

fn commit_file(worktree: &Path, path: &str, contents: &str) {
    let file = worktree.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
    for args in [
        &["add", path][..],
        &[
            "-c",
            "user.name=Orq Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            path,
        ],
    ] {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(worktree)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

/// A form that runs an interpreter is held to what an `allowed_tools` rule is: its script must be
/// one the run's base holds and the run has not changed, or the form is left out with a note.
#[test]
fn a_session_form_running_an_interpreter_is_kept_only_for_a_checked_in_unchanged_script() {
    let repo = repo_with("");
    let worktree = repo.add_linked_worktree("scripts");
    commit_file(&worktree, "manage.py", "print('managed')\n");
    commit_file(&worktree, "tools/gen.mjs", "console.log('built')\n");
    let base = head(&worktree);
    fs::write(worktree.join("tools/gen.mjs"), "require('child_process')\n").unwrap();
    fs::create_dir_all(worktree.join("scripts")).unwrap();
    fs::write(worktree.join("scripts/custom.py"), "import os\n").unwrap();
    let forms: Vec<String> = [
        "python manage.py makemigrations --check",
        "python scripts/custom.py *",
        "node tools/gen.mjs --minify",
        "python -m pip *",
        "npm run webpack",
    ]
    .map(String::from)
    .to_vec();

    let permissions =
        refresh_run_permissions_with_session(&worktree, &[], &forms, &logs("scripts"), &base)
            .unwrap();

    let allow = allowed(&worktree);
    for kept in [
        "Bash(python manage.py makemigrations --check)",
        "Bash(npm run webpack)",
    ] {
        assert!(allow.contains(&kept.to_string()), "{kept}: {allow:?}");
    }
    for (left_out, why) in [
        (
            "Bash(python scripts/custom.py:*)",
            "something other than a checked-in script",
        ),
        (
            "Bash(node tools/gen.mjs --minify)",
            "tools/gen.mjs was changed by this run",
        ),
        (
            "Bash(python -m pip:*)",
            "something other than a checked-in script",
        ),
    ] {
        assert!(
            !allow.contains(&left_out.to_string()),
            "{left_out}: {allow:?}"
        );
        assert!(
            permissions.notes.iter().any(|note| note
                .contains(&format!("session.allow rule {left_out}"))
                && note.contains(why)),
            "{left_out}: {:?}",
            permissions.notes
        );
    }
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
        assert!(
            error.starts_with(".orq/run.toml: session.allow"),
            "{form:?}: {error}"
        );
        assert!(error.contains("plain words"), "{form:?}: {error}");
    }
    let repo = repo_with("[session]\nallow = [\"python manage.py makemigrations --check\", \"npx playwright test --project=chromium\", \"uv lock *\", \"make dist/app.js\"]\n");
    let settings = load_run_settings(repo.root(), &|_| None).unwrap();
    assert_eq!(
        settings.session_allow.len(),
        4,
        "{:?}",
        settings.session_allow
    );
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
