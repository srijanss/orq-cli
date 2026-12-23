#!/usr/bin/env bash
# Install orq from this package on macOS (arm64) or Linux (arm64, x86_64), asking a few questions first.
#
#   ./install.sh                 ask, show the plan, then install
#   ./install.sh --yes           no questions: saved answers from the last run, else the defaults
#   ./install.sh --role node --hub https://hub.example.ts.net --agents claude,pi --yes
#
# Safe to run again: each step skips what is already there, and the last answers are the next defaults
# (~/.config/orq/install-answers). It never reads, copies or makes a token: sign-ins are listed at the end.
# Works with macOS's own bash 3.2.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/prompt.sh
. "$HERE/lib/prompt.sh"

ANSWERS="$HOME/.config/orq/install-answers"
GLAB_VERSION="1.122.0"
NODE_MAJOR="24"
LISTEN_DEFAULT="127.0.0.1:7878"

step() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
note() { printf '   %s\n' "$*"; }
have() { command -v "$1" >/dev/null 2>&1; }
TODO=()
todo() { TODO+=("$*"); }

usage() {
  sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
  cat <<'EOF'

Answers as options (each skips its question):
  --role standalone|node      --hub <url>               --agents claude,codex,pi
  --implementer <agent>       --implementer-model <m>   --reviewer <agent>   --reviewer-model <m>
  --toolchains rust,node      --projects-dir <path>     --clone "<git url> <git url>"
  --at-login yes|no           --listen <addr:port>      --other-copies link|keep
  --yes                       --no-gum
  --dry-run                   ask and show the plan, install nothing
EOF
}

# --- options --------------------------------------------------------------------------------------------------
while [ $# -gt 0 ]; do
  case "$1" in
    --role) ROLE="$2"; shift ;;
    --hub) HUB="$2"; shift ;;
    --agents) AGENTS="$2"; shift ;;
    --implementer) IMPLEMENTER="$2"; shift ;;
    --implementer-model) IMPLEMENTER_MODEL="$2"; shift ;;
    --reviewer) REVIEWER="$2"; shift ;;
    --reviewer-model) REVIEWER_MODEL="$2"; shift ;;
    --toolchains) TOOLCHAINS="$2"; shift ;;
    --projects-dir) PROJECTS_DIR="$2"; shift ;;
    --clone) CLONE="$2"; shift ;;
    --at-login) AT_LOGIN="$2"; shift ;;
    --listen) LISTEN="$2"; shift ;;
    --other-copies) OTHER_COPIES="$2"; shift ;;
    --yes | -y) ASSUME_DEFAULTS=1 ;;
    --no-gum) NO_GUM=1 ;;
    --dry-run) DRY_RUN=1 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown option: $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done
# Options given on the command line are not asked; remember which.
GIVEN=",${ROLE:+ROLE,}${HUB:+HUB,}${AGENTS+AGENTS,}${IMPLEMENTER:+IMPLEMENTER,}${IMPLEMENTER_MODEL:+IMPLEMENTER_MODEL,}\
${REVIEWER:+REVIEWER,}${REVIEWER_MODEL:+REVIEWER_MODEL,}${TOOLCHAINS+TOOLCHAINS,}${PROJECTS_DIR:+PROJECTS_DIR,}\
${CLONE+CLONE,}${AT_LOGIN:+AT_LOGIN,}${LISTEN:+LISTEN,}${OTHER_COPIES:+OTHER_COPIES,}"
given() { case "$GIVEN" in *",$1,"*) return 0 ;; esac; return 1; }
load_answers "$ANSWERS"

# --- this machine and this package -----------------------------------------------------------------------------
case "$(uname -s)" in
  Darwin) OS=darwin ;;
  Linux) OS=linux ;;
  *) echo "orq installs on macOS and Linux only." >&2; exit 1 ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) ARCH=arm64 ;;
  x86_64 | amd64) ARCH=x86_64 ;;
  *) echo "unsupported CPU: $(uname -m)" >&2; exit 1 ;;
esac
PKG_PLATFORM="$(sed -n 's/^platform=//p' "$HERE/VERSIONS" 2>/dev/null || true)"
if [ -n "$PKG_PLATFORM" ] && [ "$PKG_PLATFORM" != "$OS-$ARCH" ]; then
  echo "This package is for $PKG_PLATFORM; this machine is $OS-$ARCH. Download the $OS-$ARCH package." >&2
  exit 1
