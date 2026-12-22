# Rules the gate checks

The gate fails on these; a failed gate costs a gate-fix session and about 13 minutes.

- Test scratch directories: `let dir = orq_test_support::process_temp_dir().join("my-test");`, never `std::env::temp_dir().join(`.
  Enforced by crates/orq-test-support/tests/test_support/no_shared_temp_dirs.rs, which scans every crate's `src` and `tests`.
- Docs match the CLI: README.md and docs/remote-inbox.md name `orq serve`, never `orq remote serve`, and never call the
  web "read-only". Every `--flag` on a documented `orq serve` line, and every documented `orq remote passkey` command,
  must be in the CLI's usage line. Change a flag, a command or `remote_control` / `ORQ_REMOTE_CONTROL` with the guide.
  Enforced by crates/orq-cli/tests/cli/remote_docs.rs.
- Web feature view: the web source (crates/orq-remote/web-src/src, any file) and the built bundle crates/orq-remote/web/app.react.js
  both keep `data-ledger-kind`, `data-field-kind` and `ledger_kind`, and the draft editor offers the kinds
  `tdd`, `refactor`, `chore` and `investigate`. After editing the source, rebuild the bundle with `node build.mjs` in crates/orq-remote/web-src.
  Enforced by crates/orq-cli/tests/cli/feature_kind.rs.
- Formatting: format only the files you changed, with `cargo fmt -- <file>...`, never the whole workspace or a package.
  It can reformat other files too: `git restore` those, as formatting-only changes outside the feature's files are reverted.
  Enforced by crates/orq-orchestrator/tests/orchestrator/format_only_own_files.rs.
- Before finishing, run the guard tests too (`-p orq-test-support`), not only the feature's own tests.

# Tests: what to test

- New and changed tests: a behaviour gets one for its main path, one for each refusal or error a person can meet, and one
  for each real bug fixed. Test it at one level, not again in core, API, web and CLI, unless each can break it in its own way.
- Cases that differ only in values are one test with a list of cases. Use a helper the crate already shares, not a new copy.
- Merging, pushing, deleting work, sign-in, hiding secrets and writing the ledger are the exception: test rare cases there too.
- Elsewhere a review finding asking for a test of a rare case is not reason enough alone: it can be rejected, citing this rule.
- A change that only touches CSS, markup, templates, class names, icons or copy gets no new test. Run the
  existing suite and check the page by eye or with a screenshot. Never assert CSS text, class names, pixel
  values, template names or wording.
- A template change that alters behaviour gets one rendered/client-level test of that behaviour, checked through
  roles, data-* hooks or text, never style classes: who sees a control, a form's method/action/CSRF, escaping of
  user data, a link computed from data, a JS interaction.
- Removing code: one test that the route answers 404 (or the action now does nothing). No hasattr, find_spec,
  file-exists or source-text "is gone" tests.
- Never read source, template or static files as text to test behaviour. Source scans are only for security and
  policy guards (secrets, TLS verify, eval, CSP, dependency policy).
- Pin exact wording only when a program reads it (a parser, an agent, a script, JSON, a usage line); otherwise
  assert the key facts (the name, the count, the link).
- New model/form fields: no label, help-text, max-length or default tests; test the validation a user meets.
