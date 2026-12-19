#!/usr/bin/env bash
# The gate: the whole nextest run, minus the orq-remote web page tests (the `orq-remote::web` binary, about a
# quarter of the run's CPU time) when nothing the run changed can affect them. See docs/test-speed.md.
#
# Run it from the worktree root. Extra arguments are passed on to `cargo nextest`; the exit code is cargo's.
set -euo pipefail

base="${ORQ_BASE_BRANCH:-main}"
command=(cargo nextest run --workspace --no-fail-fast --no-tests=pass)

paths_file=$(mktemp)
trap 'rm -f "$paths_file"' EXIT

# Writes the run's changed paths, NUL-delimited (so no name is quoted or split), to the file $1, or returns non-zero
# (with the reason on stdout) when they cannot be worked out: what differs from the merge base with the base branch
# (committed and uncommitted), plus untracked files.
changed_paths() {
  local merge_base
  git rev-parse --git-dir >/dev/null 2>&1 || { echo "not in a git repository"; return 1; }
  git rev-parse --verify --quiet "$base^{commit}" >/dev/null || { echo "base branch '$base' not found"; return 1; }
  merge_base=$(git merge-base "$base" HEAD 2>/dev/null) || { echo "no merge base of '$base' and HEAD"; return 1; }
  git diff -z --name-only --no-renames "$merge_base" -- >"$1" 2>/dev/null || { echo "git diff failed"; return 1; }
  git ls-files -z --others --exclude-standard --full-name >>"$1" 2>/dev/null || { echo "git ls-files failed"; return 1; }
}

# Succeeds when a path in the NUL-delimited file $1 can affect the web page tests. Reads from the file, not a pipe, so
# stopping at the first match cannot make a writer fail (SIGPIPE) under pipefail.
touches_web_tests() {
  local path
  while IFS= read -r -d '' path; do
    case "$path" in
      crates/orq-remote/* | crates/orq-core/* | crates/orq-test-support/* \
        | crates/orq-orchestrator/* | crates/orq-git/* | crates/orq-agents/* | crates/orq-features/* \
        | Cargo.toml | Cargo.lock | .config/nextest.toml) return 0 ;;
    esac
  done <"$1"
  return 1
}

if ! reason=$(changed_paths "$paths_file"); then
  echo "gate: running all tests, the changed files could not be worked out: $reason"
elif touches_web_tests "$paths_file"; then
  :
else
  echo "gate: skipping orq-remote web page tests (no change in orq-remote or the crates it uses)"
  command+=(-E 'not binary_id(orq-remote::web)')
fi

rm -f "$paths_file" # `exec` replaces the shell, so the EXIT trap would not run
exec "${command[@]}" "$@"
