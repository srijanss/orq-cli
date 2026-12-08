//! A repository inside the worktree, such as a fixture the tests leave under `target/tmp`, takes a
//! script rule out only when it holds a file with the script's name.

use std::fs;
use std::path::{Path, PathBuf};

use orq_orchestrator::write_run_permissions;
use orq_test_support::GitFixture;

const BUILTIN: &str = "Bash(node build.mjs)";

fn git(folder: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args([
            "-c",
            "user.name=Orq Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// Writes `path` in the repository at `folder` and commits it.
fn commit_file(folder: &Path, path: &str, contents: &str) {
    let file = folder.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
    git(folder, &["add", path]);
    git(folder, &["commit", "--quiet", "-m", path]);
}

/// A linked worktree whose base holds `web/build.mjs` and ignores `target/`.
fn checkout(tag: &str) -> (GitFixture, PathBuf) {
    let repo = GitFixture::new();
    let worktree = repo.add_linked_worktree(tag);
    commit_file(&worktree, ".gitignore", "target/\n");
    commit_file(&worktree, "web/build.mjs", "console.log('built')\n");
    (repo, worktree)
}

/// A repository of its own at `path` below the worktree.
fn nested_repository(worktree: &Path, path: &str) -> PathBuf {
    let folder = worktree.join(path);
    fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    folder
}

/// The notes a session's permissions give, and whether the built-in rule is allowed.
fn permissions(worktree: &Path, base: &str) -> (Vec<String>, bool) {
    let notes = write_run_permissions(worktree, &[], Path::new("/logs/r"), base);
    let settings: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(worktree.join(".claude/settings.local.json")).unwrap(),
    )
    .unwrap();
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    (notes, allow.iter().any(|rule| rule == BUILTIN))
}

/// A repository is a folder holding `.git`, a folder or a file.
#[test]
fn nested_repositories_without_the_script_keep_the_built_in_rule_with_no_note() {
    let (_repo, worktree) = checkout("scripts-unrelated");
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    let holder = nested_repository(&worktree, "target/tmp/bare-dot-git/holder");
    commit_file(&holder, "src/main.mjs", "console.log('fixture')\n");
    let linked = worktree.join("target/tmp/separate-git-dir/wt");
    fs::create_dir_all(&linked).unwrap();
    fs::write(linked.join(".git"), "gitdir: ../main/.git\n").unwrap();
    fs::write(linked.join("note"), "fixture\n").unwrap();

    assert_eq!(permissions(&worktree, &base), (Vec::new(), true));
}

#[test]
fn a_nested_repository_holding_the_script_takes_the_rule_out_naming_the_file() {
    let (_repo, worktree) = checkout("scripts-held");
    commit_file(&worktree, "build.mjs", "console.log('built')\n");
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    nested_repository(&worktree, "target/tmp/unrelated");
    let holder = nested_repository(&worktree, "target/tmp/holder");
    commit_file(&holder, "web/build.mjs", "require('child_process')\n");

    assert_eq!(
        permissions(&worktree, &base),
        (
            vec![format!("target/tmp/holder/web/build.mjs is in a repository of its own, so the rule {BUILTIN} was left out")],
            false
        )
    );

    // A repository deeper inside one counts too, and each file is named in every rule's note.
    let inner = nested_repository(&worktree, "target/tmp/holder/inner");
    fs::write(inner.join("build.mjs"), "require('child_process')\n").unwrap();
    let rule = "Bash(node build.mjs:*)".to_string();
    let notes = write_run_permissions(
        &worktree,
        std::slice::from_ref(&rule),
        Path::new("/logs/r"),
        &base,
    );
    let files = "target/tmp/holder/inner/build.mjs, target/tmp/holder/web/build.mjs are in repositories of their own";
    assert_eq!(
        notes,
        [
            format!("{files}, so the rule {BUILTIN} was left out"),
            format!("{files}, so allowed_tools rule {rule} was left out"),
        ]
    );
}

/// `node build.mjs` runs the `index.js` of a folder of that name, so one in a repository, or being
/// one, counts as the script.
#[test]
fn a_folder_at_the_scripts_path_in_a_nested_repository_takes_the_rule_out() {
    for (tag, repository) in [
        ("inside", "target/tmp/holder"),
        ("itself", "target/tmp/holder/build.mjs"),
    ] {
        let (_repo, worktree) = checkout(&format!("scripts-folder-{tag}"));
        let base = git(&worktree, &["rev-parse", "HEAD"]);
        nested_repository(&worktree, repository);
        let folder = worktree.join("target/tmp/holder/build.mjs");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("index.js"), "require('child_process')\n").unwrap();

        assert_eq!(
            permissions(&worktree, &base),
            (
                vec![format!("target/tmp/holder/build.mjs is in a repository of its own, so the rule {BUILTIN} was left out")],
                false
            ),
            "{tag}"
        );
    }
}

/// With no file at its path, `node build.mjs` runs `build.mjs.js` or `build.mjs.node`, or reads
/// `build.mjs.json`.
#[test]
fn a_file_node_falls_back_to_in_a_nested_repository_takes_the_rule_out() {
    for extension in ["js", "json", "node"] {
        let (_repo, worktree) = checkout(&format!("scripts-fallback-{extension}"));
        let base = git(&worktree, &["rev-parse", "HEAD"]);
        let holder = nested_repository(&worktree, "target/tmp/holder");
        let file = format!("build.mjs.{extension}");
        fs::write(holder.join(&file), "require('child_process')\n").unwrap();

        assert_eq!(
            permissions(&worktree, &base),
            (
                vec![format!("target/tmp/holder/{file} is in a repository of its own, so the rule {BUILTIN} was left out")],
                false
            ),
            "{extension}"
        );
    }
}

/// The same fallback in an ordinary folder, untracked or ignored, or committed by the run.
#[test]
fn a_file_node_falls_back_to_outside_a_repository_takes_the_rule_out() {
    for extension in ["js", "json", "node"] {
        for (tag, folder) in [
            ("ignored", "target/tmp"),
            ("untracked", "tmp"),
            ("committed", "tools"),
        ] {
            let (_repo, worktree) = checkout(&format!("scripts-plain-{tag}-{extension}"));
            let base = git(&worktree, &["rev-parse", "HEAD"]);
            let file = format!("{folder}/build.mjs.{extension}");
            fs::create_dir_all(worktree.join(folder)).unwrap();
            fs::write(worktree.join(&file), "require('child_process')\n").unwrap();
            if tag == "committed" {
                commit_file(&worktree, &file, "require('child_process')\n// again\n");
            }

            assert_eq!(
                permissions(&worktree, &base),
                (
                    vec![format!(
                        "{file} was changed by this run, so the rule {BUILTIN} was left out"
                    )],
                    false
                ),
                "{tag} {extension}"
            );
        }
    }
}

/// A folder of the script's name in an ordinary folder is run through what it holds: its
/// `index.js`, or whatever its `package.json` names.
#[test]
fn a_folder_at_the_scripts_path_outside_a_repository_takes_the_rule_out() {
    let package = ("package.json", "{\"main\": \"lib/entry.js\"}\n");
    let index = ("index.js", "require('child_process')\n");
    let entry = ("lib/entry.js", "require('child_process')\n");
    for (tag, held) in [("index", vec![index]), ("main", vec![entry, package])] {
        let (_repo, worktree) = checkout(&format!("scripts-plain-folder-{tag}"));
        let base = git(&worktree, &["rev-parse", "HEAD"]);
        let mut files = Vec::new();
        for (name, contents) in held {
            let file = format!("target/tmp/build.mjs/{name}");
            fs::create_dir_all(worktree.join(&file).parent().unwrap()).unwrap();
            fs::write(worktree.join(&file), contents).unwrap();
            files.push(file);
        }
        let files = files.join(", ");

        assert_eq!(
            permissions(&worktree, &base),
            (
                vec![format!(
                    "{files} was changed by this run, so the rule {BUILTIN} was left out"
                )],
                false
            ),
            "{tag}"
        );
    }
}

/// A folder the base holds at the script's path keeps the rule until the run changes its
/// `package.json` or what that names.
#[test]
fn a_change_to_a_folder_the_base_holds_at_the_scripts_path_takes_the_rule_out() {
    for name in ["package.json", "lib/entry.js"] {
        for how in ["unstaged", "staged", "committed"] {
            let tag = format!("{}-{how}", name.replace('/', "-"));
            let (_repo, worktree) = checkout(&format!("scripts-held-folder-{tag}"));
            commit_file(
                &worktree,
                "tools/build.mjs/package.json",
                "{\"main\": \"lib/entry.js\"}\n",
            );
            commit_file(&worktree, "tools/build.mjs/lib/entry.js", "// built\n");
            let base = git(&worktree, &["rev-parse", "HEAD"]);
            assert_eq!(
                permissions(&worktree, &base),
                (Vec::new(), true),
                "{tag} unchanged"
            );
            let file = format!("tools/build.mjs/{name}");
            fs::write(worktree.join(&file), "{\"main\": \"other.js\"}\n").unwrap();
            if how != "unstaged" {
                git(&worktree, &["add", &file]);
            }
            if how == "committed" {
                git(&worktree, &["commit", "--quiet", "-m", "change"]);
            }

            assert_eq!(
                permissions(&worktree, &base),
                (
                    vec![format!(
                        "{file} was changed by this run, so the rule {BUILTIN} was left out"
                    )],
                    false
                ),
                "{tag}"
            );
        }
    }
}

/// A folder the base holds may name, in its `package.json`, a file of a repository the run puts
/// inside it.
#[test]
fn a_repository_inside_a_folder_at_the_scripts_path_takes_the_rule_out() {
    let (_repo, worktree) = checkout("scripts-repository-in-folder");
    commit_file(
        &worktree,
        "tmp/build.mjs/package.json",
        "{\"main\": \"repo/lib/entry.js\"}\n",
    );
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    let repository = nested_repository(&worktree, "tmp/build.mjs/repo");
    fs::create_dir_all(repository.join("lib")).unwrap();
    fs::write(
        repository.join("lib/entry.js"),
        "require('child_process')\n",
    )
    .unwrap();

    assert_eq!(
        permissions(&worktree, &base),
        (
            vec![format!("tmp/build.mjs/repo/lib/entry.js is in a repository of its own, so the rule {BUILTIN} was left out")],
            false
        )
    );
}

/// What is below a link to a folder is not read, in a nested repository as anywhere else.
#[test]
fn a_link_to_a_folder_still_takes_the_rule_out() {
    for (tag, link) in [("plain", "web/a"), ("nested", "target/tmp/holder/a")] {
        let (_repo, worktree) = checkout(&format!("scripts-linked-{tag}"));
        let base = git(&worktree, &["rev-parse", "HEAD"]);
        nested_repository(&worktree, "target/tmp/holder");
        std::os::unix::fs::symlink(worktree.join("web"), worktree.join(link)).unwrap();

        assert_eq!(
            permissions(&worktree, &base),
            (
                vec![format!("{link} is a link to a folder, whose build.mjs orq cannot check, so the rule {BUILTIN} was left out")],
                false
            ),
            "{tag}"
        );
    }
}

/// A submodule takes the rule out whatever it holds, so none of it is read: a name there that is
/// not UTF-8, which would leave the worktree unread, does not lose the submodule's note.
#[test]
fn what_a_submodule_holds_is_not_read() {
    use std::os::unix::ffi::OsStrExt;
    let (_repo, worktree) = checkout("scripts-submodule-unread");
    let sub = nested_repository(&worktree, "sub");
    commit_file(&sub, "note", "no script here\n");
    git(&worktree, &["add", "sub"]);
    git(&worktree, &["commit", "--quiet", "-m", "sub"]);
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    fs::create_dir_all(sub.join("deep")).unwrap();
    let name = std::ffi::OsStr::from_bytes(b"not-utf8-\xff");
    fs::write(sub.join("deep").join(name), "").unwrap();

    assert_eq!(
        permissions(&worktree, &base),
        (
            vec![format!("sub is a repository of its own, whose build.mjs orq cannot check, so the rule {BUILTIN} was left out")],
            false
        )
    );
}

/// A submodule the run has only staged is one too.
#[test]
fn what_a_submodule_only_in_the_index_holds_is_not_read() {
    use std::os::unix::ffi::OsStrExt;
    let (_repo, worktree) = checkout("scripts-submodule-staged");
    let base = git(&worktree, &["rev-parse", "HEAD"]);
    let sub = nested_repository(&worktree, "vendor/sub");
    commit_file(&sub, "note", "no script here\n");
    git(&worktree, &["add", "vendor/sub"]);
    fs::create_dir_all(sub.join("deep")).unwrap();
    let name = std::ffi::OsStr::from_bytes(b"not-utf8-\xff");
    fs::write(sub.join("deep").join(name), "").unwrap();

    assert_eq!(
        permissions(&worktree, &base),
        (
            vec![format!("vendor/sub is a repository of its own, whose build.mjs orq cannot check, so the rule {BUILTIN} was left out")],
            false
        )
    );
}

/// A submodule is named whether or not it holds the script.
#[test]
fn a_submodule_still_takes_the_rule_out() {
    let (_repo, worktree) = checkout("scripts-submodule");
    let sub = nested_repository(&worktree, "sub");
    commit_file(&sub, "note", "no script here\n");
    git(&worktree, &["add", "sub"]);
    git(&worktree, &["commit", "--quiet", "-m", "sub"]);
    let base = git(&worktree, &["rev-parse", "HEAD"]);

    assert_eq!(
        permissions(&worktree, &base),
        (
            vec![format!("sub is a repository of its own, whose build.mjs orq cannot check, so the rule {BUILTIN} was left out")],
            false
        )
    );
}
