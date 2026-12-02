use std::path::{Path, PathBuf};

use orq_core::no_merge::{allowed_target_push, forbidden_git_push, forbidden_provider_call};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn provider_calls_that_merge_approve_or_automate_a_merge_are_forbidden() {
    for call in [
        ("gh", vec!["pr", "merge", "12"]),
        ("gh", vec!["pr", "merge", "12", "--auto"]),
        ("/usr/bin/gh", vec!["--repo", "o/r", "pr", "merge", "12"]),
        ("glab", vec!["mr", "merge", "3"]),
        ("glab", vec!["mr", "approve", "3"]),
        ("gh", vec!["pr", "review", "12", "--approve"]),
        ("gh", vec!["api", "-X", "PUT", "repos/o/r/pulls/12/merge"]),
        (
            "gh",
            vec!["api", "--method=PUT", "repos/o/r/pulls/12/merge"],
        ),
        (
            "glab",
            vec![
                "api",
                "--method",
                "PUT",
                "projects/1/merge_requests/3/merge",
            ],
        ),
        (
            "glab",
            vec!["api", "projects/1/merge_requests/3/approve", "-X", "POST"],
        ),
        ("gh", vec!["pr", "edit", "12", "--enable-auto-merge"]),
    ] {
        let verdict = forbidden_provider_call(call.0, &args(&call.1));
        assert!(
            verdict.is_some(),
            "{} {:?} must be forbidden",
            call.0,
            call.1
        );
    }
}

#[test]
fn creating_listing_and_viewing_reviews_stays_allowed() {
    for call in [
        (
            "gh",
            vec![
                "pr",
                "create",
                "--title",
                "merge strategy notes",
                "--head",
                "feat",
            ],
        ),
        ("gh", vec!["pr", "list", "--state", "all"]),
        ("gh", vec!["pr", "view", "feat", "--json", "number,url"]),
        ("glab", vec!["mr", "view", "feat", "--output", "json"]),
        ("glab", vec!["mr", "create", "--title", "approve the plan"]),
        ("git", vec!["merge-base", "--is-ancestor", "a", "b"]),
    ] {
        assert_eq!(
            forbidden_provider_call(call.0, &args(&call.1)),
            None,
            "{} {:?}",
            call.0,
            call.1
        );
    }
}

#[test]
fn pushing_to_a_protected_target_branch_is_forbidden_but_a_feature_branch_is_not() {
    let protected = args(&["main", "release"]);
    assert_eq!(
        forbidden_git_push(&args(&["push", "origin", "feat/x"]), &protected),
        None
    );
    assert_eq!(
        forbidden_git_push(&args(&["push", "-u", "origin", "HEAD:feat/x"]), &protected),
        None
    );
    assert_eq!(
        forbidden_git_push(&args(&["fetch", "origin", "main"]), &protected),
        None
    );
    for bad in [
        vec!["push", "origin", "main"],
        vec!["push", "origin", "HEAD:main"],
        vec!["push", "origin", "feat:refs/heads/main"],
        vec!["push", "--force", "origin", "+HEAD:release"],
        vec!["push", "origin", "--delete", "main"],
        vec!["push", "origin", ":main"],
        vec!["push", "--mirror", "origin"],
        vec!["push", "--all", "origin"],
    ] {
        assert!(
            forbidden_git_push(&args(&bad), &protected).is_some(),
            "{bad:?}"
        );
    }
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn crate_sources(krate: &str) -> Vec<(PathBuf, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(krate)
        .join("src");
    let mut files = Vec::new();
    if dir.exists() {
        sources(&dir, &mut files);
    }
    files
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            (p, text)
        })
        .collect()
}

const MERGE_CAPABLE: [&str; 10] = [
    "\"merge\"",
    "\"approve\"",
    "\"--auto\"",
    "\"--admin\"",
    "merge_when_pipeline_succeeds",
    "pr merge",
    "mr merge",
    "/merge\"",
    "/approve\"",
    "enable-auto-merge",
];