fi
ORQ_VERSION="$(sed -n 's/^orq=//p' "$HERE/VERSIONS" 2>/dev/null || echo '?')"
MCPCTL_VERSION="$(sed -n 's/^mcpctl=//p' "$HERE/VERSIONS" 2>/dev/null || echo '?')"
# Copies of orq and mcpctl outside ~/bin are looked for on the PATH the user's shell had, before ours.
USER_PATH="$PATH"
export PATH="$HOME/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.local/share/fnm:/opt/homebrew/bin:$PATH"

printf '\n\033[1morq %s installer\033[0m  (%s-%s)\n' "$ORQ_VERSION" "$OS" "$ARCH"

# On macOS gum comes from Homebrew, which is needed anyway; on Linux the numbered menus are used.
if [ "$OS" = darwin ] && ! have brew; then
  echo
  echo "Homebrew is needed first. Install it (it asks for your password), then run ./install.sh again:"
  echo '  /bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"'
  exit 1
fi
if [ "$OS" = darwin ] && [ "$ASSUME_DEFAULTS" != 1 ] && [ "${NO_GUM:-0}" != 1 ] && ! have gum; then
  echo "Installing gum for the menus..."
  brew install gum >/dev/null || NO_GUM=1
fi

# --- questions -----------------------------------------------------------------------------------------------
echo
given ROLE || ask_choice ROLE "What is this machine?" "${ROLE:-standalone}" standalone node

if [ "$ROLE" = node ]; then
  tailscale_up() {
    local ts
    ts="$(command -v tailscale || true)"
    [ -n "$ts" ] || ts=/Applications/Tailscale.app/Contents/MacOS/Tailscale
    [ -x "$ts" ] && "$ts" status >/dev/null 2>&1
  }
  hub_answers() { [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 "$1/" || true)" != 000 ]; }
  if ! tailscale_up; then
    echo "A node reaches its hub over Tailscale, and Tailscale is not running here."
    echo "Install it (https://tailscale.com/download), sign in, then run ./install.sh again."
    exit 1
  fi
  while :; do
    given HUB || ask_text HUB "Hub address (its orq web address on your tailnet)" "${HUB:-https://}"
    HUB="${HUB%/}"
    if hub_answers "$HUB"; then break; fi
    echo "   No answer from $HUB. Is the hub's orq serve running, and is this machine on the same tailnet?"
    if given HUB || [ "$ASSUME_DEFAULTS" = 1 ]; then exit 1; fi
  done
fi

AGENT_CHOICES=(claude codex pi)
# An agent already on the PATH is used as it is, never reinstalled; those are ticked by default.
agent_at() { command -v "$1" 2>/dev/null || { [ "$1" = pi ] && [ -x "$HOME/.pi/agent/bin/pi" ] && echo "$HOME/.pi/agent/bin/pi"; } || true; }
# Saved answers from an earlier run never untick an agent that is installed now.
FOUND_AGENTS="claude${AGENTS:+,$AGENTS}"
for a in "${AGENT_CHOICES[@]}"; do
  p_="$(agent_at "$a")"
  if [ -n "$p_" ]; then
    echo "   found $a: $p_"
    has "$FOUND_AGENTS" "$a" || FOUND_AGENTS="$FOUND_AGENTS,$a"
  fi
done
while :; do
  given AGENTS || ask_multi AGENTS "Agents (claude is required; ones already installed are used as they are)" "$FOUND_AGENTS" "${AGENT_CHOICES[@]}"
  has "$AGENTS" claude && break
  echo "   claude is required."
  AGENTS="claude${AGENTS:+,$AGENTS}"
  if given AGENTS || [ "$ASSUME_DEFAULTS" = 1 ]; then break; fi
done
IFS=, read -r -a PICKED <<<"$AGENTS"

default_model() {
  case "$1" in
    claude) echo opus ;;
    pi) echo openai/gpt-6.2-sol ;;
    *) echo "" ;;
  esac
}
if [ "$ROLE" = standalone ]; then
  given IMPLEMENTER || ask_choice IMPLEMENTER "Implementer (writes the code)" "${IMPLEMENTER:-claude}" "${PICKED[@]}"
  given IMPLEMENTER_MODEL || ask_text IMPLEMENTER_MODEL "Implementer model" \
    "${IMPLEMENTER_MODEL:-$(default_model "$IMPLEMENTER")}"
  # A different agent reviews by default, when there is one.
  rev_default="${REVIEWER:-}"
  if [ -z "$rev_default" ]; then
    rev_default="$IMPLEMENTER"
    for a in "${PICKED[@]}"; do [ "$a" != "$IMPLEMENTER" ] && { rev_default="$a"; break; }; done
  fi
  given REVIEWER || ask_choice REVIEWER "Reviewer (reviews each run)" "$rev_default" "${PICKED[@]}"
  given REVIEWER_MODEL || ask_text REVIEWER_MODEL "Reviewer model" "${REVIEWER_MODEL:-$(default_model "$REVIEWER")}"
