//! The web server's launcher asks `orq run --check` first, then starts the run detached, with the
//! models the run picks itself unless profiles were chosen; every refusal comes back as a reason and a missing program as a failure.

use super::CliLauncher;
use orq_remote::projects::{LaunchError, RunLauncher};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const MODELS: &str = "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[roles]\nimplementer = \"opus\"\nreviewer = \"opus\"\n";

fn scratch(tag: &str) -> PathBuf {
    let dir = orq_test_support::process_temp_dir()
        .join(format!("orq-launcher-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn repo(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "-q", "-b", "main"])
        .status()
        .unwrap()
        .success());
    repo
}

/// A stand-in for `orq`: logs its arguments, refuses `--check` when `refuse` exists, prints a run id otherwise.
fn fake_orq(dir: &Path) -> PathBuf {
    let path = dir.join("orq");
    let log = dir.join("calls.log");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> {log}\nif [ -e {hang} ]; then exec sleep 30; fi\nif [ -e {flood} ]; then exec yes; fi\nif [ -e {orphan} ]; then sleep 20 & echo $! > {pid}; exit 0; fi\ncase \"$*\" in\n*--check*) if [ -e {refuse} ]; then echo 'orq: feature needs a plan in \"/home/me/repo/plan.json\" (path=/home/me/repo)' >&2; exit 1; fi; exit 0;;\n*--detach*) if [ -e {big} ]; then echo 'run: run-42'; head -c 300000 /dev/zero | tr '\\0' x; head -c 300000 /dev/zero | tr '\\0' x >&2 && touch {done}; exit 0; fi; if [ -e {detach_fails} ]; then echo 'orq: cannot start /x' >&2; exit 1; fi; if [ -e {no_id} ]; then echo started; exit 0; fi; echo 'run: run-42';;\nesac\n",
        log = log.display(),
        refuse = dir.join("refuse").display(),
        hang = dir.join("hang").display(),
        flood = dir.join("flood").display(),
        big = dir.join("big").display(),
        done = dir.join("drained").display(),
        orphan = dir.join("orphan").display(),
        pid = dir.join("orphan.pid").display(),
        detach_fails = dir.join("detach-fails").display(),
        no_id = dir.join("no-id").display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn a_run_is_checked_then_started_detached_leaving_the_default_models_to_the_run() {
    let dir = scratch("launch");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config.clone()));

    // Roles are configured, yet the run is the one that picks them, as it does on the command line.
    std::fs::write(&config, MODELS).unwrap();
    assert_eq!(launcher.start(&repo, "ready").unwrap(), "run-42");
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 2, "{calls}");
    assert!(
        lines[0].contains("--check") && !lines[0].contains("--detach"),
        "{calls}"
    );
    assert!(
        lines[1].contains("--detach") && !lines[1].contains("--check"),
        "{calls}"
    );
    // While Herdr is running the run goes in a pane of its own, where its session can be answered.
    assert!(
        lines[1].contains("--in-herdr") && !lines[0].contains("--in-herdr"),
        "{calls}"
    );
    for line in &lines {
        assert!(
            line.contains("--feature ready")
                && !line.contains("--implementer")
                && !line.contains("--reviewer")
                && line.contains("--remote origin"),
            "{line}"
        );
    }

    // The run's own refusal is the reason, and nothing starts after it.
    std::fs::write(dir.join("refuse"), "").unwrap();
    match launcher.start(&repo, "ready") {
        Err(LaunchError::Refused(reason)) => {
            assert_eq!(reason, "feature needs a plan in <path> <path>")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        3
    );

    // A program that is not there, with no other orq to run, is a failure, not a refusal.
    let missing = CliLauncher::new(dir.join("no-such-orq"), Some(config)).with_fallback(|| None);
    assert!(matches!(
        missing.start(&repo, "ready"),
        Err(LaunchError::Failed(_))
    ));
}

#[test]
fn a_stalled_or_endless_orq_is_stopped_at_the_deadline_and_reported_as_a_failure() {
    let dir = scratch("deadline");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, MODELS).unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config))
        .with_deadline(std::time::Duration::from_millis(500));
    for mode in ["hang", "flood"] {
        std::fs::write(dir.join(mode), "").unwrap();
        let began = std::time::Instant::now();
        assert!(
            matches!(launcher.start(&repo, "ready"), Err(LaunchError::Failed(_))),
            "{mode}"
        );
        assert!(
            began.elapsed() < std::time::Duration::from_secs(10),
            "{mode} took {:?}",
            began.elapsed()
        );
        std::fs::remove_file(dir.join(mode)).unwrap();
    }
}

