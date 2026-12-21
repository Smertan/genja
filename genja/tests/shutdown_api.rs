//! Public runtime shutdown defaults, overrides, and shared observation.

use genja::{Genja, genja_task};
use genja_core::{
    Settings,
    inventory::{BaseBuilderHost, Host, Hosts, Inventory},
    settings::{CoreConfig, RunnerConfig},
    task::{HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess, Tasks},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Semaphore, oneshot};

fn runtime(timeout: Duration) -> Genja {
    let mut hosts = Hosts::new();
    hosts.add_host("router1", Host::builder().hostname("192.0.2.1").build());
    Genja::builder(Inventory::builder().hosts(hosts).build())
        .with_settings(
            Settings::builder()
                .core(CoreConfig::builder().shutdown_timeout(timeout).build())
                .runner(
                    RunnerConfig::builder()
                        .cleanup_timeout(Duration::from_millis(1))
                        .build(),
                )
                .build(),
        )
        .build()
        .unwrap()
}

#[test]
fn synchronous_shutdown_is_shared_by_filtered_views_and_rejects_new_runs() {
    let runtime = runtime(Duration::from_secs(30));
    let view = runtime.filter_hosts(|_| true).unwrap();
    let report = view.shutdown().unwrap();
    assert!(report.is_successful());
    let again = runtime
        .shutdown_with_timeout(Duration::from_secs(180))
        .unwrap();
    assert_eq!(report.shutdown_id, again.shutdown_id);
    assert_eq!(report.elapsed_seconds, again.elapsed_seconds);
    assert!(runtime.run_tasks(Tasks::new(), 0).is_err());
}

struct Hold {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Arc<Semaphore>,
}

#[genja_task(name = "shutdown_api_hold")]
impl Hold {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.entered
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(())
            .unwrap();
        self.release.acquire().await.unwrap().forget();
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

#[tokio::test]
async fn configured_shutdown_reports_actual_task_work_without_using_runner_cleanup_timeout() {
    let runtime = runtime(Duration::from_millis(40));
    let (entered, started) = oneshot::channel();
    let release = Arc::new(Semaphore::new(0));
    let task_runtime = runtime.clone();
    let task_release = release.clone();
    let invocation = tokio::spawn(async move {
        task_runtime
            .run_task_async(
                Hold {
                    entered: Mutex::new(Some(entered)),
                    release: task_release,
                },
                0,
            )
            .await
    });
    started.await.unwrap();
    let report = runtime.shutdown_async().await.unwrap();
    assert!(!report.is_successful());
    assert!(report.elapsed_seconds >= 0.04);
    assert_eq!(report.pending_tasks.len(), 1);
    assert_eq!(report.pending_tasks[0].task_name, "shutdown_api_hold");
    release.add_permits(1);
    assert_eq!(
        invocation.await.unwrap().unwrap().task_results()[0]
            .passed_hosts()
            .len(),
        1
    );
    let again = runtime.shutdown_async().await.unwrap();
    assert_eq!(again.pending_tasks, report.pending_tasks);
    assert_eq!(again.elapsed_seconds, report.elapsed_seconds);
}

#[tokio::test]
async fn explicit_override_bounds_observation_and_cancellation_preserves_the_first_deadline() {
    let runtime = runtime(Duration::from_secs(30));
    let pool = runtime.inventory().unwrap().managed_connections();
    let guard = pool.admit_task("held", "router1").unwrap();
    let observer = runtime.clone();
    let waiter = tokio::spawn(async move {
        observer
            .shutdown_with_timeout_async(Duration::from_millis(40))
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), pool.wait_for_admission_stop())
        .await
        .unwrap();
    waiter.abort();
    let report = tokio::time::timeout(
        Duration::from_secs(2),
        runtime.shutdown_with_timeout_async(Duration::from_secs(180)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(report.pending_tasks.len(), 1);
    assert!(!report.is_successful());
    drop(guard);
    assert_eq!(
        runtime.shutdown_async().await.unwrap().shutdown_id,
        report.shutdown_id
    );
}

#[tokio::test]
async fn invalid_timeout_and_synchronous_calls_in_tokio_do_not_stop_admission() {
    let runtime = runtime(Duration::from_secs(30));
    assert!(runtime.shutdown().is_err());
    assert!(
        runtime
            .shutdown_with_timeout_async(Duration::ZERO)
            .await
            .is_err()
    );
    assert!(
        runtime
            .shutdown_with_timeout_async(Duration::MAX)
            .await
            .is_err()
    );
    assert!(
        !runtime
            .inventory()
            .unwrap()
            .managed_connections()
            .is_shutting_down()
    );
    assert!(runtime.shutdown_async().await.unwrap().is_successful());
}