fi

given TOOLCHAINS || ask_multi TOOLCHAINS "Toolchains your projects' tests need" "${TOOLCHAINS-}" rust node
given PROJECTS_DIR || ask_text PROJECTS_DIR "Projects folder" "${PROJECTS_DIR:-$HOME/code}"
PROJECTS_DIR="${PROJECTS_DIR/#\~/$HOME}"
given CLONE || ask_text CLONE "Git URLs of projects to clone there (space-separated, empty for none)" "${CLONE-}"
if [ "$ROLE" = node ]; then
  at_login_q="Keep orq running for the hub (start at login)?"
else
  at_login_q="Start orq's web (orq serve) at login?"
fi
given AT_LOGIN || ask_yes AT_LOGIN "$at_login_q" "${AT_LOGIN:-yes}"
if [ "$AT_LOGIN" = yes ]; then
  given LISTEN || ask_text LISTEN "Address orq serve listens on" "${LISTEN:-$LISTEN_DEFAULT}"
fi

# --- what is installed already ---------------------------------------------------------------------------------
# The first x.y.z in a program's --version output.
version_of() { "$1" --version 2>/dev/null | grep -Eo '[0-9]+\.[0-9]+\.[0-9]+' | head -1 || true; }
# "old → new", "new (installed)" or "new (new)".
change() {
  if [ -z "$1" ]; then echo "$2 (new)"; elif [ "$1" = "$2" ]; then echo "$2 (installed)"; else echo "$1 → $2"; fi
}
# Every copy of $1 on the user's PATH other than ~/bin/$1, once each.
other_copies() {
  local d seen=":"
  local IFS=:
  for d in $USER_PATH; do
    d="${d/#\~/$HOME}"
    [ -x "$d/$1" ] && [ ! -d "$d/$1" ] || continue
    [ "$d" = "$HOME/bin" ] && continue
    case "$seen" in *":$d:"*) continue ;; esac
    seen="$seen$d:"
    # One already linked to ~/bin/$1 by an earlier install is fine.
    [ "$(readlink "$d/$1" 2>/dev/null || true)" = "$HOME/bin/$1" ] && continue
    echo "$d/$1"
  done
}
# The version that runs today: the first on the user's PATH.
current_version() { local p; p="$(PATH="$USER_PATH" command -v "$1" || true)"; if [ -n "$p" ]; then version_of "$p"; fi; }
ORQ_NOW="$(current_version orq)"
MCPCTL_NOW="$(current_version mcpctl)"
OTHERS=()
for b in orq mcpctl; do
  while IFS= read -r p; do [ -n "$p" ] && OTHERS+=("$p"); done < <(other_copies "$b")
