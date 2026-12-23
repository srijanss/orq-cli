# Installing orq from a package

A package is `orq-<version>-<os>-<arch>.tar.gz`, one per platform: `darwin-arm64` (Apple silicon Macs),
`linux-arm64` and `linux-x86_64`. It holds `orq` and `mcpctl` built for that platform, the sources of the
outside-in-tdd and project MCPs, `install.sh` and a `VERSIONS` file.

## Get one

The GitHub workflow `package` builds all three (Actions > package > Run workflow). Download the one for the machine:

    gh run download <run id> --repo srijanss/orq-cli --name orq-darwin-arm64
    tar -xzf orq-*-darwin-arm64.tar.gz
    cd orq-*-darwin-arm64

## Install

    ./install.sh

It asks, one question at a time, with a default for each (arrow-key menus once `gum` is there; on a Mac the
installer adds it with Homebrew):

1. **What is this machine?** standalone, or a node for a hub. A node checks that Tailscale is up and the hub
   answers before going on.
2. **Agents**: claude (required), codex, pi. Each is installed with its vendor's own installer.
3. **Implementer and reviewer** and their models (standalone only: a node takes its runs' settings from the hub).
4. **Toolchains** the projects' tests need: rust, node.
5. **Projects folder**, and git URLs of projects to clone there.
6. **Start at login**: a launchd job on macOS, the `orq-serve` systemd user unit on Linux.

Then it shows the plan and asks once more before installing anything. It ends with a check of what is there and
the sign-ins left to do (claude, codex, pi, gh, glab). It never reads, copies or makes a token.

Answers are saved to `~/.config/orq/install-answers` and are the defaults next time. Each has an option too, so a
rerun can skip the questions: `./install.sh --yes`, or for example
`./install.sh --role node --hub https://hub.example.ts.net --agents claude,pi --yes`. See `./install.sh --help`.

## MCP versions in your projects

The installer keeps the MCPs' sources in `~/.local/share/orq/mcp-sources/<name>/current`, refreshed by each package,
and registers them in mcpctl's catalog. A project set up from there gets a new version with `mcpctl sync`, then a
restart of its open Claude sessions. A project whose `.mcpctl.toml` names another folder keeps following that folder:
the installer lists those and does not change them.

An existing `~/.config/orq/config.toml` and the saved answers keep their models; change one on the web's Settings page.

## Joining a hub

A node joins its hub with `orq node join <hub>` as the installer's last step, using the one-time code the hub shows
under Settings > Machines. Until orq has `orq node join`, the installer sets everything else up and says so; run it
again with a newer package to join.

## Notes

- The binaries are not signed. The installer clears macOS's download quarantine on them.
- Linux packages are built on Ubuntu 24.04 and need glibc 2.39 or newer (Debian 13 has 2.41).
- Building a package locally, on the platform it is for:
  `packaging/build-package.sh <mcp-cli> <outside-in-tdd-mcp> <project-mcp>` writes it to `dist/`.
