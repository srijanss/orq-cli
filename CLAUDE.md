# Rules the gate checks

The gate fails on these; a failed gate costs a gate-fix session and about 13 minutes.

- Test scratch directories: make them with `orq_test_support::process_temp_dir()`, e.g.
  `let dir = orq_test_support::process_temp_dir().join("my-test");`. Never use `std::env::temp_dir().join(`.
  Enforced by crates/orq-test-support/tests/test_support/no_shared_temp_dirs.rs, which scans every crate's `src` and `tests`.
- Docs match the CLI: README.md and docs/remote-inbox.md name `orq serve`, never `orq remote serve`, and never
  call the web "read-only". Every `--flag` on a documented `orq serve` line, and every documented
  `orq remote passkey` command, must be in the CLI's usage line. Change a flag, a command or the setting names
  `remote_control` / `ORQ_REMOTE_CONTROL` and the guide together.
  Enforced by crates/orq-cli/tests/cli/remote_docs.rs.
- Web feature view: the web source (crates/orq-remote/web-src/src, any file) and the built bundle crates/orq-remote/web/app.react.js
  both keep `data-ledger-kind`, `data-field-kind` and `ledger_kind`, and the draft editor offers the kinds
  `tdd`, `refactor`, `chore` and `investigate`. After editing the source, rebuild the bundle with `node build.mjs` in crates/orq-remote/web-src.
  Enforced by crates/orq-cli/tests/cli/feature_kind.rs.
- Formatting: format only the files you changed, with `cargo fmt -- <file>...`; never `cargo fmt` on the whole
  workspace or a package. A formatting-only change in a file outside the feature's files is reverted, and
  `cargo fmt -- <file>` can reformat other files too: `git restore` any you did not mean to change.
  Enforced by crates/orq-orchestrator/tests/orchestrator/format_only_own_files.rs.
- Before finishing, run the guard tests too (`-p orq-test-support`), not only the feature's own tests.