/// Merge-local's one fast-forward of the base branch to the reviewed head: `--ff-only` cannot make
/// a merge commit, nothing is pushed, and no forge merges or approves anything.
/// The whole argument list, closing bracket included, so no argument (`--no-ff`) can be added to it.
const MERGE_LOCAL_FAST_FORWARD: &str =
    r#"&["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", &head_sha]"#;

/// The target pull's one fast-forward of a checked-out target to what was fetched from its remote:
/// `--ff-only` cannot make a merge commit, nothing is pushed, and no forge merges or approves anything.
/// The whole argument list, closing bracket included, so no argument (`--no-ff`) can be added to it.
const PULL_TARGET_FAST_FORWARD: &str =
    r#"&["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", to]"#;

/// The `orq run merge` subcommand's dispatch arm: it names the subcommand, which resumes a
/// merge-local run through merge-local's own fast-forward, and invokes no merge itself.
/// The whole arm, handler included, so the name cannot be reused to dispatch to anything else.
const RUN_MERGE_DISPATCH: &str = r#"(Some("run"), Some("merge")) => run_merge(&args[2..]),"#;

/// The web's "Set aside my changes and merge": it runs `orq run merge <run> --set-aside`, which
/// resumes a merge-local run through merge-local's own fast-forward, and invokes no merge itself.
/// The whole call, so the arguments cannot be changed and nothing but `orq run` is invoked.
const RUN_MERGE_SET_ASIDE: &str = r#"self.carry_on(run, &["merge", run, "--set-aside"], repo)"#;

/// The characters no space is kept next to by `layout_free`.
const TIGHT: [char; 9] = ['(', ')', '[', ']', '{', '}', ',', ';', '.'];

/// `text` without its layout, so the guard reads code the same however rustfmt lays it out: each
/// run of whitespace becomes one space, no space is kept next to a bracket, comma, semicolon or
/// dot, and a comma before a closing bracket is dropped. No merge-capable text is lost by it, as
/// none holds whitespace but a single space between two words, or a comma.
fn layout_free(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() && !TIGHT.contains(&c) && !out.ends_with(TIGHT) {
            out.push(' ');
        }
        space = false;
        if matches!(c, ')' | ']') && out.ends_with(',') {
            out.pop();
        }
        out.push(c);
    }
    out
}

/// Whether the source `text` holds `code`, however either is laid out.
fn holds(text: &str, code: &str) -> bool {
    layout_free(text).contains(&layout_free(code))
}

/// The first merge-capable text in the source `text` of `path`, if any, however it is laid out.
/// Only merge-local's one fast-forward is allowed, once and only in merge_local.rs, the
/// `orq run merge` dispatch arm, once and only in orq-cli's main.rs, and the web's
/// `orq run merge --set-aside` call, once and only in orq-cli's remote_launch.rs; any other merge
/// text still counts.
fn merge_capable_text(path: &Path, text: &str) -> Option<&'static str> {
    let text = layout_free(text);
    let allowed = if path.ends_with("merge_local.rs") {
        Some(MERGE_LOCAL_FAST_FORWARD)
    } else if path.ends_with("orq-git/src/fetch.rs") {
        Some(PULL_TARGET_FAST_FORWARD)
    } else if path.ends_with("orq-cli/src/main.rs") {
        Some(RUN_MERGE_DISPATCH)
    } else if path.ends_with("orq-cli/src/remote_launch.rs") {
        Some(RUN_MERGE_SET_ASIDE)
    } else {
        None
    };
    let text = match allowed {
        Some(allowed) => text.replacen(&layout_free(allowed), "", 1),
        None => text,
    };
    MERGE_CAPABLE
        .into_iter()
        .find(|needle| text.contains(needle))
}

