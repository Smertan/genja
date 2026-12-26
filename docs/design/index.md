# Design records

These notes preserve the decisions and reasoning behind core architecture and
execution policies.
They may include historical proposals or work that is not implemented yet.
For current runtime behavior, use the [Tasks](../tasks.md),
[Task Lists](../task-lists.md), and [Runners](../runners.md) guides.

- [Execution policy baseline](execution-policy-baseline.md): original retry,
  deadline, verification, and validation design, with later revisions and the
  implemented ordered-root failure and recovery contract for #194, and the
  implemented managed initial connection attempt contract and structured result
  diagnostics and Python connection API for #177.
- [Task retry policy contract](task-retry-policy-contract.md): retry policy
  selection, precedence, and safety rules.
- [Result-based host selection contract](result-selection-contract.md): agreed
  Rust and Python outcome and scope selectors, matching rules, shared-state
  guarantees, and cleanup boundaries; both APIs and phase-four lifecycle
  regressions are implemented and validated, including maintainer-run Python tests.
- [Connection lifetime contract](connection-lifetime-contract.md): implemented
  managed leases, fallible close APIs, and shared close outcome diagnostics, plus
  validated retention settings, owned idle maintenance, and implemented run cleanup and
  shutdown behavior for #178. Phases two through 3.3 passed validation, including
  maintainer-run Python tests; phase 4.1 settings also passed validation in both APIs.
  Phase 4.2 idle-state tracking passed validation, including maintainer-run Python
  tests, without enabling expiry or eviction.
  Phase 4.3 idle maintenance and shared policy binding passed validation, including
  maintainer-run Python tests.
  Phase 4.4 oldest-idle capacity eviction passed validation independently of worker
  count and time-based expiry, including maintainer-run Python tests.
  Phase 4.5 public-API workflow regressions and the Python caller-loop bridge
  correction passed validation, including maintainer-run Python tests.
  Phase 5.1 automatic finalization and uniform `RunResults` passed validation,
  including maintainer-run Python tests. Phase 5.2 summary/detail accessors and
  correlated logging passed validation, including maintainer-run Python tests.
  Phase 5.3.1 shared admission state and atomic run/lease registration are
  implemented and validated. Phase 5.3.2 manager-owned bounded draining, actual
  task/setup accounting, and execution admission boundaries passed validation,
  including maintainer-run Python tests. Phase 5.3.3 high-level shutdown methods,
  the separate shutdown timeout, and API guides passed validation, including
  maintainer-run Python tests. Phase 5.4 Python context management, cleanup errors,
  exception/cancellation diagnostics, and shared shutdown INFO summaries passed
  validation, including maintainer-run Python tests.
  Phase 5.5 application-owned interrupt helpers, process-exit guidance, and
  isolated signal regressions passed validation, including both Python helper
  variants and maintainer-run Python tests.
  Phase 5.6 integrated lifecycle acceptance coverage and documentation review are
  implemented and validated, including maintainer-run Python tests.
  Phase 6 final guide, migration, and binding review is complete, including local
  release-readiness checks. All implementation phases are complete.

Crate-specific records remain beside their code:

- `genja-core/DESIGN.md`: connection-manager lifecycle locking and managed usage
  leases. Open the [local preview and flowcharts](genja-core-preview.md#managed-connection-entry-flow)
  for connection acquisition, command access, and retirement.
- `genja-core-derive/DESIGN.md`: historical macro-surface baseline audit.