done
if [ ${#OTHERS[@]} -gt 0 ]; then
  echo
  echo "   Other copies are on your PATH; whichever comes first runs:"
  for p in ${OTHERS[@]+"${OTHERS[@]}"}; do echo "     $p ($(version_of "$p" || echo '?'))"; done
  given OTHER_COPIES || ask_choice OTHER_COPIES \
    "Move them aside (to <name>.old) and link them to the new one in ~/bin, or keep them?" \
    "${OTHER_COPIES:-link}" link keep
fi
# Active and installed MCP versions, from mcpctl list's NAME ACTIVE VERSIONS columns.
MCP_LIST="$(PATH="$USER_PATH" mcpctl list 2>/dev/null || true)"
mcp_active() { awk -v n="$1" '$1 == n { print $2 }' <<<"$MCP_LIST"; }
# VERSIONS is every field between ACTIVE and the last one, RUNTIME.
mcp_has() { awk -v n="$1" '$1 == n { for (i = 3; i < NF; i++) print $i }' <<<"$MCP_LIST" | tr -d , | grep -qx "$2"; }
MCP_PLAN=""
for src in "$HERE"/mcp/*/; do
  [ -d "$src" ] || continue
  name="$(basename "$src")"
  version="$(sed -n "s/^$name=//p" "$HERE/VERSIONS" 2>/dev/null || true)"
  MCP_PLAN="${MCP_PLAN:+$MCP_PLAN, }$name $(change "$(mcp_active "$name")" "$version")"
done

# Projects whose .mcpctl.toml takes an MCP from another folder than the one this installer refreshes: `mcpctl sync`
# reads the folder named there, so those would stay on their old version. One "file: name" line each.
MCP_HOME="$HOME/.local/share/orq/mcp-sources"
projects_elsewhere() {
  [ -d "$PROJECTS_DIR" ] || return 0
  find "$PROJECTS_DIR" -maxdepth 4 \( -name node_modules -o -name worktrees -o -name .git \) -prune -o \
    -name .mcpctl.toml -type f -print 2>/dev/null | sort | while IFS= read -r f; do
    for src in "$HERE"/mcp/*/; do
      n="$(basename "$src")"
      awk -F'"' -v n="$n" -v want="$MCP_HOME/$n/current" -v f="$f" '
        /^\[\[mcp\]\]/ { name = "" }
        /^name *=/ { name = $2 }
        /^source *=/ && name == n && $2 != want { print f ": " n }' "$f"
    done
  done
}

# --- the plan --------------------------------------------------------------------------------------------------
echo
printf '\033[1mThe plan\033[0m\n'
echo "  machine     $ROLE${HUB:+, hub $HUB}"
echo "  orq         $(change "$ORQ_NOW" "$ORQ_VERSION"), to ~/bin"
echo "  mcpctl      $(change "$MCPCTL_NOW" "$MCPCTL_VERSION"), to ~/bin"
for p in ${OTHERS[@]+"${OTHERS[@]}"}; do
  if [ "$OTHER_COPIES" = link ]; then echo "              $p moved to $p.old, linked to ~/bin"; else echo "              $p kept"; fi
done
echo "  MCPs        ${MCP_PLAN:-none}"
[ -z "$MCP_LIST" ] || echo "              the new versions become active; old ones stay installed (mcpctl use <name>@<version>)"
echo "  also        git, jq, uv, gh, glab"
AGENT_PLAN=""
for a in "${PICKED[@]}"; do
  if [ -n "$(agent_at "$a")" ]; then s_="$a (installed, used as is)"; else s_="$a (to install)"; fi
  AGENT_PLAN="${AGENT_PLAN:+$AGENT_PLAN, }$s_"
done
echo "  agents      $AGENT_PLAN"
[ "$ROLE" = standalone ] && echo "  runs        implementer $IMPLEMENTER/${IMPLEMENTER_MODEL:-its default model}, reviewer $REVIEWER/${REVIEWER_MODEL:-its default model}"
echo "  toolchains  ${TOOLCHAINS:-none}"
echo "  projects    $PROJECTS_DIR${CLONE:+ (clone: $CLONE)}"
echo "  at login    $AT_LOGIN${LISTEN:+ ($LISTEN)}"
if [ "${DRY_RUN:-0}" = 1 ]; then echo "Dry run: nothing installed or saved."; exit 0; fi
ask_yes GO "Go ahead?" yes
[ "$GO" = yes ] || { echo "Nothing installed."; exit 0; }
save_answers "$ANSWERS" ROLE HUB AGENTS IMPLEMENTER IMPLEMENTER_MODEL REVIEWER REVIEWER_MODEL TOOLCHAINS \
  PROJECTS_DIR CLONE AT_LOGIN LISTEN OTHER_COPIES

mkdir -p "$HOME/bin" "$HOME/.local/bin" "$PROJECTS_DIR"

# --- packages --------------------------------------------------------------------------------------------------
step "system packages"
if [ "$OS" = darwin ]; then
  brew install git jq uv gh glab
else
  sudo apt-get update
  sudo apt-get install -y build-essential pkg-config git curl ca-certificates unzip xz-utils jq \
    python3 python3-venv sqlite3 gh
  have uv || curl -LsSf https://astral.sh/uv/install.sh | sh
  if ! have glab && [ ! -x "$HOME/bin/glab" ]; then
    glab_arch=arm64
    [ "$ARCH" = x86_64 ] && glab_arch=amd64
    tmp="$(mktemp -d)"
    curl -fsSL -o "$tmp/glab.tgz" \
      "https://gitlab.com/gitlab-org/cli/-/releases/v${GLAB_VERSION}/downloads/glab_${GLAB_VERSION}_linux_${glab_arch}.tar.gz"
    tar -xzf "$tmp/glab.tgz" -C "$tmp"
    install -m 755 "$tmp/bin/glab" "$HOME/bin/glab"
    find "$tmp" -maxdepth 0 -user "$(id -u)" -exec rm -r {} +
  fi
  have tailscale || note "tailscale is not installed: curl -fsSL https://tailscale.com/install.sh | sh"
fi

# --- agents ----------------------------------------------------------------------------------------------------
step "agents"
AGENT_DIRS=""
for a in "${PICKED[@]}"; do
  case "$a" in
    claude) have claude || curl -fsSL https://claude.ai/install.sh | bash ;;
    codex) have codex || curl -fsSL https://chatgpt.com/codex/install.sh | sh ;;
    pi)
      if [ -z "$(agent_at pi)" ]; then curl -fsSL https://pi.dev/install.sh | sh; fi
      # pi's own installer leaves it off the PATH; link it into ~/bin only when no other pi is there.
      have pi || { [ -x "$HOME/.pi/agent/bin/pi" ] && ln -s ../.pi/agent/bin/pi "$HOME/bin/pi"; } || true
      ;;
  esac
  p_="$(agent_at "$a")"
  if [ -n "$p_" ]; then note "$a: $p_"; AGENT_DIRS="${AGENT_DIRS:+$AGENT_DIRS:}$(dirname "$p_")"; else
    note "$a: not found after installing; see its output above"; fi
