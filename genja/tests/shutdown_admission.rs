//! Runtime entrypoints and filtered views share manager admission.

use genja::{Genja, GenjaError, ResultOutcome, ResultScope, genja_task};
use genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};
use genja_core::task::{
    HostTaskResult, TaskError, TaskResults, TaskRuntimeContext, TaskSuccess, Tasks,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Read(Arc<AtomicUsize>);
#[genja_task(name = "shutdown_admission_read")]
impl Read {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

fn runtime() -> Genja {
    let mut hosts = Hosts::new();
    hosts.add_host("router1", Host::builder().hostname("192.0.2.1").build());
    Genja::from_inventory(Inventory::builder().hosts(hosts).build())
}

#[tokio::test]
async fn filtered_view_stop_rejects_even_unconnected_tasks_and_empty_lists() {
    for runner in ["serial", "threaded"] {
        let runtime = runtime().with_runner(runner).unwrap();
        let filtered = runtime.filter_hosts(|_| true).unwrap();
        let pool = filtered.inventory().unwrap().managed_connections().clone();
        pool.stop_admission();
        let started = Arc::new(AtomicUsize::new(0));
        let error = runtime
            .run_task_async(Read(started.clone()), 0)
            .await
            .unwrap_err();
        assert!(matches!(error, GenjaError::ConnectionSetup(_)));
        assert!(error.to_string().contains("shutting down"));
        assert!(filtered.run_tasks_async(Tasks::new(), 0).await.is_err());
        assert_eq!(started.load(Ordering::SeqCst), 0);
        assert!(pool.is_shutting_down());
        let independent = self::runtime();
        assert!(
            independent
                .run_task_async(Read(started.clone()), 0)
                .await
                .is_ok()
        );
        assert_eq!(started.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn result_filtered_views_preserve_shutdown_before_and_after_selection() {
    for runner in ["serial", "threaded"] {
        for stop_before_selection in [false, true] {
            let runtime = runtime().with_runner(runner).unwrap();
            let mut results = TaskResults::new("root");
            results.insert_host_result("router1", HostTaskResult::passed(TaskSuccess::new()));
            let pool = runtime.inventory().unwrap().managed_connections();
            if stop_before_selection {
                pool.stop_admission();
            }
            let selected = runtime
                .filter_by_result(&results, ResultOutcome::Passed, ResultScope::RootOnly)
                .unwrap();
            assert_eq!(pool.is_shutting_down(), stop_before_selection);
            selected
                .inventory()
                .unwrap()
                .managed_connections()
                .stop_admission();
            assert!(pool.is_shutting_down());
            let started = Arc::new(AtomicUsize::new(0));
            for view in [&runtime, &selected] {
                assert!(view.run_task(Read(started.clone()), 0).is_err());
            }
            let empty = selected
                .filter_by_result(&results, ResultOutcome::Failed, ResultScope::Recursive)
                .unwrap();
            assert!(empty.host_ids().is_empty());
            assert!(empty.run_tasks(Tasks::new(), 0).is_err());
            assert_eq!(started.load(Ordering::SeqCst), 0);
        }
    }
}

#[test]
fn synchronous_invocation_checks_admission_before_task_execution() {
    let runtime = runtime();
    runtime
        .inventory()
        .unwrap()
        .managed_connections()
        .stop_admission();
    let started = Arc::new(AtomicUsize::new(0));
    assert!(runtime.run_task(Read(started.clone()), 0).is_err());
    assert_eq!(started.load(Ordering::SeqCst), 0);
}