#[test]
fn only_merge_locals_one_fast_forward_of_the_base_branch_is_allowed() {
    let merge_local = Path::new("crates/orq-orchestrator/src/merge_local.rs");
    let fast_forward = r#"git_raw(&checkout, &["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", &head_sha])?;"#;
    assert_eq!(
        merge_capable_text(merge_local, fast_forward),
        None,
        "merge-local's fast-forward"
    );
    assert_eq!(
        merge_capable_text(
            Path::new("crates/orq-orchestrator/src/push_stage.rs"),
            fast_forward
        ),
        Some("\"merge\""),
        "anywhere else"
    );
    let twice = format!("{fast_forward}\n{fast_forward}");
    assert_eq!(
        merge_capable_text(merge_local, &twice),
        Some("\"merge\""),
        "a second one"
    );
    let merge_commit =
        format!("{fast_forward}\ngit_raw(&checkout, &[\"merge\", \"--no-ff\", &head_sha])?;");
    assert_eq!(
        merge_capable_text(merge_local, &merge_commit),
        Some("\"merge\""),
        "a merge that is not a fast-forward"
    );
    let no_ff = fast_forward.replace("\"--quiet\"", "\"--quiet\", \"--no-ff\"");
    assert_eq!(
        merge_capable_text(merge_local, &no_ff),
        Some("\"merge\""),
        "the fast-forward with an argument appended"
    );
    let pr_merge = format!("{fast_forward}\nlet call = \"gh pr merge\";");
    assert_eq!(
        merge_capable_text(merge_local, &pr_merge),
        Some("pr merge"),
        "other merge-capable text"
    );
}

#[test]
fn only_the_target_pulls_one_fast_forward_is_allowed_and_only_in_fetch() {
    let fetch = Path::new("crates/orq-git/src/fetch.rs");
    let fast_forward =
        r#"git(repo, &["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", to])"#;
    assert_eq!(
        merge_capable_text(fetch, fast_forward),
        None,
        "the target pull's fast-forward"
    );
    assert_eq!(
        merge_capable_text(Path::new("crates/orq-git/src/lib.rs"), fast_forward),
        Some("\"merge\""),
        "anywhere else"
    );
    let twice = format!("{fast_forward}\n{fast_forward}");
    assert_eq!(
        merge_capable_text(fetch, &twice),
        Some("\"merge\""),
        "a second one"
    );
    let no_ff = fast_forward.replace("\"--quiet\"", "\"--quiet\", \"--no-ff\"");
    assert_eq!(
        merge_capable_text(fetch, &no_ff),
        Some("\"merge\""),
        "the fast-forward with an argument appended"
    );
}

#[test]
fn only_the_run_merge_dispatch_arm_is_allowed_and_only_in_the_cli_main() {
    let main = Path::new("crates/orq-cli/src/main.rs");
    let dispatch = r#"        (Some("run"), Some("merge")) => run_merge(&args[2..]),"#;
    assert_eq!(
        merge_capable_text(main, dispatch),
        None,
        "the dispatch arm in main.rs"
    );
    assert_eq!(
        merge_capable_text(Path::new("crates/orq-cli/src/pipeline.rs"), dispatch),
        Some("\"merge\""),
        "anywhere else"
    );
    let twice = format!("{dispatch}\n{dispatch}");
    assert_eq!(
        merge_capable_text(main, &twice),
        Some("\"merge\""),
        "a second one"
    );
    let elsewhere =
        r#"        (Some("run"), Some("merge")) => git_raw(&cwd, &["merge", "--no-ff", &sha]),"#;
    assert_eq!(
        merge_capable_text(main, elsewhere),
        Some("\"merge\""),
        "the name dispatching to something else"
    );
}

#[test]
fn only_the_webs_run_merge_set_aside_call_is_allowed_and_only_in_remote_launch() {
    let launch = Path::new("crates/orq-cli/src/remote_launch.rs");
    let call = r#"        self.carry_on(run, &["merge", run, "--set-aside"], repo)"#;
    assert_eq!(
        merge_capable_text(launch, call),
        None,
        "the set-aside call in remote_launch.rs"
    );
    assert_eq!(
        merge_capable_text(Path::new("crates/orq-cli/src/pipeline.rs"), call),
        Some("\"merge\""),
        "anywhere else"
    );
    let twice = format!("{call}\n{call}");
    assert_eq!(
        merge_capable_text(launch, &twice),
        Some("\"merge\""),
        "a second one"
    );
    let no_ff = r#"        self.carry_on(run, &["merge", run, "--no-ff"], repo)"#;
    assert_eq!(
        merge_capable_text(launch, no_ff),
        Some("\"merge\""),
        "other arguments"
    );
    let git = r#"        git_raw(&cwd, &["merge", run, "--set-aside"])"#;
    assert_eq!(
        merge_capable_text(launch, git),
        Some("\"merge\""),
        "invoked through anything but carry_on"
    );
}

