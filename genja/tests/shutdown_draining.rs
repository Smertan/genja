//! Runtime scheduling and actual worker lifetimes at manager shutdown.

use genja::{Genja, async_trait, genja_task};
use genja_core::task::{
    BlockingTaskRuntimeContext, HostTaskResult, Task, TaskError, TaskExecutionMode, TaskFailure,
    TaskInfo, TaskRetryConfig, TaskRuntimeContext, TaskSuccess, Tasks,
};
use genja_core::{
    Settings,
    inventory::{BaseBuilderHost, Host, Hosts, Inventory},
    settings::RunnerConfig,
};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Semaphore, oneshot};

fn runtime(hosts: usize, runner: &str) -> Genja {
    let mut inventory = Hosts::new();
    for index in 0..hosts {
        inventory.add_host(
            format!("router{index}"),
            Host::builder().hostname("192.0.2.1").build(),
        );
    }
    Genja::builder(Inventory::builder().hosts(inventory).build())
        .with_settings(
            Settings::builder()
                .runner(
                    RunnerConfig::builder()
                        .plugin(runner)
                        .worker_count(1)
                        .build(),
                )
                .build(),
        )
        .build()
        .unwrap()
}

struct Count(Arc<AtomicUsize>);
#[genja_task(name = "later")]
impl Count {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

struct Hold {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Arc<Semaphore>,
    starts: Arc<AtomicUsize>,
    child: Arc<AtomicUsize>,
}
impl TaskInfo for Hold {
    fn name(&self) -> &str {
        "parent"
    }
}
#[async_trait]
impl Task for Hold {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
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
    fn execution_mode(&self) -> TaskExecutionMode {
        TaskExecutionMode::Async
    }
    fn sub_tasks(&self) -> Vec<Arc<dyn Task>> {
        vec![Arc::new(Count(self.child.clone()))]
    }
}

#[tokio::test]
async fn shutdown_skips_queued_hosts_subtasks_and_later_roots_in_both_runners() {
    for runner in ["serial", "threaded"] {
        let runtime = runtime(2, runner);
        let pool = runtime.inventory().unwrap().managed_connections().clone();
        let (entered, started) = oneshot::channel();
        let release = Arc::new(Semaphore::new(0));
        let starts = Arc::new(AtomicUsize::new(0));
        let child = Arc::new(AtomicUsize::new(0));
        let later = Arc::new(AtomicUsize::new(0));
        let mut tasks = Tasks::new();
        tasks.add_task(Hold {
            entered: Mutex::new(Some(entered)),
            release: release.clone(),
            starts: starts.clone(),
            child: child.clone(),
        });
        tasks.add_task(Count(later.clone()));
        let invocation = tokio::spawn(async move { runtime.run_tasks_async(tasks, 1).await });
        tokio::time::timeout(Duration::from_secs(2), started)
            .await
            .unwrap()
            .unwrap();
        let shutdown = pool.request_shutdown(Duration::from_secs(1)).unwrap();
        release.add_permits(1);
        let report = shutdown.wait().await;
        assert!(report.is_successful());
        let run = invocation.await.unwrap().unwrap();
        assert_eq!(run.task_results()[0].passed_hosts().len(), 1);
        assert_eq!(run.task_results()[0].skipped_hosts().len(), 1);
        assert_eq!(
            run.task_results()[0]
                .sub_task("later")
                .unwrap()
                .skipped_hosts()
                .len(),
            2
        );
        assert_eq!(run.task_results()[1].skipped_hosts().len(), 2);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(child.load(Ordering::SeqCst), 0);
        assert_eq!(later.load(Ordering::SeqCst), 0);
    }
}

struct Blocking {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Arc<(Mutex<bool>, Condvar)>,
    finished: Arc<AtomicUsize>,
}
#[genja_task(name = "blocking_without_connection")]
impl Blocking {
    fn start(&self, _: &Host, _: &BlockingTaskRuntimeContext) -> Result<HostTaskResult, TaskError> {
        self.entered
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(())
            .unwrap();
        let (lock, changed) = &*self.release;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = changed.wait(released).unwrap();
        }
        self.finished.fetch_add(1, Ordering::SeqCst);
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_waiter_does_not_hide_a_connection_free_blocking_body() {
    let runtime = runtime(1, "threaded");
    let pool = runtime.inventory().unwrap().managed_connections().clone();
    let (entered, started) = oneshot::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let finished = Arc::new(AtomicUsize::new(0));
    let task = Blocking {
        entered: Mutex::new(Some(entered)),
        release: release.clone(),
        finished: finished.clone(),
    };
    let caller = tokio::spawn(async move { runtime.run_task_async(task, 0).await });
    started.await.unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    let report = pool
        .request_shutdown(Duration::from_millis(30))
        .unwrap()
        .wait()
        .await;
    // Release even when an assertion below fails, so the test never strands a worker.
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
    assert!(!report.is_successful());
    assert_eq!(report.pending_tasks.len(), 1);
    assert_eq!(
        report.pending_tasks[0].task_name,
        "blocking_without_connection"
    );
    assert!(report.entries.is_empty());
    tokio::time::timeout(Duration::from_secs(2), async {
        while finished.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

struct Retry {
    attempts: Arc<AtomicUsize>,
    retry: TaskRetryConfig,
}
impl TaskInfo for Retry {
    fn name(&self) -> &str {
        "retry_wait"
    }
    fn retry_config(&self) -> Option<&TaskRetryConfig> {
        Some(&self.retry)
    }
}
#[async_trait]
impl Task for Retry {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(HostTaskResult::failed(
            TaskFailure::new(std::io::Error::other("retryable")).with_retryable(true),
        ))
    }
    fn execution_mode(&self) -> TaskExecutionMode {
        TaskExecutionMode::Async
    }
}

#[tokio::test]
async fn shutdown_wakes_retry_waits_without_starting_another_attempt() {
    let runtime = runtime(1, "serial");
    let pool = runtime.inventory().unwrap().managed_connections().clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let task = Retry {
        attempts: attempts.clone(),
        retry: TaskRetryConfig::builder()
            .allow(true)
            .max_attempts(3)
            .delay_ms(60_000)
            .build(),
    };
    let caller = tokio::spawn(async move { runtime.run_task_async(task, 0).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while attempts.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        pool.request_shutdown(Duration::from_secs(1))
            .unwrap()
            .wait()
            .await
            .is_successful()
    );
    let run = caller.await.unwrap().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(run.task_results()[0].failed_hosts().len(), 1);
}

struct Escaped(Arc<Mutex<Option<TaskRuntimeContext>>>);
#[genja_task(name = "escaped_context")]
impl Escaped {
    async fn start_async(
        &self,
        _: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        *self.0.lock().unwrap() = Some(context.clone());
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

#[tokio::test]
async fn retaining_a_context_does_not_extend_actual_task_work() {
    let runtime = runtime(1, "serial");
    let saved = Arc::new(Mutex::new(None));
    runtime
        .run_task_async(Escaped(saved.clone()), 0)
        .await
        .unwrap();
    assert!(
        saved
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .retain_task_usage()
            .is_none()
    );
    assert!(
        runtime
            .inventory()
            .unwrap()
            .managed_connections()
            .request_shutdown(Duration::from_secs(1))
            .unwrap()
            .wait()
            .await
            .is_successful()
    );
}
