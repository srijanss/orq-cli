//! The phone guide must only name commands and settings the code accepts.

use std::collections::BTreeSet;
use std::process::Command;

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn guide() -> String {
    std::fs::read_to_string(root().join("docs/remote-inbox.md"))
        .expect("docs/remote-inbox.md exists")
}

/// The usage line `orq` prints for an unknown command.
fn usage() -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_orq"))
        .arg("no-such-command")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr).trim_end().to_string()
}

#[test]
fn the_guide_is_linked_from_the_readme() {
    let readme = std::fs::read_to_string(root().join("README.md")).unwrap();
    assert!(readme.contains("docs/remote-inbox.md"));
}

#[test]
fn the_readme_and_the_guide_name_orq_serve_and_not_the_removed_remote_serve_or_a_read_only_page() {
    let readme = std::fs::read_to_string(root().join("README.md")).unwrap();
    for (name, text) in [("README.md", readme), ("docs/remote-inbox.md", guide())] {
        assert!(text.contains("orq serve"), "{name} names `orq serve`");
        assert!(
            !text.contains("orq remote serve"),
            "{name} still names the removed `orq remote serve`"
        );
        assert!(
            !text.to_lowercase().contains("read-only"),
            "{name} still calls the web read-only"
        );
    }
}

#[test]
fn the_guide_covers_what_the_web_does_and_both_sign_ins() {
    let guide = guide();
    for topic in ["Remote actions", "passkey", "token", "Reviews"] {
        assert!(guide.contains(topic), "the guide covers {topic}");
    }
}

#[test]
fn every_flag_on_a_documented_serve_command_is_one_the_command_accepts() {
    let guide = guide();
    let usage = usage();
    let commands: Vec<&str> = guide
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("orq serve"))
        .collect();
    assert!(!commands.is_empty(), "the guide shows the serve command");
    assert!(
        !usage.contains("orq remote serve"),
        "the usage no longer lists the removed `orq remote serve`: {usage}"
    );
    let serve_usage = usage
        .split(" | ")
        .find(|part| part.starts_with("orq serve"))
        .expect("usage lists orq serve");
    for command in commands {
        let flags: BTreeSet<&str> = command
            .split_whitespace()
            .filter(|word| word.starts_with("--"))
            .collect();
        assert!(flags.contains("--repo"), "{command}");
        for flag in flags {
            assert!(
                serve_usage.contains(flag),
                "{flag} is not accepted by `orq serve`: {serve_usage}"
            );
        }
    }
}

#[test]
fn the_documented_settings_and_files_exist() {
    let guide = guide();
    let settings =
        std::fs::read_to_string(root().join("crates/orq-orchestrator/src/run_settings.rs"))
            .unwrap();
    for name in ["remote_control", "ORQ_REMOTE_CONTROL"] {
        assert!(guide.contains(name), "the guide names {name}");
        assert!(
            settings.contains(&format!("\"{name}\"")),
            "{name} is not a setting"
        );
    }
    let inbox =
        std::fs::read_to_string(root().join("crates/orq-core/src/remote_inbox.rs")).unwrap();
    assert!(inbox.contains("\"remote-token\"") && guide.contains("remote-token"));
    for topic in ["chmod 600", "Tailscale", "rotate"] {
        assert!(guide.contains(topic), "the guide covers {topic}");
    }
}

#[test]
fn the_token_is_created_private_from_the_start_in_the_directory_the_server_reads() {
    let guide = guide();
    let steps: Vec<&str> = guide.lines().map(str::trim).collect();
    let position = |needle: &str| {
        steps
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("the guide shows {needle}"))
    };
    assert!(
        position("umask 077") < position("> \"$tmp\""),
        "umask comes before the file is written"
    );
    assert!(
        guide.contains("${XDG_CONFIG_HOME:-$HOME/.config}/orq"),
        "the directory follows XDG_CONFIG_HOME like the server"
    );
    assert!(
        !guide.contains("> ~/.config/orq/remote-token"),
        "no hard-coded directory is written to"
    );
}

#[test]
fn the_phone_sequence_listens_on_the_tailscale_address() {
    let guide = guide();
    assert!(
        guide.contains("tailscale ip -4"),
        "the guide shows how to find the address"
    );
    let listening = guide.lines().map(str::trim).any(|line| {
        line.starts_with("orq serve") && line.contains("--listen") && !line.contains("127.0.0.1")
    });
    assert!(
        listening,
        "a documented serve command listens on a non-loopback address"
    );
}

#[test]
fn the_token_is_written_to_a_fresh_file_and_renamed_over_the_old_one() {
    let guide = guide();
    let lines: Vec<&str> = guide.lines().map(str::trim).collect();
    let at = |needle: &str| {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("the guide shows {needle}"))
    };
    assert!(
        at("mktemp") < at("mv -f"),
        "a fresh file is made before it replaces the token"
    );
    assert!(
        lines[at("mktemp")].contains("$config_dir/"),
        "the fresh file is in the config directory"
    );
    assert!(
        !guide.contains("> \"$config_dir/remote-token\""),
        "the token is never written through the existing path"
    );
}