done

# --- toolchains ------------------------------------------------------------------------------------------------
if has "$TOOLCHAINS" rust; then
  step "rust, cargo-nextest"
  have rustup || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  rustup component add rustfmt clippy
  have cargo-nextest || cargo install --locked cargo-nextest
fi
if has "$TOOLCHAINS" node; then
  step "node $NODE_MAJOR (fnm)"
  if ! have fnm; then
    if [ "$OS" = darwin ]; then brew install fnm; else curl -fsSL https://fnm.vercel.app/install | bash -s -- --skip-shell; fi
  fi
  fnm install "$NODE_MAJOR"
  fnm default "$NODE_MAJOR"
fi

# --- orq, mcpctl and the MCPs ----------------------------------------------------------------------------------
step "orq $ORQ_VERSION and mcpctl"
for b in orq mcpctl; do
  if [ -x "$HOME/bin/$b" ] && cmp -s "$HERE/bin/$b" "$HOME/bin/$b"; then
    note "$b: up to date"
  else
    install -m 755 "$HERE/bin/$b" "$HOME/bin/$b"
    note "$b: installed to ~/bin/$b"
  fi
done
# Other copies on the PATH are moved aside and linked to ~/bin, so the new one runs whatever the PATH order.
if [ "${OTHER_COPIES:-keep}" = link ]; then
  for p in ${OTHERS[@]+"${OTHERS[@]}"}; do
    b="$(basename "$p")"
    sudo_if=""
    [ -w "$(dirname "$p")" ] || sudo_if=sudo
    if $sudo_if mv "$p" "$p.old" && $sudo_if ln -s "$HOME/bin/$b" "$p"; then
      note "$p: moved to $p.old, now a link to ~/bin/$b"
    else
      note "$p: could not move it aside; it may run instead of ~/bin/$b"
    fi
  done
