#!/usr/bin/env bash
# The gate: the whole nextest run, minus the orq-remote web page tests (the `orq-remote::web` binary, about a
# quarter of the run's CPU time) when nothing the run changed can affect them. See docs/test-speed.md.
#
# Run it from the worktree root. Extra arguments are passed on to `cargo nextest`; the exit code is cargo's.
set -euo pipefail

base="${ORQ_BASE_BRANCH:-main}"
command=(cargo nextest run --workspace --no-fail-fast --no-tests=pass)

# Prints the run's changed paths, one per line, or returns non-zero (with the reason on stdout) when they cannot be
# worked out: what differs from the merge base with the base branch (committed and uncommitted), plus untracked files.
changed_paths() {
  local merge_base
  git rev-parse --git-dir >/dev/null 2>&1 || { echo "not in a git repository"; return 1; }
  git rev-parse --verify --quiet "$base^{commit}" >/dev/null || { echo "base branch '$base' not found"; return 1; }
  merge_base=$(git merge-base "$base" HEAD 2>/dev/null) || { echo "no merge base of '$base' and HEAD"; return 1; }
  git diff --name-only --no-renames "$merge_base" -- 2>/dev/null || { echo "git diff failed"; return 1; }
  git ls-files --others --exclude-standard --full-name 2>/dev/null || { echo "git ls-files failed"; return 1; }
}

touches_web_tests() {
  local path
  while IFS= read -r path; do
    case "$path" in
      crates/orq-remote/* | crates/orq-core/* | crates/orq-test-support/* \
        | Cargo.toml | Cargo.lock | .config/nextest.toml) return 0 ;;
    esac
  done
  return 1
}

if ! paths=$(changed_paths); then
  echo "gate: running all tests, the changed files could not be worked out: $paths"
elif printf '%s\n' "$paths" | touches_web_tests; then
  :
else
  echo "gate: skipping orq-remote web page tests (no change under crates/orq-remote or crates/orq-core)"
  command+=(-E 'not binary_id(orq-remote::web)')
fi

exec "${command[@]}" "$@"