/// The `sh` block in the guide that creates the token, as the reader would run it.
fn token_snippet() -> String {
    let guide = guide();
    let block = guide
        .split("```sh\n")
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .find(|block| block.contains("remote-token"))
        .expect("the guide shows the token commands");
    block.to_string()
}

fn run_snippet(
    root: &std::path::Path,
    path_prefix: Option<&std::path::Path>,
) -> std::process::Output {
    let mut command = Command::new("sh");
    command.arg("-c").arg(token_snippet());
    command.env("XDG_CONFIG_HOME", root.join("config"));
    command.env("HOME", root.join("home"));
    if let Some(prefix) = path_prefix {
        command.env(
            "PATH",
            format!("{}:{}", prefix.display(), std::env::var("PATH").unwrap()),
        );
    }
    command.output().unwrap()
}

#[test]
fn the_documented_token_commands_replace_unsafe_tokens_and_keep_a_good_one_when_generation_fails() {
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    let base =
        orq_test_support::process_temp_dir().join(format!("orq-docs-token-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let fresh = |name: &str| {
        let root = base.join(name);
        std::fs::create_dir_all(root.join("config/orq")).unwrap();
        root
    };
    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().mode() & 0o777;
    let is_regular_private_token = |path: &std::path::Path| {
        let meta = std::fs::symlink_metadata(path).unwrap();
        meta.file_type().is_file()
            && mode(path) == 0o600
            && std::fs::read_to_string(path).unwrap().len() >= 32
    };

    // An existing token file that anyone can read.
    let root = fresh("loose");
    let token = root.join("config/orq/remote-token");
    std::fs::write(&token, "old").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(run_snippet(&root, None).status.success());
    assert!(is_regular_private_token(&token));

    // A symlink to a file and a symlink to a directory: replaced, targets untouched.
    let root = fresh("link-file");
    let (token, target) = (root.join("config/orq/remote-token"), root.join("elsewhere"));
    std::fs::write(&target, "keep").unwrap();
    symlink(&target, &token).unwrap();
    assert!(run_snippet(&root, None).status.success());
    assert!(is_regular_private_token(&token));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");

    let root = fresh("link-dir");
    let (token, target) = (root.join("config/orq/remote-token"), root.join("dir"));
    std::fs::create_dir_all(&target).unwrap();
    symlink(&target, &token).unwrap();
    assert!(run_snippet(&root, None).status.success());
    assert!(is_regular_private_token(&token));
    assert_eq!(
        std::fs::read_dir(&target).unwrap().count(),
        0,
        "nothing was moved into the linked directory"
    );

    // A failing generator leaves a working token alone and no stray files.
    let root = fresh("failing");
    let token = root.join("config/orq/remote-token");
    std::fs::write(&token, "a-working-token-0123456789abcdef0123456789").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let fake = root.join("fakebin");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::write(fake.join("head"), "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(fake.join("head"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !run_snippet(&root, Some(&fake)).status.success(),
        "a failed generation is reported"
    );
    assert_eq!(
        std::fs::read_to_string(&token).unwrap(),
        "a-working-token-0123456789abcdef0123456789"
    );
    assert_eq!(
        std::fs::read_dir(root.join("config/orq")).unwrap().count(),
        1,
        "no temporary file is left"
    );
}

#[test]
fn a_generator_that_prints_then_fails_or_a_directory_at_the_token_path_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let base = orq_test_support::process_temp_dir()
        .join(format!("orq-docs-token-edge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let fresh = |name: &str| {
        let root = base.join(name);
        std::fs::create_dir_all(root.join("config/orq")).unwrap();
        root
    };

    // head prints plenty and then fails: the working token stays.
    let root = fresh("noisy-failure");
    let token = root.join("config/orq/remote-token");
    std::fs::write(&token, "a-working-token-0123456789abcdef0123456789").unwrap();
    let fake = root.join("fakebin");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::write(fake.join("head"), "#!/bin/sh\nprintf '%064d' 0\nexit 1\n").unwrap();
    std::fs::set_permissions(fake.join("head"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!run_snippet(&root, Some(&fake)).status.success());
    assert_eq!(
        std::fs::read_to_string(&token).unwrap(),
        "a-working-token-0123456789abcdef0123456789"
    );
    assert_eq!(
        std::fs::read_dir(root.join("config/orq")).unwrap().count(),
        1,
        "no temporary file is left"
    );

    // A real directory at the token path: refused, nothing moved into it, nothing left behind.
    let root = fresh("directory");
    let token = root.join("config/orq/remote-token");
    std::fs::create_dir_all(&token).unwrap();
    assert!(!run_snippet(&root, None).status.success());
    assert_eq!(std::fs::read_dir(&token).unwrap().count(), 0);
    assert_eq!(
        std::fs::read_dir(root.join("config/orq")).unwrap().count(),
        1,
        "no temporary file is left"
    );
}

/// Documented command lines that start with `prefix`, trimmed.
fn commands_starting<'a>(guide: &'a str, prefix: &str) -> Vec<&'a str> {
    guide
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(prefix))
        .collect()
}

