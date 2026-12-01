# Using Orq from Herdr

Runs and features are managed from Orq web. Herdr is where attended runs
show: a run launched with `orq run --detach --in-herdr` while Herdr is running
(its environment names `HERDR_SOCKET_PATH`) starts in the foreground of a new
Herdr pane in the current workspace (`HERDR_WORKSPACE_ID`), so its
implementer's session is there to watch and answer. When no pane can be
opened, nothing has started and the run goes detached instead.

The pane's shell is not the launcher's, so the pane is told the launcher's
state and config locations (`XDG_STATE_HOME`, `XDG_CONFIG_HOME`) and runs in
the repository, named absolutely.

## Which project is used

Resolution order, with no silent fallback to any other project:

1. `--cwd <path>` (for `orq project inspect` / `orq doctor herdr`)
2. `HERDR_ACTIVE_PANE_CWD`
3. the process working directory

The repository root is then found with Git, so a pane in a nested
subdirectory uses the repository's ledger. A linked worktree without its own
`.tdd-features.json` uses the main checkout's. A pane directory that no
longer exists is an error naming `HERDR_ACTIVE_PANE_CWD`.

## Diagnosing

`orq doctor herdr` prints the `HERDR_*` variables Orq saw, the Herdr version,
the launch directory, the repository root, whether it is a linked worktree,
and the ledger path and status. It never writes anything. Run it from a Herdr
pane to see exactly what Orq would resolve there.

## Manual checklist (run in your Herdr session)

- [x] `orq doctor herdr` from a nested directory names the repo root.
- [x] From a deleted directory it fails naming `HERDR_ACTIVE_PANE_CWD`.