fi
# A binary downloaded through a browser is quarantined by macOS; this package's are not signed.
[ "$OS" = darwin ] && xattr -d com.apple.quarantine "$HOME/bin/orq" "$HOME/bin/mcpctl" 2>/dev/null || true
grep -qs 'HOME/bin' "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.profile" 2>/dev/null ||
  todo "Add ~/bin to PATH: echo 'export PATH=\"\$HOME/bin:\$PATH\"' >> ~/.zshrc"

step "MCP servers"
# The catalog's source for MCP $1 (empty when it is not there), from mcpctl catalog list.
catalog_source() {
  mcpctl catalog list 2>/dev/null |
    awk -v n="$1" '/^[^ ]/ { split($1, a, "@"); name = a[1] } /^  source: / && name == n { sub(/^  source: /, ""); print }'
}
# Offers MCP $1 to `mcpctl setup` from folder $2, in place of an older source of the same name.
catalog_put() {
  local was
  was="$(catalog_source "$1")"
  [ "$was" = "$(cd "$2" && pwd -P)" ] && return 0
  if [ -n "$was" ]; then
    mcpctl catalog remove "$1" >/dev/null || return 1
    note "$1: the catalog used $was; now $2"
  fi
  mcpctl catalog add "$2" >/dev/null
}
for src in "$HERE"/mcp/*/; do
  name="$(basename "$src")"
  version="$(sed -n "s/^$name=//p" "$HERE/VERSIONS" 2>/dev/null || echo current)"
  # One folder for every version, so a project set up from it follows each new package with `mcpctl sync`.
  dest="$MCP_HOME/$name/current"
  mkdir -p "$MCP_HOME/$name"
  [ ! -d "$dest.new" ] || find "$dest.new" -maxdepth 0 -exec rm -r {} +
  mkdir "$dest.new"
  cp -R "$src". "$dest.new/"
  [ ! -d "$dest" ] || find "$dest" -maxdepth 0 -exec rm -r {} +
  mv "$dest.new" "$dest"
  catalog_put "$name" "$dest" || note "$name: could not add it to the catalog; run: mcpctl catalog add $dest"
  # Installed versions never change, so one already there is only made active. Old versions stay installed.
  MCP_LIST="$(mcpctl list 2>/dev/null || true)"
  if mcp_has "$name" "$version"; then
    if [ "$(mcp_active "$name")" = "$version" ]; then note "$name $version: up to date"; continue; fi
  elif ! mcpctl install "$dest" >/dev/null; then
    note "$name: mcpctl install failed"; continue
  fi
  if mcpctl use "$name@$version" >/dev/null; then
    note "$name $version: installed and active"
  else
    note "$name $version: installed, but mcpctl use failed"
  fi
done

ELSEWHERE="$(projects_elsewhere)"
if [ -n "$ELSEWHERE" ]; then
  note "these projects take an MCP from another folder, so they do not follow this package:"
  while IFS= read -r line; do note "  $line"; done <<<"$ELSEWHERE"
  todo "In each .mcpctl.toml listed under 'MCP servers', set that MCP's source to $MCP_HOME/<name>/current"
fi
todo "mcpctl sync   in each project, then restart its open Claude sessions, to use the new MCP versions"

# --- settings --------------------------------------------------------------------------------------------------
CONFIG="$HOME/.config/orq/config.toml"
if [ "$ROLE" = standalone ]; then
  step "orq settings"
  if [ -f "$CONFIG" ]; then
    note "kept your $CONFIG (it already exists); its models are not changed"
  else
    mkdir -p "$(dirname "$CONFIG")"
    cat >"$CONFIG" <<EOF
# Written by the orq installer. Change it here or on the web's Settings page.
[implementer]
harness = "$IMPLEMENTER"
${IMPLEMENTER_MODEL:+model = \"$IMPLEMENTER_MODEL\"
}effort = "high"

[reviewer]
harness = "$REVIEWER"
${REVIEWER_MODEL:+model = \"$REVIEWER_MODEL\"
}effort = "medium"
EOF
    note "wrote $CONFIG"
  fi
fi

# --- projects --------------------------------------------------------------------------------------------------
if [ -n "${CLONE:-}" ]; then
  step "projects"
  for url in $CLONE; do
    name="$(basename "${url%.git}")"
    dir="$PROJECTS_DIR/$name"
    if [ -d "$dir/.git" ]; then
      note "$name: already cloned"
    elif git clone -q "$url" "$dir"; then
      note "$name: cloned"
    else
      note "$name: clone failed (sign in to gh or glab, or add this machine's SSH key, then run again)"
      continue
    fi
    if orq project setup --repo "$dir" --yes >/dev/null 2>&1; then
      note "$name: orq project setup done"
    else
      todo "orq project setup --repo $dir   (it did not finish on its own)"
    fi
    todo "$name: recreate its dotenv file and anything its tests need (databases, browsers)"
  done
fi

# --- at login --------------------------------------------------------------------------------------------------
if [ "$AT_LOGIN" = yes ]; then
  step "orq serve at login"
  if [ "$OS" = darwin ]; then
    LABEL=dev.orq.serve
    PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
    # launchd starts orq with a bare PATH: give it the agents' own folders too, wherever they are installed.
    SERVE_PATH=""
    IFS=: read -r -a dirs_ <<<"$HOME/bin:$HOME/.local/bin:$AGENT_DIRS:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
    for d in "${dirs_[@]}"; do
      [ -n "$d" ] || continue
      case ":$SERVE_PATH:" in *":$d:"*) ;; *) SERVE_PATH="${SERVE_PATH:+$SERVE_PATH:}$d" ;; esac
    done
    mkdir -p "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
    cat >"$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array><string>$HOME/bin/orq</string><string>serve</string><string>--listen</string><string>$LISTEN</string></array>
  <key>EnvironmentVariables</key>
  <dict><key>PATH</key><string>$SERVE_PATH</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>$HOME/Library/Logs/orq-serve.log</string>
  <key>StandardErrorPath</key><string>$HOME/Library/Logs/orq-serve.log</string>
</dict>
</plist>
EOF
    launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
    if launchctl bootstrap "gui/$(id -u)" "$PLIST"; then
      note "started; logs in ~/Library/Logs/orq-serve.log"
    else
      note "launchctl could not start it; see ~/Library/Logs/orq-serve.log"
    fi
  else
    sudo loginctl enable-linger "$USER"
    if orq serve install --listen "$LISTEN"; then
      note "started; logs: journalctl --user -u orq-serve"
    else
      note "orq serve install failed; see the output above"
    fi
  fi
fi

# --- join the hub ----------------------------------------------------------------------------------------------
if [ "$ROLE" = node ]; then
  step "join the hub"
  if orq --help 2>&1 | grep -q 'orq node join'; then
    echo "The hub shows a one-time code under Settings > Machines; orq asks for it now."
    if orq node join "$HUB"; then
      note "joined $HUB: check this machine shows as online on the hub's Machines page"
    else
      todo "orq node join $HUB   (it did not finish; run it again once the hub shows a code)"
    fi
  else
    note "orq $ORQ_VERSION cannot join a hub yet (no 'orq node join'). Everything else is ready:"
    note "install a newer package and run ./install.sh again, or run: orq node join $HUB"
  fi
fi

# --- what is there, and what is left --------------------------------------------------------------------------
step "check"
for c in git uv gh glab orq mcpctl "${PICKED[@]}"; do
  if have "$c"; then printf '   ok       %s\n' "$c"; else printf '   missing  %s\n' "$c"; fi
done
has "$TOOLCHAINS" rust && { have cargo && echo "   ok       cargo" || echo "   missing  cargo"; }
has "$TOOLCHAINS" node && { have node && echo "   ok       node" || echo "   missing  node (open a new shell: fnm sets it up)"; }

step "left for you to do"
echo "Sign in (each asks in the browser or terminal; the installer never sees a token):"
for a in "${PICKED[@]}"; do
  case "$a" in
    claude) echo "  claude              sign in to Claude Code" ;;
    codex) echo "  codex login" ;;
    pi) echo "  pi                  sign in to its providers" ;;
  esac
done
echo "  gh auth login"
echo "  glab auth login"
if [ "$ROLE" != node ]; then
  start_=""
  [ "$AT_LOGIN" = yes ] || start_="run orq serve, then "
  echo "  orq web             ${start_}open http://${LISTEN:-$LISTEN_DEFAULT} on this machine; orq makes its sign-in token on first serve"
fi
for t in ${TODO[@]+"${TODO[@]}"}; do echo "  $t"; done