#[test]
fn the_guide_explains_https_with_tailscale_serve_the_host_name_and_the_first_passkey() {
    let guide = guide();
    for topic in [
        "tailscale serve",
        "HTTPS",
        "--passkey-host",
        "first passkey",
        "signed in",
        "orq remote passkey remove",
    ] {
        assert!(guide.contains(topic), "the guide covers {topic}");
    }
    let serve = commands_starting(&guide, "tailscale serve");
    assert!(
        !serve.is_empty(),
        "the guide shows the tailscale serve command"
    );
    let with_host = commands_starting(&guide, "orq serve");
    assert!(
        with_host
            .iter()
            .any(|line| line.contains("--passkey-host") && line.contains("ts.net")),
        "a documented orq serve names the passkey host"
    );
    assert!(
        with_host
            .iter()
            .any(|line| line.contains("--no-loopback-token")),
        "the guide shows switching the token off on this machine"
    );
}

/// Whether `usage` lists this documented command: every `--flag` is an exact flag of the usage part
/// it starts, and a passkey command has exactly the shape `list` or `remove <label>`.
fn command_is_accepted(command: &str, usage: &str) -> bool {
    let start = if command.starts_with("orq serve") {
        "orq serve"
    } else {
        "orq remote passkey"
    };
    let parts: Vec<&str> = usage
        .split(" | ")
        .filter(|part| part.starts_with(start))
        .collect();
    let listed = |text: &str| parts.iter().any(|part| *part == text);
    let words: Vec<&str> = command.split_whitespace().collect();
    if command.starts_with("orq serve") {
        let accepted: BTreeSet<&str> = parts
            .iter()
            .flat_map(|part| part.split(|c: char| c.is_whitespace() || "[]".contains(c)))
            .filter(|word| word.starts_with("--"))
            .collect();
        return words
            .iter()
            .filter(|word| word.starts_with("--"))
            .all(|flag| accepted.contains(flag));
    }
    match words.as_slice() {
        ["orq", "remote", "passkey", "list"] => listed("orq remote passkey list"),
        ["orq", "remote", "passkey", "remove", label] => {
            !label.starts_with('-') && listed("orq remote passkey remove <label>")
        }
        _ => false,
    }
}

#[test]
fn every_documented_serve_flag_and_passkey_command_is_one_the_cli_accepts() {
    let guide = guide();
    let usage = usage();
    let serve = commands_starting(&guide, "orq serve");
    let passkey = commands_starting(&guide, "orq remote passkey");
    assert!(
        passkey.iter().any(|c| c.ends_with("list"))
            && passkey.iter().any(|c| c.contains("remove ")),
        "list and remove are both shown"
    );
    for command in serve.into_iter().chain(passkey) {
        assert!(
            command_is_accepted(command, &usage),
            "`{command}` is not accepted by the CLI usage: {usage}"
        );
    }
}

#[test]
fn the_command_check_refuses_prefixes_unknown_subcommands_and_wrong_arguments() {
    let usage = usage();
    for good in [
        "orq serve --repo . --passkey-host a.b.ts.net --no-loopback-token",
        "orq remote passkey list",
        "orq remote passkey remove phone",
    ] {
        assert!(command_is_accepted(good, &usage), "{good}");
    }
    for bad in [
        "orq serve --passkey",
        "orq serve --no-loopback",
        "orq serve --repo . --nonsense",
        "orq remote passkey reset",
        "orq remote passkey",
        "orq remote passkey remove",
        "orq remote passkey remove a b",
        "orq remote passkey list extra",
        "orq remote passkey remove --all",
    ] {
        assert!(!command_is_accepted(bad, &usage), "{bad}");
    }
}

#[test]
fn the_foreground_server_and_the_tailscale_proxy_are_in_separate_blocks_with_a_second_terminal_named(
) {
    let guide = guide();
    let blocks: Vec<&str> = guide
        .split("```sh\n")
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .collect();
    let serving: Vec<&&str> = blocks
        .iter()
        .filter(|block| block.contains("orq serve"))
        .collect();
    assert!(!serving.is_empty());
    for block in serving {
        assert!(
            !block.contains("tailscale serve"),
            "`orq serve` runs until interrupted, so a command after it never runs:\n{block}"
        );
    }
    assert!(
        blocks.iter().any(|block| block.contains("tailscale serve")),
        "the proxy command is shown"
    );
    assert!(
        guide.contains("second terminal"),
        "the guide says the proxy is started from a second terminal"
    );
}