#[test]
fn a_detached_start_that_fails_or_names_no_run_is_a_failure_and_is_not_retried() {
    let dir = scratch("detach");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, MODELS).unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config));
    for (mode, reason) in [
        ("detach-fails", "cannot start /x"),
        ("no-id", "the run started but reported no run id"),
    ] {
        std::fs::write(dir.join(mode), "").unwrap();
        let before = std::fs::read_to_string(dir.join("calls.log"))
            .map(|log| log.lines().count())
            .unwrap_or(0);
        match launcher.start(&repo, "ready") {
            Err(LaunchError::Failed(found)) => assert_eq!(found, reason, "{mode}"),
            other => panic!("{mode}: {other:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("calls.log"))
                .unwrap()
                .lines()
                .count(),
            before + 2,
            "{mode}: one check and one start, no retry"
        );
        std::fs::remove_file(dir.join(mode)).unwrap();
    }
}

#[test]
fn the_deadline_is_one_budget_for_the_whole_call_even_when_a_descendant_holds_the_pipes() {
    let dir = scratch("budget");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, MODELS).unwrap();
    std::fs::write(dir.join("orphan"), "").unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config))
        .with_deadline(std::time::Duration::from_secs(1));
    let began = std::time::Instant::now();
    assert!(matches!(
        launcher.start(&repo, "ready"),
        Err(LaunchError::Failed(_))
    ));
    assert!(
        began.elapsed() < std::time::Duration::from_millis(1600),
        "took {:?}",
        began.elapsed()
    );
}

#[test]
fn a_descendant_left_holding_the_pipes_is_stopped_with_the_call() {
    let dir = scratch("orphan");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, MODELS).unwrap();
    std::fs::write(dir.join("orphan"), "").unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config))
        .with_deadline(std::time::Duration::from_millis(500));
    assert!(matches!(
        launcher.start(&repo, "ready"),
        Err(LaunchError::Failed(_))
    ));
    let pid = std::fs::read_to_string(dir.join("orphan.pid"))
        .unwrap()
        .trim()
        .to_string();
    let alive = || {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|stat| !stat.contains(") Z"))
            .unwrap_or(false)
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while alive() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!alive(), "the descendant {pid} outlived the call");
}

#[test]
fn finite_output_past_the_cap_on_both_streams_is_drained_and_the_run_id_survives() {
    let dir = scratch("big");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, MODELS).unwrap();
    std::fs::write(dir.join("big"), "").unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config))
        .with_deadline(std::time::Duration::from_secs(3));
    assert_eq!(launcher.start(&repo, "ready").unwrap(), "run-42");
    assert!(
        dir.join("drained").exists(),
        "the caller stopped reading before the program finished writing"
    );
}

#[test]
fn a_resume_runs_orq_run_resume_detached_in_herdr_and_its_refusal_is_the_reason() {
    let dir = scratch("resume");
    let repo = repo(&dir);
    let exe = dir.join("orq");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> {log}\nif [ -e {refuse} ]; then echo 'orq: cannot resume r-1: the checkpoint no longer matches /home/me/wt' >&2; exit 1; fi\nif [ -e {broken} ]; then echo 'orq: cannot read the run: Io(\"/home/me/state\")' >&2; exit 1; fi\nif [ -e {no_id} ]; then echo resumed; exit 0; fi\necho 'run: run-77'\n",
        log = dir.join("calls.log").display(),
        broken = dir.join("broken").display(),
        refuse = dir.join("refuse").display(),
        no_id = dir.join("no-id").display()
    );
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launcher = CliLauncher::new(exe, None);

    assert_eq!(launcher.resume(&repo, "r-1").unwrap(), "run-77");
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    // While Herdr is running the resumed run goes in a pane of its own, as a started one does.
    assert_eq!(
        calls.trim_end(),
        format!(
            "run resume r-1 --yes --detach --in-herdr --repo {}",
            repo.display()
        )
    );

    // The command's own refusal is the reason, without the machine's paths.
    std::fs::write(dir.join("refuse"), "").unwrap();
    match launcher.resume(&repo, "r-1") {
        Err(LaunchError::Refused(reason)) => assert_eq!(
            reason,
            "cannot resume r-1: the checkpoint no longer matches <path>"
        ),
        other => panic!("{other:?}"),
    }
    std::fs::remove_file(dir.join("refuse")).unwrap();

    // Any other failure of the command is the operator's, never a reason for the web.
    std::fs::write(dir.join("broken"), "").unwrap();
    assert!(matches!(
        launcher.resume(&repo, "r-1"),
        Err(LaunchError::Failed(_))
    ));
    std::fs::remove_file(dir.join("broken")).unwrap();

    // A resume that names no run, or a program that is not there, is a failure.
    std::fs::write(dir.join("no-id"), "").unwrap();
    assert!(matches!(
        launcher.resume(&repo, "r-1"),
        Err(LaunchError::Failed(_))
    ));
    let missing = CliLauncher::new(dir.join("no-such-orq"), None).with_fallback(|| None);
    assert!(matches!(
        missing.resume(&repo, "r-1"),
        Err(LaunchError::Failed(_))
    ));
    // A run id that could be read as an option never reaches the command.
    assert!(matches!(
        launcher.resume(&repo, "--yes"),
        Err(LaunchError::Refused(_))
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        4
    );
}