#[test]
fn an_allowlisted_form_split_over_lines_is_accepted_only_in_its_own_file() {
    let merge_local = Path::new("crates/orq-orchestrator/src/merge_local.rs");
    let fast_forward = "            let merged = git_raw(\n                &checkout,\n                &[\n                    \"merge\",\n                    \"--ff-only\",\n                    \"--no-overwrite-ignore\",\n                    \"--quiet\",\n                    &head_sha,\n                ],\n            )?;\n";
    assert_eq!(
        merge_capable_text(merge_local, fast_forward),
        None,
        "merge-local's fast-forward as rustfmt lays it out"
    );
    assert_eq!(
        merge_capable_text(
            Path::new("crates/orq-orchestrator/src/push_stage.rs"),
            fast_forward
        ),
        Some("\"merge\""),
        "anywhere else"
    );
    let fetch = Path::new("crates/orq-git/src/fetch.rs");
    let pull = "        let merged = git(\n            repo,\n            &[\"merge\", \"--ff-only\", \"--no-overwrite-ignore\", \"--quiet\", to],\n        )\n";
    assert_eq!(merge_capable_text(fetch, pull), None, "the target pull's");
    let launch = Path::new("crates/orq-cli/src/remote_launch.rs");
    let set_aside =
        "        self.carry_on(\n            run,\n            &[\"merge\", run, \"--set-aside\"],\n            repo,\n        )\n";
    assert_eq!(
        merge_capable_text(launch, set_aside),
        None,
        "the web's set-aside call"
    );
    let main = Path::new("crates/orq-cli/src/main.rs");
    let dispatch =
        "        (Some(\"run\"), Some(\"merge\")) =>\n            run_merge(&args[2..]),\n";
    assert_eq!(merge_capable_text(main, dispatch), None, "the dispatch arm");
}

#[test]
fn merge_capable_text_split_over_lines_is_still_reported() {
    let merge_local = Path::new("crates/orq-orchestrator/src/merge_local.rs");
    let no_ff = "        git_raw(\n            &checkout,\n            &[\n                \"merge\",\n                \"--no-ff\",\n                &head_sha,\n            ],\n        )?;\n";
    assert_eq!(
        merge_capable_text(
            Path::new("crates/orq-orchestrator/src/push_stage.rs"),
            no_ff
        ),
        Some("\"merge\""),
        "a merge call over several lines"
    );
    let fast_forward = "        git_raw(\n            &checkout,\n            &[\n                \"merge\",\n                \"--ff-only\",\n                \"--no-overwrite-ignore\",\n                \"--quiet\",\n                &head_sha,\n            ],\n        )?;\n";
    assert_eq!(
        merge_capable_text(merge_local, &format!("{fast_forward}{no_ff}")),
        Some("\"merge\""),
        "a second merge beside the allowlisted one"
    );
    let appended = fast_forward.replace(
        "                &head_sha,\n",
        "                &head_sha,\n                \"--no-ff\",\n",
    );
    assert_eq!(
        merge_capable_text(merge_local, &appended),
        Some("\"merge\""),
        "the fast-forward with an argument appended on its own line"
    );
    assert_eq!(
        merge_capable_text(
            Path::new("crates/orq-cli/src/pipeline.rs"),
            "let script = \"gh pr\n    merge 12\";"
        ),
        Some("pr merge"),
        "merge text broken over lines"
    );
}

