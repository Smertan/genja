from genja import Genja, ResultOutcome, ResultScope, RunResults, TaskResults


def check_result_selection_types(runtime: Genja, run: RunResults) -> Genja:
    results: TaskResults = run.task_results[0]
    outcome: ResultOutcome = ResultOutcome.FAILED
    scope: ResultScope = ResultScope.RECURSIVE
    outcome_name: str = outcome.value
    scope_name: str = scope.value
    _ = outcome_name, scope_name
    selected: Genja = runtime.filter_by_result(results, outcome, scope=scope)
    return selected