#[test]
fn a_start_with_chosen_profiles_uses_them_instead_of_the_defaults_and_checks_them_like_the_cli() {
    let dir = scratch("launch-with");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    // No default roles at all: a choice does not need them.
    std::fs::write(&config, "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.sonnet]\nharness = \"claude\"\nmodel = \"sonnet\"\n").unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config));
    let chosen = |implementer: &str, reviewer: &str| orq_core::remote_inbox::LaunchProfiles {
        implementer: implementer.into(),
        reviewer: reviewer.into(),
    };

    assert_eq!(
        launcher
            .start_with(&repo, "ready", &chosen("sonnet", "opus"))
            .unwrap(),
        "run-42"
    );
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 2, "{calls}");
    assert!(
        lines[0].contains("--check") && lines[1].contains("--detach"),
        "{calls}"
    );
    for line in &lines {
        assert!(
            line.contains("--feature ready")
                && line.contains("--implementer sonnet")
                && line.contains("--reviewer opus"),
            "{line}"
        );
    }

    // A profile the models do not define is refused before anything runs.
    match launcher.start_with(&repo, "ready", &chosen("gpt", "opus")) {
        Err(LaunchError::Refused(reason)) => assert!(reason.contains("gpt"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

/// A start with no profiles chosen names none, so `orq run` picks the agents itself as it does on the
/// command line: the project's own, else the machine's. No matching profile is needed to start.
#[test]
fn a_start_without_a_choice_names_no_profiles_so_the_run_picks_the_projects_agents() {
    let dir = scratch("launch-project-default");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        "[implementer]\nharness = \"pi\"\nmodel = \"glm\"\n",
    )
    .unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config));

    assert_eq!(launcher.start(&repo, "ready").unwrap(), "run-42");
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 2, "{calls}");
    assert!(
        lines[0].contains("--check") && lines[1].contains("--detach"),
        "{calls}"
    );
    for line in &lines {
        assert!(
            line.contains("--feature ready")
                && !line.contains("--implementer")
                && !line.contains("--reviewer"),
            "{line}"
        );
    }
}

/// The launcher warns, as `orq run --check` does, when the local target branch has commits the remote's
/// does not, since the run starts from the local one and its review carries them.
#[test]
fn a_start_is_warned_about_local_target_commits_its_remote_lacks() {
    let dir = scratch("ahead");
    let repo = repo(&dir);
    let git = |args: &[&str]| {
        assert!(std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false"
            ])
            .args(args)
            .status()
            .unwrap()
            .success())
    };
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let launcher = CliLauncher::new(fake_orq(&dir), None);
    assert_eq!(launcher.start_warning(&repo), None, "even with origin/main");

    git(&["commit", "-q", "--allow-empty", "-m", "local"]);
    assert_eq!(launcher.start_warning(&repo).as_deref(), Some("main has 1 commit origin/main does not; the run starts from main with them, and its review carries them too"));
}

/// A server whose own program was deleted since it started (cargo clean) launches the orq it finds instead.
#[test]
fn a_launcher_whose_program_is_gone_starts_the_run_with_the_fallback_orq() {
    let dir = scratch("gone");
    let repo = repo(&dir);
    let fallback = fake_orq(&dir);
    let launcher = CliLauncher::new(dir.join("deleted-orq"), Some(dir.join("config.toml")))
        .with_fallback(move || Some(fallback.clone()));
    assert_eq!(launcher.start(&repo, "ready").unwrap(), "run-42");
    assert_eq!(launcher.resume(&repo, "r-1").unwrap(), "run-42");
    assert_eq!(
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        3
    );
}