#[test]
fn no_production_code_path_can_invoke_a_merge() {
    let mut seen = 0;
    for krate in [
        "orq-agents",
        "orq-cli",
        "orq-core",
        "orq-features",
        "orq-git",
        "orq-herdr",
        "orq-orchestrator",
    ] {
        for (path, text) in crate_sources(krate) {
            if path.ends_with("no_merge.rs") {
                continue; // the guard itself has to name what it forbids
            }
            seen += 1;
            if path.ends_with("merge_local.rs") {
                assert!(holds(&text, MERGE_LOCAL_FAST_FORWARD), "merge-local no longer has the fast-forward the allowlist names; drop the allowlist");
            }
            if path.ends_with("orq-git/src/fetch.rs") {
                assert!(holds(&text, PULL_TARGET_FAST_FORWARD), "the target pull no longer has the fast-forward the allowlist names; drop the allowlist");
            }
            if path.ends_with("orq-cli/src/remote_launch.rs") {
                assert!(holds(&text, RUN_MERGE_SET_ASIDE), "remote_launch no longer has the set-aside call the allowlist names; drop the allowlist");
            }
            if let Some(needle) = merge_capable_text(&path, &text) {
                panic!(
                    "{} contains the merge-capable text {needle}",
                    path.display()
                );
            }
        }
    }
    assert!(
        seen > 10,
        "the scan found only {seen} source files, so it is not looking where the code is"
    );
}

/// The files a target push may start from: `orq push` and the web's Push. Any call needs a
/// `TargetPush`, so a stage, the queue, a clean-up or a watchdog that built one would be found.
const TARGET_PUSH_STARTERS: [&str; 2] = [
    "orq-cli/src/push.rs",
    "orq-remote/src/projects/push_target.rs",
];

#[test]
fn only_the_person_started_push_commands_build_a_target_push_and_only_target_push_checks_its_refspec(
) {
    let mut starters = Vec::new();
    let mut checkers = Vec::new();
    let mut seen = 0;
    for krate in [
        "orq-agents",
        "orq-cli",
        "orq-core",
        "orq-features",
        "orq-git",
        "orq-herdr",
        "orq-orchestrator",
        "orq-remote",
    ] {
        for (path, text) in crate_sources(krate) {
            seen += 1;
            let name = path.to_string_lossy().replace('\\', "/");
            if text.contains("TargetPush {") {
                starters.push(name.clone());
            }
            if text.contains("allowed_target_push(") && !path.ends_with("no_merge.rs") {
                checkers.push(name);
            }
        }
    }
    assert!(seen > 10, "the scan found only {seen} source files");
    starters.sort();
    assert_eq!(starters.len(), TARGET_PUSH_STARTERS.len(), "{starters:?}");
    for (found, allowed) in starters.iter().zip(TARGET_PUSH_STARTERS) {
        assert!(
            found.ends_with(allowed),
            "{found} builds a target push; only {TARGET_PUSH_STARTERS:?} may"
        );
    }
    assert_eq!(checkers.len(), 1, "{checkers:?}");
    assert!(
        checkers[0].ends_with("orq-orchestrator/src/target_push.rs"),
        "{checkers:?}"
    );
}

#[test]
fn the_terminal_ui_exposes_no_approve_or_merge_control() {
    let mut seen = 0;
    for krate in ["orq-herdr"] {
        for (path, text) in crate_sources(krate) {
            seen += 1;
            let lower = text.to_lowercase();
            for needle in [
                "approve",
                "auto-merge",
                "automerge",
                "\"merge\"",
                "\"merge ",
                "merge now",
                "merge it",
            ] {
                assert!(
                    !lower.contains(needle),
                    "{} mentions the control {needle}",
                    path.display()
                );
            }
        }
    }
    assert!(seen > 0, "no UI source files were scanned");
}

#[test]
fn approval_and_auto_merge_flags_are_caught_in_short_and_assigned_forms() {
    for call in [
        ("gh", vec!["pr", "review", "12", "-a"]),
        ("gh", vec!["pr", "review", "-a", "12"]),
        ("gh", vec!["pr", "review", "12", "--approve=true"]),
        ("gh", vec!["pr", "edit", "12", "--enable-auto-merge=true"]),
        ("gh", vec!["pr", "view", "12", "--admin=true"]),
    ] {
        assert!(
            forbidden_provider_call(call.0, &args(&call.1)).is_some(),
            "{} {:?} must be forbidden",
            call.0,
            call.1
        );
    }
    // Commenting through the same subcommand stays allowed.
    assert_eq!(
        forbidden_provider_call(
            "gh",
            &args(&["pr", "review", "12", "--comment", "-b", "looks fine"])
        ),
        None
    );
}

