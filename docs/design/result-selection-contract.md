# Result-based host selection contract

Work item: [#195](https://github.com/Smertan/genja/issues/195).

Status: all five implementation phases are complete. Rust and Python APIs,
shared-state and timeout regressions, and the final documentation and acceptance
review are validated. The maintainer confirmed `pdm run test` and
`pdm run test-rust` pass with the phase-three and phase-four changes. Phase five
changes documentation only.

## Purpose and boundaries

Result-based filtering returns a new `Genja` selection for diagnostic or recovery
workflows. It selects hosts by recorded outcomes in one `TaskResults` tree.
Callers choose a root from `RunResults.task_results` before filtering; this API
does not aggregate multiple roots or accept a `RunResults` directly.

Selection does not propagate failures, determine recovery eligibility, perform
connection cleanup, or mark hosts recovered. Those contracts remain in the
[execution-policy record](execution-policy-baseline.md) and
[connection-lifetime record](connection-lifetime-contract.md).

## Public API

Rust provides payload-free selector enums and a borrowed-results method:

```rust,ignore
pub enum ResultOutcome {
    Failed,
    Passed,
    Skipped,
}

pub enum ResultScope {
    RootOnly,
    Recursive,
}

impl Genja {
    pub fn filter_by_result(
        &self,
        results: &TaskResults,
        outcome: ResultOutcome,
        scope: ResultScope,
    ) -> Result<Self, GenjaError>;
}
```

The enums are defined in `genja-core::task` and re-exported by `genja`, so Rust
callers can import `Genja`, `ResultOutcome`, and `ResultScope` together. They are
selectors rather than payload-bearing `HostTaskOutcome` values.

Python exposes corresponding enums and a method with a required keyword-only
scope:

```python
from genja import ResultOutcome, ResultScope

selected = runtime.filter_by_result(
    results,
    ResultOutcome.FAILED,
    scope=ResultScope.ROOT_ONLY,
)
```

The Python signature is
`filter_by_result(self, results: TaskResults, outcome: ResultOutcome, *, scope: ResultScope) -> Genja`.
`ResultOutcome` has `FAILED`, `PASSED`, and `SKIPPED`; `ResultScope` has
`ROOT_ONLY` and `RECURSIVE`. Both selectors require enum values, with no string
aliases or boolean alternatives. Invalid Python arguments raise `TypeError`.
Both languages require an explicit scope and accept exactly one outcome per
call. Chained filters intersect their selections; they do not union outcomes.

## Matching rules

`RootOnly` examines only the supplied tree's root host results. `Recursive`
examines the root and every descendant, at any depth. A host matches when any
examined node records the requested outcome for that host. Each matching host
appears once, regardless of how many nodes match.

| Selector | Matching recorded outcomes |
| --- | --- |
| Failed | `Failed` |
| Passed | `Passed` and `PassedWithWarnings`, consistent with `is_passed()` |
| Skipped | `Skipped`, regardless of its reason |

A missing host result does not match any outcome and does not imply a skip.
Matching reads the supplied results as recorded, including any finalized
processor modifications; it does not rerun processors, infer failure propagation,
or calculate an overall tree outcome.

For a host with a passed root and a failed descendant:

| Requested outcome | RootOnly | Recursive |
| --- | --- | --- |
| Failed | Excluded | Included |
| Passed | Included | Included |
| Skipped | Excluded | Excluded unless another examined node records a skip |

Recursive passed matching therefore does not mean every node passed. Separate
selections for different outcomes can contain the same host.

## Selection and shared state

Matching uses inventory host IDs, not hostnames, addresses, or host properties.
The returned host IDs are the intersection of matching result IDs and the
caller's current selection, restricted to hosts present in its inventory.
Unknown IDs are excluded. Results from another runtime are matched by ID alone;
the API does not establish inventory provenance.

Filter the caller's existing ordered host IDs to retain inventory order, rather
than taking order from the result tree or a matching-ID set. A match outside an
already-filtered selection is excluded. No matches produce a valid empty
selection. An unloaded inventory produces `GenjaError::InventoryNotLoaded`,
using the same Python error conversion as existing host filters.

Follow the existing `filter_hosts` sharing model: create a new selected-host
list while sharing the original inventory, connection cache and managed pool,
settings, plugins, unavailable-host state, and shutdown admission state. Preserve
the plugin-loaded flag. Creating a selection performs no connection acquisition,
cleanup, run registration, or task execution.

The original `Genja`, its selected host list, existing `HostView` values, and
the supplied results are not mutated. Sharing state preserves existing lifecycle
behavior; it does not freeze the shared state against later runtime activity.

## Timeouts, cleanup, and eligibility

A recorded timeout failure matches `Failed`, including when its diagnostics
report unconfirmed cleanup or termination. A recorded skip with reason
`timeout_cleanup_unconfirmed` matches `Skipped`. Match the actual recorded
outcome rather than synthesizing an outcome from cleanup diagnostics. Cleanup
reports alone do not create a matching host result.

These selections report outcomes only. They do not assert that local work or a
remote operation stopped, that connections are safe to reuse, or that a host is
safe or recovered. Retain all unavailable-host and connection admission guards.
A later diagnostic or recovery run uses the existing execution eligibility and
cleanup rules; inclusion in a selection does not authorize that run to bypass
them. Even a passed match elsewhere in the tree does not confirm cleanup.

## Implementation and validation record

Phase two adds the Rust enums and filter, root and descendant outcome coverage,
shared-inventory and unavailable-guard identity checks, and a later-run workflow
regression using a selected root timeout failure. Workspace Rust tests (excluding
`genja-core-python`, with all features), the base-feature build, formatting, and
workspace clippy pass. The final workflow regression also passes in the focused
selection tests. The maintainer confirmed both Python test commands passed
after phase two.

Phase three adds Python enum wrappers, the required keyword-only scope argument,
delegation to Rust matching, top-level exports, aligned documented stubs, and
stub-parity enforcement for both enums. Python tests cover the outcome/scope
matrix, warning-bearing passes, nested results, filtered inventories, unknown
and missing IDs, empty matches, later runs, and rejected argument types. A typing
fixture covers the public call and selector properties. Python lint, type, and
stub checks pass, as do Rust formatting, clippy, and the base-feature build.
The maintainer confirmed both Python test commands pass with phases three and
four implemented.

Phase four adds behavioral regressions for both serial and threaded runners:

- Rust checks inventory, raw connection-cache, and managed-pool identity, and
  verifies that an existing inventory host view retains its contents. Retained
  sessions keep the same generation across a result-selected later run, without
  opening or closing connections during selection. Original run results and
  cleanup diagnostics remain unchanged through reuse and shutdown.
- Rust verifies that selections made before or after shutdown preserve shared
  admission, including empty selections. No task body runs after admission stops.
- Rust establishes a timeout-unavailable guard through the runtime resolver and
  verifies that failed, skipped, and passed matches preserve it. Both ordinary
  and designated recovery tasks remain skipped; selecting an actual
  `timeout_cleanup_unconfirmed` result does not release the guard.
- Python exercises retained-session identity through connection tokens and
  creation/closure counts, unchanged inventory snapshots and results, and shared
  shutdown through result selections created before and after shutdown.
- Python exercises an actual timed-out coroutine that suppresses cancellation.
  Failed and skipped results, plus an earlier passed result, remain selectable
  without allowing ordinary or recovery work while completion is unconfirmed.
  The test explicitly releases and observes the lingering coroutine in cleanup.

The phase-four workspace Rust suite, base-feature build, formatting, and clippy
checks pass. Python lint, type, and stub checks pass. The maintainer confirmed
`pdm run test` and `pdm run test-rust` pass with the Python workflow regressions.
No runtime behavior changes were needed for these regressions.

Phase five completes the documentation and acceptance review. The inventory
guide explains zero-based root indexing, matching scope and outcome rules,
shared state, and timeout limits, with Rust and Python examples of a later
diagnostic run. The Tasks guide links to that section. The API overview lists
the selector re-exports, host-list documentation includes result filtering,
and the `Unreleased` changelog entry references #195. The documentation site
build, Rust doc tests, formatting, Python lint, and stub checks pass. Runtime
behavior is unchanged from the maintainer-validated phase-four implementation.
Keep this draft out of published navigation.

### Acceptance review for #195

All acceptance criteria have implementation, test, and documentation coverage:

| Criterion | Evidence |
| --- | --- |
| Select failed root hosts for a later run | `filter_by_result_root_failures_can_run_a_later_task` in [Rust selection tests](../../genja/src/lib.rs), and `test_selection_intersects_existing_filters_and_supports_later_runs` in [Python selection tests](../../genja-core-python/python/tests/test_result_selection.py). |
| Explicitly include nested failures | Rust `filter_by_result_matches_outcomes_at_explicit_scopes` and Python `test_outcome_and_scope_matching` cover root-only and recursive selection, including grandchildren. |
| Passed and skipped use the same rules | The outcome/scope matrices include both categories, passes with warnings, duplicate matches, and mixed outcomes across nodes. The inventory guide describes any-node matching. |
| Exclude unknown IDs and support empty matches | Rust and Python selection tests cover unknown IDs, missing results, already-filtered inventories, and empty selections. |
| Share inventory and connection cache | Rust pointer identity checks and [retained-generation reuse](../../genja/tests/connection_retention.rs), plus Python session tokens and creation/closure counts, verify shared state. |
| Preserve eligibility and recovery state | Rust quarantine tests, [shutdown admission regressions](../../genja/tests/shutdown_admission.rs), and Python unconfirmed-coroutine and shared-shutdown workflows verify blocked ordinary and recovery execution. Results and cleanup diagnostics remain unchanged. |
| Rust and Python APIs and documentation agree | Python delegates matching to Rust. Aligned exported enums, stubs and the typing fixture, outcome/scope tests, and parallel guide examples cover the shared contract and language-specific signatures. |

Required coverage includes all selector values; root-only and deeply nested
matches; mixed and duplicate matching outcomes; warning-bearing passes; missing
results; already-filtered inventories; unknown IDs; and empty results and
selections. Verify inventory and connection-cache identity, unchanged original
selections and results, and preserved unavailable-host and shutdown guards.
Include timeout failures and unconfirmed-cleanup skips without granting recovery
or cleanup guarantees. Rust and Python must agree on the matching matrix.

Run the repository's documented Rust test, base-feature build, formatting, and
clippy checks and Python lint, type, and stub checks during implementation.
A maintainer runs `pdm run test` and `pdm run test-rust` from `genja-core-python`;
the agent harness does not run those two commands.