/// The fallback the server uses: the first executable `orq` on a PATH, never a directory or a plain file.
#[test]
fn the_default_fallback_is_the_first_executable_orq_on_the_path() {
    let dir = scratch("path");
    let (empty, plain, real) = (dir.join("empty"), dir.join("plain"), dir.join("real"));
    for folder in [&empty, &plain, &real] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(plain.join("orq"), "not runnable").unwrap();
    let found = fake_orq(&real);
    let path = std::env::join_paths([&empty, &plain, &real]).unwrap();
    assert_eq!(super::orq_on(Some(path)), Some(found));
    assert_eq!(
        super::orq_on(Some(std::env::join_paths([&empty]).unwrap())),
        None
    );
    assert_eq!(super::orq_on(None), None);
}

/// An `orq` whose execute bits are only for others (mode 0o011, owned by this user) cannot be run by
/// the server, so it does not hide a runnable one later on the PATH. Root may run it, so root skips this.
#[test]
fn an_orq_the_server_may_not_run_does_not_hide_one_later_on_the_path() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = scratch("denied");
    let (denied, real) = (dir.join("denied"), dir.join("real"));
    for folder in [&denied, &real] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let locked = fake_orq(&denied);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o011)).unwrap();
    let found = fake_orq(&real);
    assert_eq!(
        super::orq_on(Some(std::env::join_paths([&denied, &real]).unwrap())),
        Some(found)
    );
}