#[test]
fn ordinary_text_that_mentions_automerge_is_not_a_graphql_mutation() {
    for call in [
        (
            "gh",
            vec![
                "pr",
                "create",
                "--title",
                "Fix automerge documentation",
                "--body",
                "mergePullRequest is a mutation",
            ],
        ),
        ("gh", vec!["repo", "view", "o/automerge"]),
        (
            "gh",
            vec![
                "api",
                "graphql",
                "-f",
                "query={ repository(name: \"automerge\") { id } }",
            ],
        ),
    ] {
        assert_eq!(
            forbidden_provider_call(call.0, &args(&call.1)),
            None,
            "{} {:?}",
            call.0,
            call.1
        );
    }
    // A real mutation through `api graphql` is still refused.
    let mutation = args(&[
        "api",
        "graphql",
        "-f",
        "query=mutation { mergePullRequest(input: {pullRequestId: \"x\"}) { clientMutationId } }",
    ]);
    assert!(forbidden_provider_call("gh", &mutation).is_some());
}

#[test]
fn implicit_matching_and_wildcard_pushes_are_forbidden_because_their_destinations_are_unknown() {
    let protected = args(&["main"]);
    for push in [
        vec!["push", "origin"],
        vec!["push"],
        vec!["push", "origin", ":"],
        vec!["push", "origin", "refs/heads/*:refs/heads/*"],
        vec!["push", "origin", "HEAD"],
        vec!["push", "origin", "feat:"],
        vec!["push", "--tags", "origin"],
    ] {
        assert!(
            forbidden_git_push(&args(&push), &protected).is_some(),
            "{push:?} must be forbidden"
        );
    }
    // An explicit single-branch destination stays allowed.
    assert_eq!(
        forbidden_git_push(
            &args(&[
                "push",
                "--no-follow-tags",
                "--",
                "origin",
                "abc123:refs/heads/fix--a"
            ]),
            &protected
        ),
        None
    );
}

#[test]
fn a_graphql_mutation_is_caught_wherever_the_endpoint_sits_among_the_options() {
    let mutation =
        "query=mutation { mergePullRequest(input: {pullRequestId: \"x\"}) { clientMutationId } }";
    for call in [
        vec!["api", "-f", mutation, "graphql"],
        vec!["api", "--raw-field", mutation, "graphql"],
        vec!["api", "--field", mutation, "graphql"],
        vec!["api", "graphql", "--field", mutation],
    ] {
        assert!(
            forbidden_provider_call("gh", &args(&call)).is_some(),
            "{call:?} must be forbidden"
        );
    }
}

#[test]
fn an_attached_short_option_value_is_not_mistaken_for_an_approval_flag() {
    for call in [
        vec!["pr", "review", "12", "--comment", "-bThanks"],
        vec!["-Rowner/repo-a", "pr", "review", "12", "--comment"],
        vec!["pr", "review", "12", "--comment", "-F", "notes.md"],
    ] {
        assert_eq!(
            forbidden_provider_call("gh", &args(&call)),
            None,
            "{call:?} must stay allowed"
        );
    }
    for call in [
        vec!["pr", "review", "12", "-a"],
        vec!["pr", "review", "12", "-ab", "x"],
        vec!["pr", "review", "-ca", "12"],
    ] {
        assert!(
            forbidden_provider_call("gh", &args(&call)).is_some(),
            "{call:?} must be forbidden"
        );
    }
}

