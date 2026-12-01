//! The immutable human-only merge rule. Orq may push feature branches and open
//! reviews, but never merges, approves, automates a merge or updates a protected
//! branch. These checks are pure so every launcher can ask them before running
//! anything, and `tests/no_merge.rs` scans the code base for the same texts.

use std::path::Path;

const PROVIDER_PROGRAMS: [&str; 2] = ["gh", "glab"];
const FORBIDDEN_SUBCOMMANDS: [&str; 2] = ["merge", "approve"];
const FORBIDDEN_FLAGS: [&str; 6] = [
    "--approve",
    "--auto",
    "--admin",
    "--enable-auto-merge",
    "--auto-merge",
    "--when-pipeline-succeeds",
];
const FORBIDDEN_API_SUFFIXES: [&str; 3] = ["/merge", "/approve", "/auto-merge"];
const FORBIDDEN_GRAPHQL: [&str; 4] = [
    "mergepullrequest",
    "enablepullrequestautomerge",
    "approvepullrequest",
    "automerge",
];
/// Flags of the provider CLIs whose next argument is a value, not a subcommand.
const VALUE_FLAGS: [&str; 8] = [
    "--repo",
    "-R",
    "--hostname",
    "-H",
    "--method",
    "-X",
    "--header",
    "-F",
];

/// Options of the push command whose next argument is their value.
const PUSH_VALUE_OPTIONS: [&str; 5] = ["-o", "--push-option", "--receive-pack", "--exec", "--repo"];

/// Options that take no value and cannot change which refs are pushed.
const PUSH_PLAIN_OPTIONS: [&str; 17] = [
    "--set-upstream",
    "--force",
    "--force-with-lease",
    "--no-follow-tags",
    "--follow-tags",
    "--dry-run",
    "--verbose",
    "--quiet",
    "--no-verify",
    "--verify",
    "--atomic",
    "--progress",
    "--tags",
    "--delete",
    "--porcelain",
    "--mirror",
    "--all",
];
/// Single-letter forms of the plain options, which may be clustered (`-fu`).
const PUSH_PLAIN_SHORT: &str = "ufnvqd";

/// Git accepts abbreviated long options and short clusters, so anything not
/// spelled exactly as listed is refused rather than guessed at.
fn known_push_option(arg: &str) -> bool {
    if PUSH_VALUE_OPTIONS.contains(&arg) {
        return true;
    }
    if let Some(long) = arg.strip_prefix("--") {
        let name = long.split('=').next().unwrap_or(long);
        let name = format!("--{name}");
        return PUSH_PLAIN_OPTIONS.contains(&name.as_str())
            || (arg.contains('=') && PUSH_VALUE_OPTIONS.contains(&name.as_str()));
    }
    arg.len() > 1 && arg[1..].chars().all(|flag| PUSH_PLAIN_SHORT.contains(flag))
}

fn program_name(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

/// Whether a short-option cluster (without its dash) contains `a`. Parsing stops
/// at an option that takes a value, since the rest of the cluster is that value.
fn short_cluster_approves(cluster: &str) -> bool {
    for flag in cluster.chars() {
        match flag {
            'a' => return true,
            'b' | 'F' | 'R' | 'H' | 'X' => return false,
            _ => {}
        }
    }
    false
}

/// Why a call to a Git provider CLI is forbidden, or `None` when it is allowed.
pub fn forbidden_provider_call(program: &str, args: &[String]) -> Option<&'static str> {
    if !PROVIDER_PROGRAMS.contains(&program_name(program)) {
        return None;
    }
    let mut positionals = Vec::new();
    let mut short_approve = false;
    let mut skip_value = false;
    for arg in args {
        if std::mem::take(&mut skip_value) {
            continue;
        }
        // `--flag=value` is the same flag as `--flag`.
        let name = arg.split('=').next().unwrap_or(arg);
        if FORBIDDEN_FLAGS.contains(&name) {
            return Some("a provider flag that approves or automates a merge");
        }
        if arg.starts_with("--method=") || arg.starts_with("--repo=") {
            continue;
        }
        if arg.starts_with('-') {
            if !arg.starts_with("--") {
                short_approve |= short_cluster_approves(&arg[1..]);
            }
            skip_value = VALUE_FLAGS.contains(&arg.as_str());
            continue;
        }
        positionals.push(arg.as_str());
    }
    if positionals
        .get(1)
        .is_some_and(|sub| FORBIDDEN_SUBCOMMANDS.contains(sub))
        && matches!(positionals[0], "pr" | "mr")
    {
        return Some("a provider subcommand that merges or approves");
    }
    // `-a` is the short form of `gh pr review --approve`, alone or clustered (`-ab`).
    if positionals.starts_with(&["pr", "review"]) && short_approve {
        return Some("a provider flag that approves or automates a merge");
    }
    if positionals.first() == Some(&"api") {
        for arg in &positionals[1..] {
            let path = arg.split('?').next().unwrap_or(arg).trim_end_matches('/');
            if FORBIDDEN_API_SUFFIXES
                .iter()
                .any(|suffix| path.ends_with(suffix))
            {
                return Some("a provider API endpoint that merges or approves");
            }
        }
    }
    // Only a GraphQL mutation can merge; titles, bodies and queries may mention the words freely.
    if positionals.first() == Some(&"api") && positionals.contains(&"graphql") {
        let joined = args.join(" ").to_lowercase();
        if joined.contains("mutation")
            && FORBIDDEN_GRAPHQL
                .iter()
                .any(|needle| joined.contains(needle))
        {
            return Some("a provider GraphQL mutation that merges or approves");
        }
    }
    None
}