/// One launcher across a server's life: its own program wins while it is there, without asking for
/// another; once it is deleted the fallback is asked at each launch, so an orq installed after a launch
/// failed is the one the next launch runs.
#[test]
fn one_launcher_uses_its_program_until_it_is_deleted_then_asks_for_the_fallback_at_each_launch() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    let dir = scratch("lifecycle");
    let repo = repo(&dir);
    let (own, other) = (dir.join("own"), dir.join("other"));
    for folder in [&own, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let program = fake_orq(&own);
    let (asked, installed) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(Mutex::new(None::<PathBuf>)),
    );
    let launcher = {
        let (asked, installed) = (asked.clone(), installed.clone());
        CliLauncher::new(program.clone(), Some(dir.join("config.toml"))).with_fallback(move || {
            asked.fetch_add(1, Ordering::SeqCst);
            installed.lock().unwrap().clone()
        })
    };

    assert_eq!(launcher.start(&repo, "ready").unwrap(), "run-42");
    assert_eq!(
        std::fs::read_to_string(own.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "the fallback is not asked while the program is there"
    );

    std::fs::remove_file(&program).unwrap();
    assert!(matches!(
        launcher.start(&repo, "ready"),
        Err(LaunchError::Failed(_))
    ));
    let asked_before = asked.load(Ordering::SeqCst);
    assert!(asked_before >= 1);

    *installed.lock().unwrap() = Some(fake_orq(&other));
    assert_eq!(launcher.start(&repo, "ready").unwrap(), "run-42");
    assert!(
        asked.load(Ordering::SeqCst) > asked_before,
        "the fallback is asked again, not remembered"
    );
    assert_eq!(
        std::fs::read_to_string(other.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert_eq!(
        std::fs::read_to_string(own.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

/// A group start runs `orq run --group A,B` in place of `--feature`, checked first and then detached in
/// Herdr as a run of one feature is, with the chosen profiles or none named.
#[test]
fn a_group_start_runs_one_orq_run_of_the_group_checked_then_detached() {
    let dir = scratch("launch-group");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, "[models.opus]\nharness = \"claude\"\nmodel = \"opus\"\n\n[models.sonnet]\nharness = \"claude\"\nmodel = \"sonnet\"\n").unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config));
    let group = ["base".to_string(), "top".to_string()];

    assert_eq!(launcher.start_group(&repo, &group, None).unwrap(), "run-42");
    let chosen = orq_core::remote_inbox::LaunchProfiles {
        implementer: "sonnet".into(),
        reviewer: "opus".into(),
    };
    assert_eq!(
        launcher.start_group(&repo, &group, Some(&chosen)).unwrap(),
        "run-42"
    );
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 4, "{calls}");
    assert!(
        lines[0].contains("--check") && lines[1].contains("--detach --in-herdr"),
        "{calls}"
    );
    for line in &lines {
        assert!(
            line.contains("--group base,top") && !line.contains("--feature"),
            "{line}"
        );
    }
    assert!(
        !lines[0].contains("--implementer") && !lines[1].contains("--reviewer"),
        "{calls}"
    );
    assert!(
        lines[2].contains("--implementer sonnet --reviewer opus")
            && lines[3].contains("--implementer sonnet --reviewer opus"),
        "{calls}"
    );

    // The run's own refusal of the group is the reason, and nothing starts after it.
    std::fs::write(dir.join("refuse"), "").unwrap();
    assert!(matches!(
        launcher.start_group(&repo, &group, None),
        Err(LaunchError::Refused(_))
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        5
    );
}

#[test]
fn a_set_aside_merge_runs_orq_run_merge_detached_in_herdr_and_its_refusal_is_the_reason() {
    let dir = scratch("merge-set-aside");
    let repo = repo(&dir);
    let exe = dir.join("orq");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> {log}\nif [ -e {refuse} ]; then echo 'orq: cannot merge r-1: this run is not waiting on a dirty checkout' >&2; exit 1; fi\nif [ -e {resume} ]; then echo 'orq: cannot resume r-1: the checkpoint no longer matches /home/me/wt' >&2; exit 1; fi\nif [ -e {broken} ]; then echo 'orq: cannot read the run: Io(\"/home/me/state\")' >&2; exit 1; fi\necho 'run: run-78'\n",
        log = dir.join("calls.log").display(),
        refuse = dir.join("refuse").display(),
        resume = dir.join("resume").display(),
        broken = dir.join("broken").display()
    );
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launcher = CliLauncher::new(exe, None);

    assert_eq!(launcher.merge_set_aside(&repo, "r-1").unwrap(), "run-78");
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    assert_eq!(
        calls.trim_end(),
        format!(
            "run merge r-1 --set-aside --detach --in-herdr --repo {}",
            repo.display()
        )
    );

    // The merge's own refusal, or the resume's it goes through, is the reason, without the machine's paths.
    std::fs::write(dir.join("refuse"), "").unwrap();
    match launcher.merge_set_aside(&repo, "r-1") {
        Err(LaunchError::Refused(reason)) => assert_eq!(
            reason,
            "cannot merge r-1: this run is not waiting on a dirty checkout"
        ),
        other => panic!("{other:?}"),
    }
    std::fs::remove_file(dir.join("refuse")).unwrap();
    std::fs::write(dir.join("resume"), "").unwrap();
    match launcher.merge_set_aside(&repo, "r-1") {
        Err(LaunchError::Refused(reason)) => assert_eq!(
            reason,
            "cannot resume r-1: the checkpoint no longer matches <path>"
        ),
        other => panic!("{other:?}"),
    }
    std::fs::remove_file(dir.join("resume")).unwrap();

    // Any other failure of the command is the operator's.
    std::fs::write(dir.join("broken"), "").unwrap();
    assert!(matches!(
        launcher.merge_set_aside(&repo, "r-1"),
        Err(LaunchError::Failed(_))
    ));
    // A run id that could be read as an option never reaches the command.
    assert!(matches!(
        launcher.merge_set_aside(&repo, "--yes"),
        Err(LaunchError::Refused(_))
    ));
    assert_eq!(
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .count(),
        4
    );
}

#[test]
fn a_resume_with_an_answer_or_a_review_again_passes_them_to_orq_run_resume() {
    let dir = scratch("resume-with");
    let repo = repo(&dir);
    let exe = dir.join("orq");
    let log = dir.join("calls.log");
    // One argument per line, so an answer's spaces and newlines stay inside it.
    let script = format!("#!/bin/sh\nfor a in \"$@\"; do printf '[%s]' \"$a\" >> {log}; done\necho >> {log}\necho 'run: run-79'\n", log = log.display());
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launcher = CliLauncher::new(exe, None);
    let request = |answer, review_again| orq_remote::projects::ResumeRequest {
        answer,
        review_again,
    };

    assert_eq!(
        launcher
            .resume_with(&repo, "r-1", &request(Some("use v2 --yes"), false))
            .unwrap(),
        "run-79"
    );
    assert_eq!(
        launcher
            .resume_with(&repo, "r-1", &request(None, true))
            .unwrap(),
        "run-79"
    );
    assert_eq!(
        launcher
            .resume_with(&repo, "r-1", &request(None, false))
            .unwrap(),
        "run-79"
    );
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    let tail = format!("[--detach][--in-herdr][--repo][{}]", repo.display());
    assert_eq!(
        calls,
        vec![
            format!("[run][resume][r-1][--yes][--answer][use v2 --yes]{tail}"),
            format!("[run][resume][r-1][--yes][--review-again]{tail}"),
            format!("[run][resume][r-1][--yes]{tail}"),
        ]
    );
}

#[test]
fn a_resume_with_design_issues_hands_them_to_orq_run_resume_in_a_private_file_removed_after() {
    let dir = scratch("resume-design-issues");
    let repo = repo(&dir);
    let exe = dir.join("orq");
    let log = dir.join("calls.log");
    let script = format!(
        "#!/bin/sh\nprev=''\nfor a in \"$@\"; do printf '[%s]' \"$a\" >> {log}; if [ \"$prev\" = --design-issues ]; then cat \"$a\" > {given}; printf '%s' \"$a\" > {path}; stat -c %a \"$a\" > {mode}; fi; prev=\"$a\"; done\necho >> {log}\nif [ -e {refuse} ]; then echo 'orq: cannot resume r-1: r-1 did not end needing review or failed in its design review step' >&2; exit 1; fi\necho 'run: run-80'\n",
        log = log.display(),
        given = dir.join("given").display(),
        path = dir.join("path").display(),
        mode = dir.join("mode").display(),
        refuse = dir.join("refuse").display()
    );
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launcher = CliLauncher::new(exe, None);
    let issues =
        r#"[{"section":"Footer","viewport":"all","expected":"no box","actual":"a white box"}]"#;

    assert_eq!(
        launcher
            .resume_with_design_issues(&repo, "r-1", issues)
            .unwrap(),
        "run-80"
    );

    let file = std::fs::read_to_string(dir.join("path")).unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls.trim_end(),
        format!(
            "[run][resume][r-1][--yes][--design-issues][{file}][--detach][--in-herdr][--repo][{}]",
            repo.display()
        )
    );
    assert_eq!(std::fs::read_to_string(dir.join("given")).unwrap(), issues);
    assert_eq!(
        std::fs::read_to_string(dir.join("mode")).unwrap().trim(),
        "600"
    );
    assert!(
        !Path::new(&file).exists(),
        "the issues file is removed once the command returned"
    );

    // The command's refusal is the reason, and the file is removed all the same.
    std::fs::write(dir.join("refuse"), "").unwrap();
    match launcher.resume_with_design_issues(&repo, "r-1", issues) {
        Err(LaunchError::Refused(reason)) => assert_eq!(
            reason,
            "cannot resume r-1: r-1 did not end needing review or failed in its design review step"
        ),
        other => panic!("{other:?}"),
    }
    let file = std::fs::read_to_string(dir.join("path")).unwrap();
    assert!(!Path::new(&file).exists());
    // A run id that could be read as an option never reaches the command.
    assert!(matches!(
        launcher.resume_with_design_issues(&repo, "--yes", issues),
        Err(LaunchError::Refused(_))
    ));
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2);
}