#[test]
fn a_push_option_value_is_not_counted_as_the_remote_or_a_branch() {
    let protected = args(&["main"]);
    for push in [
        vec!["push", "-o", "ci.skip", "origin"],
        vec!["push", "--push-option", "ci.skip", "origin"],
        vec!["push", "--receive-pack", "git-receive-pack", "origin"],
        vec!["push", "--repo", "origin"],
        vec!["push", "-o", "ci.skip", "origin", "main"],
    ] {
        assert!(
            forbidden_git_push(&args(&push), &protected).is_some(),
            "{push:?} must be forbidden"
        );
    }
    for push in [
        vec!["push", "-o", "ci.skip", "origin", "feat/x"],
        vec!["push", "--push-option=ci.skip", "origin", "feat/x"],
    ] {
        assert_eq!(
            forbidden_git_push(&args(&push), &protected),
            None,
            "{push:?} must stay allowed"
        );
    }
}

#[test]
fn an_unrecognised_push_option_spelling_fails_closed() {
    let protected = args(&["main"]);
    for push in [
        vec!["push", "--push-opt", "ci.skip", "origin"],
        vec!["push", "--push-opt=ci.skip", "origin", "feat/x"],
        vec!["push", "-vo", "ci.skip", "origin"],
        vec!["push", "-ovalue", "origin", "feat/x"],
        vec!["push", "--rece", "x", "origin"],
        vec!["push", "--no-such-option", "origin", "feat/x"],
    ] {
        assert!(
            forbidden_git_push(&args(&push), &protected).is_some(),
            "{push:?} must be forbidden"
        );
    }
    for push in [
        vec!["push", "-u", "origin", "feat/x"],
        vec!["push", "-fu", "origin", "feat/x"],
        vec!["push", "--force-with-lease=feat/x:abc", "origin", "feat/x"],
        vec!["push", "--verbose", "--no-verify", "origin", "feat/x"],
    ] {
        assert_eq!(
            forbidden_git_push(&args(&push), &protected),
            None,
            "{push:?} must stay allowed"
        );
    }
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn the_person_started_target_push_allows_only_one_sha_refspec_without_force_or_multi_ref_forms() {
    let refspec = format!("{SHA}:refs/heads/main");
    // The one option it takes keeps a checkout's push.followTags from sending tags along.
    assert_eq!(
        allowed_target_push(
            &args(&["push", "--no-follow-tags", "origin", &refspec]),
            SHA,
            "main"
        ),
        Ok(())
    );
    assert!(
        allowed_target_push(&args(&["push", "origin", &refspec]), SHA, "main").is_err(),
        "without --no-follow-tags, tags could follow"
    );
    let forced = format!("+{refspec}");
    let other_branch = format!("{SHA}:refs/heads/release");
    let other_sha = "fedcba9876543210fedcba9876543210fedcba98:refs/heads/main".to_string();
    for bad in [
        vec![
            "push",
            "--no-follow-tags",
            "--force",
            "origin",
            refspec.as_str(),
        ],
        vec!["push", "--follow-tags", "origin", refspec.as_str()],
        vec!["push", "origin", "--no-follow-tags", refspec.as_str()],
        vec!["push", "--force", "origin", refspec.as_str()],
        vec!["push", "-f", "origin", refspec.as_str()],
        vec!["push", "--force-with-lease", "origin", refspec.as_str()],
        vec!["push", "--mirror", "origin"],
        vec!["push", "--all", "origin"],
        vec!["push", "--tags", "origin", refspec.as_str()],
        vec!["push", "origin", forced.as_str()],
        vec!["push", "origin", refspec.as_str(), "feat:refs/heads/feat"],
        vec!["push", "origin", "main"],
        vec!["push", "origin", "HEAD:refs/heads/main"],
        vec!["push", "origin", other_branch.as_str()],
        vec!["push", "origin", other_sha.as_str()],
        vec!["push", "--delete", "origin", "main"],
        vec!["push", "-o", "x", "origin", refspec.as_str()],
        vec!["push", "-", refspec.as_str()],
        vec!["fetch", "origin", refspec.as_str()],
        vec!["push", "origin"],
    ] {
        assert!(
            allowed_target_push(&args(&bad), SHA, "main").is_err(),
            "{bad:?} must be refused"
        );
    }
    assert!(
        allowed_target_push(
            &args(&["push", "origin", "HEAD:refs/heads/main"]),
            "HEAD",
            "main"
        )
        .is_err(),
        "the source must be a commit id"
    );
}
