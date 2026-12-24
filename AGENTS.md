# AGENTS

Repository-specific instructions for AI coding agents working in this workspace.

## Editing Workflow

- Make small, focused edits with `apply_patch` when practical so changes are easy to review as they happen.
- Explain each logical edit briefly before applying it, and share progress after each stage of a larger task.
- Avoid bulk scripts that rewrite multiple files at once. Use them only when a focused patch would be impractical, and explain why first.

## Changelog Policy

### Scope

- This repository uses a single top-level `CHANGELOG.md`.
- Do not create per-crate changelogs unless explicitly requested.
- This repository follows Keep a Changelog style for `CHANGELOG.md`.

### Format

- Add entries under `Unreleased`.
- Keep an `Unreleased` changed-package list when modifying release packages, using the existing release-section style:
  - `Rust crates: ...`
  - `Python package: ...`
- Use user-facing headings such as:
  - `Added`
  - `Changed`
  - `Fixed`
  - `Removed`
- Write changelog entries as release notes, not as commit-message text.
- Mark breaking entries inline with `**Breaking:**` and include migration guidance in the same bullet.

### Content

- Include migration guidance for breaking changes.
- Add `Refs: #<issue>` inline at the end of each changelog bullet when the bullet is associated with a work item.
- Use `Fixes: #<issue>` only when the change fully resolves the issue and should close it.

### Timing

- Update `CHANGELOG.md` during the branch, not only at merge time.
- Any user-visible or breaking change should update the changelog.

## Testing

### Workspace Rust Tests

- When running the workspace Rust test suite, exclude `genja-core-python` because it requires the Python-backed test environment.
- Use:
  - `cargo test --workspace --exclude genja-core-python --all-features`
- Use `--all-features` to include optional feature-gated integration tests.
- Also run `cargo check -p genja --no-default-features` to verify the base crate builds without optional features.

### Lint And Type Checks

- Run Rust formatting and clippy checks from the workspace root.
- Use:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- Full workspace clippy may include `genja-core-python`; it does not need the `genja-core-python` test exclusion.
- For Python linting and type checks, run from the `genja-core-python` directory.
- Use:
  - `pdm run lint`
  - `pdm run typecheck`
  - `pdm run check-stubs`
- Run `pdm run check-stubs` when changing Rust/PyO3-exposed Python APIs, `.pyi` stubs, Python API docstrings, or top-level Python re-exports.

### Python Rust-Backed Tests

- For `genja-core-python`, run Python and Rust-backed tests from the `genja-core-python` directory.
- Ask the user to run:
  - `pdm run test`
  - `pdm run test-rust`
- Do not run `pdm run test` or `pdm run test-rust` from the agent harness; they can fail or hang there.
- Use `pdm run test-rust` instead of invoking `cargo test -p genja-core-python` directly. The PDM wrapper runs Cargo through the project Python environment, sets the correct `PYO3_PYTHON` interpreter, and ensures PyO3-backed tests can access the installed Python packages.
- Avoid launching multiple `genja-core-python` Rust-backed test commands concurrently from separate tool calls. Each run is already single-threaded internally, and concurrent invocations may hang or fail to return output reliably in this workspace.
- Prefer repo-documented test commands over ad hoc commands.

### Trybuild UI Tests

- `genja-core/tests/ui_genja_task/**/*.stderr` are snapshot fixtures for trybuild compile-fail tests.
- These snapshots are sensitive to Rust compiler diagnostic formatting. Drift is usually caused by `rustc` version changes, not by the feature change itself.
- Do not edit trybuild `.stderr` files manually unless needed for a small targeted correction. Prefer refreshing them by rerunning the relevant test with `TRYBUILD=overwrite`.
- Refresh trybuild snapshots only when:
  - macro diagnostics intentionally changed, or
  - the Rust toolchain changed and the emitted diagnostics legitimately drifted.
- If trybuild fixtures changed, mention in the commit or PR that the snapshot refresh was due to diagnostic output drift or intentional diagnostic changes.
- When adding new trybuild compile-fail fixtures, minimize unrelated warnings in the test case so snapshots are less brittle across toolchain updates.

## Release Versioning

- Name release branches `release/ISSUE-vX.Y.Z`, using the release issue number and intended version. A SemVer pre-release suffix such as `-alpha.1` is allowed; the documentation version check in CI derives the base `X.Y.Z` from either form.
- Rust releases use a unified release train for publishable Rust crates.
- When preparing `rs-vX.Y.Z`, bump all publishable Rust crates to `X.Y.Z` and keep their internal path dependency version requirements aligned:
  - `genja`
  - `genja-core`
  - `genja-core-derive`
  - `genja-plugin-manager`
  - `genja-cli`
- Do not leave an unchanged publishable Rust crate on the previous version during a Rust release.
- Publish in dependency order: `genja-core-derive`, `genja-core`, `genja-plugin-manager`, `genja-cli`, then `genja`.
- Python package releases use the matching `py-vX.Y.Z` tag and bump `genja-py` / `genja-core-python` to `X.Y.Z`.
- During release preparation, run `python scripts/check-doc-versions.py --version X.Y.Z` from the workspace root after updating guides and package READMEs. Use `--tag rs-vX.Y.Z` or `--tag py-vX.Y.Z` when checking the tagged release.
- Keep intentional historical package versions with a nearby `genja-version-check: allow-next` comment and a reason, as documented in `docs/contributing.md`.