/// Nobody watches a run the queue starts: it starts detached and unattended, never in a Herdr pane,
/// with the queued profiles when the entry chose them.
#[test]
fn a_queued_start_is_checked_then_started_detached_unattended_and_never_in_herdr() {
    let dir = scratch("launch-queued");
    let repo = repo(&dir);
    let config = dir.join("config.toml");
    std::fs::write(&config, MODELS).unwrap();
    let launcher = CliLauncher::new(fake_orq(&dir), Some(config));

    assert_eq!(
        launcher.start_unattended(&repo, "ready", None).unwrap(),
        "run-42"
    );
    let chosen = orq_core::remote_inbox::LaunchProfiles {
        implementer: "opus".into(),
        reviewer: "opus".into(),
    };
    assert_eq!(
        launcher
            .start_unattended(&repo, "ready", Some(&chosen))
            .unwrap(),
        "run-42"
    );

    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines.len(), 4, "{calls}");
    assert!(
        lines[0].contains("--check") && lines[2].contains("--check"),
        "{calls}"
    );
    for detached in [lines[1], lines[3]] {
        assert!(
            detached.contains("--detach")
                && detached.contains("--unattended")
                && !detached.contains("--in-herdr"),
            "{detached}"
        );
    }
    assert!(
        !lines[1].contains("--implementer")
            && lines[3].contains("--implementer opus --reviewer opus"),
        "{calls}"
    );
}