/// Whether `args` (the arguments after `git`) are the one push of a target branch a person asks
/// for themselves (`orq push`, or Push on the web): exactly
/// `push --no-follow-tags <remote> <sha>:refs/heads/<branch>`, with the commit id they confirmed as
/// the source. `--no-follow-tags`, which keeps a checkout's `push.followTags` from sending tags along,
/// is the only option accepted, so nothing can force, delete, mirror or push tags or more refs. Only that command path calls this; every other push
/// goes through [`forbidden_git_push`], which keeps refusing target branches.
pub fn allowed_target_push(args: &[String], sha: &str, branch: &str) -> Result<(), &'static str> {
    let commit_id =
        (sha.len() == 40 || sha.len() == 64) && sha.chars().all(|c| c.is_ascii_hexdigit());
    if !commit_id {
        return Err("the commit to push is not a commit id");
    }
    let plain_branch = !branch.is_empty()
        && !branch.starts_with('-')
        && branch
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    if !plain_branch {
        return Err("the branch to push is not a plain branch name");
    }
    let [push, no_follow_tags, remote, refspec] = args else {
        return Err(
            "a target push is --no-follow-tags, one remote and one refspec, with no other options",
        );
    };
    if push != "push" {
        return Err("not a push");
    }
    if no_follow_tags != "--no-follow-tags" {
        return Err("a target push sends no tags along");
    }
    if remote.is_empty()
        || remote.starts_with('-')
        || !remote
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("a target push names its remote plainly");
    }
    if *refspec != format!("{sha}:refs/heads/{branch}") {
        return Err(
            "a target push updates only the branch, from the confirmed commit, without force",
        );
    }
    Ok(())
}

/// Why a push (the arguments after `git`) is forbidden, or `None`. A push may
/// only update feature branches: never a protected target branch, and never
/// every ref at once.
pub fn forbidden_git_push(args: &[String], protected: &[String]) -> Option<&'static str> {
    if args.first().map(String::as_str) != Some("push") {
        return None;
    }
    if args.iter().any(|arg| arg == "--mirror" || arg == "--all") {
        return Some("a push of every ref");
    }
    // Options that take their value as the next argument must not have it counted as the remote or a refspec.
    let mut operands = Vec::new();
    let mut skip_value = false;
    let mut options_ended = false;
    for arg in &args[1..] {
        if std::mem::take(&mut skip_value) {
            continue;
        }
        if !options_ended && arg == "--" {
            options_ended = true;
        } else if !options_ended && arg.starts_with('-') {
            if !known_push_option(arg) {
                return Some("a push option whose spelling is not recognised");
            }
            skip_value = PUSH_VALUE_OPTIONS.contains(&arg.as_str());
        } else {
            operands.push(arg);
        }
    }
    let mut positionals = operands.into_iter();
    let _remote = positionals.next();
    let mut explicit = 0;
    for refspec in positionals {
        let refspec = refspec.trim_start_matches('+');
        // The destination of these depends on configuration or expansion, so it cannot be checked.
        if refspec == "HEAD" || refspec.contains('*') || refspec.ends_with(':') {
            return Some("a push whose destination branches cannot be determined");
        }
        explicit += 1;
        let destination = refspec.rsplit(':').next().unwrap_or(refspec);
        let branch = destination
            .strip_prefix("refs/heads/")
            .unwrap_or(destination);
        if protected.iter().any(|name| name == branch) {
            return Some("a push to a protected target branch");
        }
    }
    if explicit == 0 {
        return Some("a push without an explicit branch to update");
    }
    None
}