## Commit Conventions

### Format

- Use Conventional Commits.
- Mark breaking changes with `!`.

### Breaking Changes

- For breaking commits, include a `BREAKING CHANGE:` footer in the commit body when appropriate.
- Breaking API, serialization, or result-shape changes must also be documented in `CHANGELOG.md`.

## GitHub Issues

- When asked to draft a GitHub issue, read the matching template in `.github/ISSUE_TEMPLATE/` and follow its structure. Replace placeholders and omit sections that do not apply.
- If no template fits, draft a concise issue with the context and acceptance criteria needed for the work.

## Documentation

### Design Records

- For substantial changes to core architecture, execution semantics, or contracts shared across crates and Python bindings, read relevant records in `docs/design/` and any affected crate's `DESIGN.md` before editing.
- Keep crate-specific implementation invariants and contracts in that crate's `DESIGN.md`. Keep cross-crate and runtime-wide decisions in `docs/design/`. Update the existing record where the decision lives, or create a focused record in the appropriate location when none covers it. List new records in `docs/design/index.md`.
- Keep design records focused on decisions and their rationale. Routine internal refactors do not need a new record. Update user-facing guides when public behavior or APIs change.

### Execution Policy Design Records

- For changes to task execution policy, root-list scheduling, retries, deadlines, or recovery, read `docs/design/index.md` and the relevant execution-policy records before editing the behavior or public API.
- Treat design records as context: they include historical and proposed contracts. Check their status against the current code, issue requirements, and user-facing guides before relying on them.
- Update the affected design record when a policy contract changes. Update the task and runner guides in the same branch when the behavior is implemented; do not present an unimplemented proposal as current behavior.
- The design records are draft documentation. Keep them available for local preview without adding links to draft pages in the published navigation.

### User-Facing Changes

- Update relevant docs when public behavior, APIs, settings, or result shapes change.
- Do not leave user-visible behavior changes undocumented.

### Guide Tone And Scope

- Write user-facing guides as explanations of current behavior, using plain language, present tense, and practical examples.
- Keep behavior shared by Rust and Python above the language tabs. Put language-specific explanations, API names, limitations, and examples inside the corresponding Rust or Python tab, using the existing tab labels. Avoid mixing both APIs in the same paragraph or creating a separate tab for shared behavior.
- Avoid changelog wording such as "in this change", "now supports", "previously", or "remains unchanged". Describe what the API does rather than comparing implementations or versions.
- Keep release history, legacy API comparisons, and breaking-change migration instructions in `CHANGELOG.md`. Keep implementation contracts in rustdoc and architectural rationale in design records.
- Exception: an intentional major-release comparison or migration explanation may compare versions in a clearly labeled guide section. Make the compared versions explicit and distinguish historical behavior from the current API.
- Explain supported behavior and limitations directly. Keep implementation phases and future work in design records or issues; do not present pending behavior as available in guides.
- Review the guide text added or modified for the current task. Do not broaden a wording review into unrelated documentation rewrites unless requested.

### Code Documentation

- Document newly added or changed public structs, enums, traits, functions, methods, modules, and trait methods.
- Update module-level documentation when a change alters the module's public concepts, vocabulary, behavior, or examples.
- Keep rustdoc and doc examples aligned with the current public API during the same branch as the code change.
- For Python public API changes, update affected module docstrings, class/function docstrings, type annotations, exported symbols, and stub/typecheck fixtures when applicable.

### Python Typing And Stubs

- For Rust/PyO3-exposed Python APIs, keep the corresponding `.pyi` stubs aligned with the exported runtime API.
- Public user-facing classes, functions, methods, and properties in `.pyi` stubs should include useful docstrings.
- For pure Python modules, prefer inline type annotations and docstrings in the `.py` source file instead of creating a new `.pyi` file.
- Do not create new `.pyi` files for pure Python modules unless there is a specific reason to separate implementation from typing.
- Keep `genja/__init__.pyi` aligned with public re-exports from `genja/__init__.py`.
- `pdm run check-stubs` requires every top-level `python/genja/*.pyi` stub to be listed in `STUBS_REQUIRING_DOCSTRINGS` in `genja-core-python/scripts/check_python_api_docs.py`. When adding a stub, document its public API and add it to that list during the same change.
- For Rust/PyO3 classes re-exported from `genja/__init__.py`, keep the class shape aligned between `genja.pyi` and `__init__.pyi`. When another duplicated top-level class is brought under the documentation standard, add it to `DUPLICATED_TOP_LEVEL_CLASSES` in `check_python_api_docs.py`.
- When adding Rust/PyO3 doc comments for another binding source file, extend `genja-core-python/scripts/check_python_api_docs.py` so `pdm run check-stubs` prevents regressions for that file or scoped impl block.
