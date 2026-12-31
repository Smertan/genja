//! Runtime-wide regressions for managed retention across scheduling and views.

use async_trait::async_trait;
use genja::{Genja, ResultOutcome, ResultScope};
use genja_core::Settings;
use genja_core::inventory::{
    BaseBuilderHost, ConnectionCloseError, ConnectionCounters, ConnectionHandle, ConnectionKey,
    ConnectionOpenError, Host, Hosts, Inventory, ResolvedConnectionParams,
};
use genja_core::settings::{CoreConfig, RunnerConfig};
use genja_core::task::{
    HostTaskResult, Task, TaskError, TaskExecutionMode, TaskInfo, TaskProcessor,
    TaskProcessorContext, TaskResults, TaskRuntimeContext, TaskSuccess, Tasks,
};
use genja_plugin_manager::PluginManager;
use genja_plugin_manager::plugin_types::{Plugin, PluginConnection, PluginProcessor, Plugins};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, oneshot};

/// Minimal plugin fixture, registered through the same public API as user plugins.
struct Session {
    key: ConnectionKey,
    alive: bool,
}

impl Plugin for Session {
    fn name(&self) -> String {
        self.key.plugin_name.clone()
    }
}

#[async_trait]
impl PluginConnection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
        Box::new(Self {
            key: key.clone(),
            alive: false,
        })
    }

    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        self.alive = true;
        Ok(())
    }

    fn is_alive(&self) -> bool {
        self.alive
    }

    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        self.alive = false;
        Ok(self.key.clone())
    }
}

#[derive(Default)]
struct Trace {
    handles: Mutex<Vec<(&'static str, ConnectionHandle)>>,
    completed: Mutex<HashMap<&'static str, usize>>,
    started: AtomicUsize,
}

struct Record {
    name: &'static str,
    trace: Arc<Trace>,
    delay: Duration,
    previous: Option<(&'static str, usize)>,
}

struct FailFinish;

impl Plugin for FailFinish {
    fn name(&self) -> String {
        "fail_finish".into()
    }
}

impl PluginProcessor for FailFinish {
    fn processor(&self) -> Arc<dyn TaskProcessor> {
        Arc::new(Self)
    }
}

impl TaskProcessor for FailFinish {
    fn on_task_finish(
        &self,
        _: &TaskProcessorContext,
        _: &mut TaskResults,
    ) -> Result<(), genja::GenjaError> {
        Err(genja::GenjaError::Message(
            "controlled processor failure".into(),
        ))
    }
}

impl TaskInfo for Record {
    fn name(&self) -> &str {
        self.name
    }
    fn connection_plugin_name(&self) -> Option<&str> {
        Some("test")
    }
    fn processor_names(&self) -> Vec<&str> {
        if self.name == "fatal" {
            vec!["fail_finish"]
        } else {
            Vec::new()
        }
    }
}

#[async_trait]
impl Task for Record {
    async fn start_async(
        &self,
        _: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        if let Some((previous, hosts)) = self.previous {
            assert_eq!(
                self.trace.completed.lock().unwrap().get(previous),
                Some(&hosts),
                "all hosts must finish the preceding root before the next root starts"
            );
        }
        let handle = context.connection().unwrap().clone();
        self.trace
            .handles
            .lock()
            .unwrap()
            .push((self.name, handle.clone()));
        if !self.delay.is_zero() {
            self.trace.started.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
        }
        assert!(handle.lock().await.unwrap().is_alive());
        *self
            .trace
            .completed
            .lock()
            .unwrap()
            .entry(self.name)
            .or_default() += 1;
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
    fn execution_mode(&self) -> TaskExecutionMode {
        TaskExecutionMode::Async
    }
}

fn runtime(host_count: usize, runner: &str, workers: usize, core: CoreConfig) -> Genja {
    let mut hosts = Hosts::new();
    for index in 0..host_count {
        let name = format!("router{index}");
        hosts.add_host(name.clone(), Host::builder().hostname(name).build());
    }
    let mut plugins = PluginManager::new();
    plugins.register_plugin(Plugins::Processor(Box::new(FailFinish)));
    plugins.register_plugin(Plugins::Connection(Box::new(Session {
        key: ConnectionKey::new("", "test"),
        alive: false,
    })));
    plugins.register_plugin(Plugins::Connection(Box::new(Session {
        key: ConnectionKey::new("", "other"),
        alive: false,
    })));
    Genja::builder(Inventory::builder().hosts(hosts).build())
        .with_plugin_manager(plugins)
        .with_settings(
            Settings::builder()
                .core(core)
                .runner(
                    RunnerConfig::builder()
                        .plugin(runner)
                        .worker_count(workers)
                        .build(),
                )
                .build(),
        )
        .build()
        .unwrap()
}

fn record(name: &'static str, trace: &Arc<Trace>) -> Record {
    Record {
        name,
        trace: trace.clone(),
        delay: Duration::ZERO,
        previous: None,
    }
}

fn counters(runtime: &Genja) -> ConnectionCounters {
    runtime
        .inventory()
        .unwrap()
        .connections()
        .connection_counters_for("test")
        .unwrap()
}

/// Yield to actual opening/closing workers without automatically advancing a paused clock.
async fn until(mut predicate: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(
            std::time::Instant::now() < deadline,
            "controlled worker did not progress"
        );
        tokio::task::yield_now().await;
    }
}

fn assert_one_generation_per_host(trace: &Trace, expected_hosts: usize) {
    let mut generations = HashMap::new();
    for (_, handle) in trace.handles.lock().unwrap().iter() {
        let previous = generations.insert(handle.key().hostname.clone(), handle.generation());
        assert!(previous.is_none_or(|previous| previous == handle.generation()));
        assert_eq!(handle.usage().leases, 0);
        assert_eq!(handle.usage().operations, 0);
    }
    assert_eq!(generations.len(), expected_hosts);
}

#[tokio::test]
async fn default_invocations_close_before_return_and_expose_uniform_results() {
    let runtime = runtime(1, "serial", 1, CoreConfig::default());
    let trace = Arc::new(Trace::default());
    for name in ["first", "second"] {
        let run = runtime
            .run_task_async(record(name, &trace), 0)
            .await
            .unwrap();
        assert_eq!(run.task_results().len(), 1);
        assert_eq!(run.task_results()[0].passed_hosts().len(), 1);
        assert_eq!(run.cleanup().entries.len(), 1);
        assert!(run.cleanup().is_successful());
        assert_eq!(
            run.cleanup().entries[0].disposition,
            genja_core::inventory::RunCleanupDisposition::Closed
        );
        let json: serde_json::Value = serde_json::from_str(&run.to_json_string().unwrap()).unwrap();
        assert!(json["task_results"][0]["hosts"]["router0"]["outcome"]["passed"].is_object());
        assert_eq!(
            json["cleanup"]["entries"][0]["close"]["reason"],
            "run_finalization"
        );
    }
    assert_eq!(counters(&runtime).open_calls, 2);
    assert_eq!(counters(&runtime).close_calls, 2);
    {
        let handles = trace.handles.lock().unwrap();
        assert_ne!(handles[0].1.generation(), handles[1].1.generation());
    }
    let empty = runtime.run_tasks_async(Tasks::new(), 0).await.unwrap();
    assert!(empty.task_results().is_empty());
    assert!(empty.cleanup().entries.is_empty());
}

#[test]
fn result_selection_reuses_retained_generation_without_connection_side_effects() {
    for runner in ["serial", "threaded"] {
        // Keep one runtime alive for both invocations, as required by retained sessions.
        let executor = tokio::runtime::Runtime::new().unwrap();
        executor.block_on(async {
            let runtime = runtime(
                2,
                runner,
                2,
                CoreConfig::builder()
                    .connection_idle_timeout(Duration::from_secs(60))
                    .reuse_connections_across_runs(true)
                    .build(),
            );
            let trace = Arc::new(Trace::default());
            let warm = runtime
                .run_task_async(record("warm", &trace), 0)
                .await
                .unwrap();
            let frozen = serde_json::to_value(&warm).unwrap();
            let before = counters(&runtime);
            let selected = runtime
                .filter_by_result(
                    &warm.task_results()[0],
                    ResultOutcome::Passed,
                    ResultScope::RootOnly,
                )
                .unwrap();
            assert_eq!(counters(&runtime).open_calls, before.open_calls);
            assert_eq!(counters(&runtime).close_calls, before.close_calls);
            assert_eq!(serde_json::to_value(&warm).unwrap(), frozen);
            selected
                .run_task_async(record("revisit", &trace), 0)
                .await
                .unwrap();
            assert_one_generation_per_host(&trace, 2);
            assert_eq!(counters(&runtime).open_calls, 2);
            assert_eq!(counters(&runtime).close_calls, 0);
            let shutdown = selected.shutdown_async().await.unwrap();
            assert_eq!(shutdown.entries.len(), 2);
            assert_eq!(counters(&runtime).close_calls, 2);
            assert_eq!(
                runtime.shutdown_async().await.unwrap().shutdown_id,
                shutdown.shutdown_id
            );
            assert_eq!(serde_json::to_value(&warm).unwrap(), frozen);
        });
    }
}

#[test]
fn synchronous_invocations_observe_cleanup_before_temporary_runtime_teardown() {
    let runtime = runtime(2, "threaded", 2, CoreConfig::default());
    let run = runtime
        .run_task(record("sync", &Arc::new(Trace::default())), 0)
        .unwrap();
    assert_eq!(run.task_results()[0].passed_hosts().len(), 2);
    assert!(run.cleanup().is_successful());
    assert_eq!(counters(&runtime).close_calls, 2);
}

#[tokio::test]
async fn fatal_execution_keeps_completed_and_partial_roots_through_cleanup() {
    for runner in ["serial", "threaded"] {
        let runtime = runtime(2, runner, 2, CoreConfig::default());
        let trace = Arc::new(Trace::default());
        let mut tasks = Tasks::new();
        for name in ["before", "fatal", "unreached"] {
            tasks.add_task(record(name, &trace));
        }
        let error = runtime.run_tasks_async(tasks, 0).await.unwrap_err();
        let genja::GenjaError::Run(error) = error else {
            panic!("expected run error");
        };
        assert!(
            error
                .execution_error()
                .unwrap()
                .to_string()
                .contains("controlled processor failure")
        );
        assert_eq!(
            error
                .results()
                .task_results()
                .iter()
                .map(|root| root.task_name())
                .collect::<Vec<_>>(),
            ["before", "fatal"]
        );
        assert!(
            error
                .results()
                .task_results()
                .iter()
                .all(|root| root.passed_hosts().len() == 2)
        );
        assert!(error.results().cleanup().is_successful());
        assert_eq!(counters(&runtime).close_calls, 2);
    }
}

#[tokio::test]
async fn cancelled_invocation_requests_owned_cleanup_without_waiting() {
    let runtime = runtime(1, "serial", 1, CoreConfig::default());
    let view = runtime.clone();
    let (entered, handle) = oneshot::channel();
    let pending = tokio::spawn(async move {
        view.run_task_async(
            Hold {
                entered: Mutex::new(Some(entered)),
                release: Arc::new(Semaphore::new(0)),
            },
            0,
        )
        .await
    });
    let handle = handle.await.unwrap();
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    until(|| counters(&runtime).close_calls == 1).await;
    assert!(handle.usage().retiring);
    assert_eq!(handle.usage().leases, 0);
}

#[tokio::test(start_paused = true)]
async fn default_retention_spans_long_worker_batches_and_ten_short_roots() {
    for hosts in [50, 80] {
        let runtime = runtime(hosts, "threaded", 10, CoreConfig::default());
        let trace = Arc::new(Trace::default());
        let mut tasks = Tasks::new();
        let mut long = record("long", &trace);
        long.delay = Duration::from_secs(120);
        tasks.add_task(long);
        let mut previous = "long";
        for name in [
            "show0", "show1", "show2", "show3", "show4", "show5", "show6", "show7", "show8",
            "show9",
        ] {
            let mut short = record(name, &trace);
            short.previous = Some((previous, hosts));
            tasks.add_task(short);
            previous = name;
        }
        let drive_batches = async {
            for batch in 1..=hosts / 10 {
                until(|| trace.started.load(Ordering::SeqCst) == batch * 10).await;
                tokio::time::advance(Duration::from_secs(120)).await;
            }
        };
        let (results, ()) = tokio::join!(runtime.run_tasks_async(tasks, 0), drive_batches);
        let run = results.unwrap();
        assert_eq!(run.cleanup().entries.len(), hosts);
        assert!(run.cleanup().is_successful());
        let results = run.into_task_results();
        assert_eq!(results.len(), 11);
        assert!(
            results
                .iter()
                .all(|result| result.passed_hosts().len() == hosts)
        );
        assert_one_generation_per_host(&trace, hosts);
        assert_eq!(trace.handles.lock().unwrap().len(), hosts * 11);
        let counters = counters(&runtime);
        assert_eq!(counters.create_calls, hosts);
        assert_eq!(counters.open_calls, hosts);
        assert_eq!(counters.close_calls, hosts);
    }
}

#[tokio::test]
async fn retained_generations_survive_reuse_then_retire_reopen_and_shutdown() {
    use genja_core::inventory::{ConnectionCloseReason, RunCleanupDisposition};
    for runner in ["serial", "threaded"] {
        for expiry in [false, true] {
            let core = CoreConfig::builder()
                .connection_idle_timeout(if expiry {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(60)
                })
                .max_idle_connections(if expiry { None } else { Some(1) })
                .reuse_connections_across_runs(true)
                .build();
            let runtime = runtime(2, runner, 2, core);
            let first = runtime
                .filter_hosts(|host| host.hostname() == Some("router0"))
                .unwrap();
            let other = runtime
                .filter_hosts(|host| host.hostname() == Some("router1"))
                .unwrap();
            let trace = Arc::new(Trace::default());
            let warm = first
                .run_task_async(record("warm", &trace), 0)
                .await
                .unwrap();
            let original = trace.handles.lock().unwrap()[0].1.clone();
            let frozen = serde_json::to_value(warm.cleanup()).unwrap();
            assert_eq!(warm.cleanup_summary().retained, 1);
            first
                .run_task_async(record("reuse", &trace), 0)
                .await
                .unwrap();
            assert_eq!(
                trace.handles.lock().unwrap()[1].1.generation(),
                original.generation()
            );
            if !expiry {
                other
                    .run_task_async(record("other", &trace), 0)
                    .await
                    .unwrap();
            }
            until(|| original.usage().retiring).await;
            // Join maintenance's existing close, checking its first reason rather
            // than introducing a replacement close or another observation interval.
            let closed = runtime
                .inventory()
                .unwrap()
                .managed_connections()
                .request_close(original.clone())
                .wait()
                .await;
            assert!(closed.local_termination_confirmed());
            assert_eq!(
                closed.reason,
                if expiry {
                    ConnectionCloseReason::IdleExpiry
                } else {
                    ConnectionCloseReason::IdleCapacity
                }
            );
            let revisit = first
                .with_runner("threaded")
                .unwrap()
                .run_task_async(record("revisit", &trace), 0)
                .await
                .unwrap();
            let latest = trace.handles.lock().unwrap().last().unwrap().1.clone();
            assert_ne!(latest.generation(), original.generation());
            assert_eq!(revisit.task_results()[0].passed_hosts().len(), 1);
            let shutdown = other.shutdown_async().await.unwrap();
            assert!(shutdown.is_successful());
            assert!(
                shutdown
                    .entries
                    .iter()
                    .all(|entry| entry.disposition == RunCleanupDisposition::Closed)
            );
            assert!(
                shutdown
                    .entries
                    .iter()
                    .any(|entry| entry.generation == Some(latest.generation()))
            );
            assert_eq!(counters(&runtime).create_calls, if expiry { 2 } else { 3 });
            assert_eq!(
                counters(&runtime).open_calls,
                counters(&runtime).close_calls
            );
            assert_eq!(serde_json::to_value(warm.cleanup()).unwrap(), frozen);
            assert_eq!(warm.task_results()[0].passed_hosts().len(), 1);
            assert_eq!(
                runtime.shutdown_async().await.unwrap().shutdown_id,
                shutdown.shutdown_id
            );
            assert!(
                first
                    .run_task_async(record("rejected", &trace), 0)
                    .await
                    .is_err()
            );
        }
    }
}

struct OtherPlugin(Record);
impl TaskInfo for OtherPlugin {
    fn name(&self) -> &str {
        self.0.name
    }
    fn connection_plugin_name(&self) -> Option<&str> {
        Some("other")
    }
}
#[async_trait]
impl Task for OtherPlugin {
    async fn start_async(
        &self,
        host: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        self.0.start_async(host, context).await
    }
    fn execution_mode(&self) -> TaskExecutionMode {
        TaskExecutionMode::Async
    }
}

#[tokio::test]
async fn one_host_with_two_plugins_reuses_each_generation_and_reports_two_instances() {
    let runtime = runtime(1, "serial", 1, CoreConfig::default());
    let trace = Arc::new(Trace::default());
    let mut tasks = Tasks::new();
    tasks.add_task(record("first", &trace));
    tasks.add_task(OtherPlugin(record("other", &trace)));
    tasks.add_task(record("revisit", &trace));
    let run = runtime.run_tasks_async(tasks, 0).await.unwrap();
    assert!(
        run.task_results()
            .iter()
            .all(|root| root.passed_hosts().len() == 1)
    );
    assert_eq!(run.cleanup_summary().total, 2);
    assert_eq!(run.cleanup_summary().closed, 2);
    let handles = trace.handles.lock().unwrap();
    assert_eq!(handles[0].1.generation(), handles[2].1.generation());
    assert_ne!(handles[0].1.generation(), handles[1].1.generation());
    assert!(
        run.cleanup_details()
            .iter()
            .all(|entry| entry.hostname == "router0")
    );
    let mut plugins: Vec<_> = run
        .cleanup_details()
        .iter()
        .map(|entry| entry.plugin_name.as_str())
        .collect();
    plugins.sort_unstable();
    assert_eq!(plugins, ["other", "test"]);
    assert_eq!(counters(&runtime).close_calls, 1);
    assert_eq!(
        runtime
            .inventory()
            .unwrap()
            .connections()
            .connection_counters_for("other")
            .unwrap()
            .close_calls,
        1
    );
}

#[tokio::test(start_paused = true)]
async fn unlimited_inventory_reuses_connections_after_disjoint_filtered_host_visits() {
    for (runner, workers) in [("serial", 1), ("threaded", 4)] {
        let runtime = runtime(
            80,
            runner,
            workers,
            CoreConfig::builder()
                .connection_idle_timeout(Duration::from_secs(3600))
                .reuse_connections_across_runs(true)
                .build(),
        );
        let trace = Arc::new(Trace::default());
        let first = runtime
            .filter_hosts(|host| {
                host.hostname()
                    .unwrap()
                    .trim_start_matches("router")
                    .parse::<usize>()
                    .unwrap()
                    < 40
            })
            .unwrap();
        let other = runtime
            .filter_hosts(|host| {
                host.hostname()
                    .unwrap()
                    .trim_start_matches("router")
                    .parse::<usize>()
                    .unwrap()
                    >= 40
            })
            .unwrap();
        assert_eq!(
            first
                .run_task_async(record("first_subset", &trace), 0)
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap()
                .passed_hosts()
                .len(),
            40
        );
        tokio::time::advance(Duration::from_secs(300)).await;
        assert_eq!(
            other
                .run_task_async(record("other_subset", &trace), 0)
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap()
                .passed_hosts()
                .len(),
            40
        );
        tokio::time::advance(Duration::from_secs(300)).await;
        assert_eq!(
            first
                .with_runner("threaded")
                .unwrap()
                .run_task_async(record("revisit", &trace), 0)
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap()
                .passed_hosts()
                .len(),
            40
        );
        assert_one_generation_per_host(&trace, 80);
        assert_eq!(trace.handles.lock().unwrap().len(), 120);
        assert_eq!(counters(&runtime).create_calls, 80);
        assert_eq!(counters(&runtime).open_calls, 80);
        assert_eq!(counters(&runtime).close_calls, 0);
        let shutdown = runtime.shutdown_async().await.unwrap();
        assert!(shutdown.is_successful());
        assert_eq!(shutdown.entries.len(), 80);
        assert_eq!(counters(&runtime).close_calls, 80);
    }
}

struct Hold {
    entered: Mutex<Option<oneshot::Sender<ConnectionHandle>>>,
    release: Arc<Semaphore>,
}

impl TaskInfo for Hold {
    fn name(&self) -> &str {
        "hold"
    }
    fn connection_plugin_name(&self) -> Option<&str> {
        Some("test")
    }
}

#[async_trait]
impl Task for Hold {
    async fn start_async(
        &self,
        _: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        let handle = context.connection().unwrap().clone();
        self.entered
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(handle.clone())
            .unwrap();
        self.release.acquire().await.unwrap().forget();
        assert!(handle.lock().await.unwrap().is_alive());
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
    fn execution_mode(&self) -> TaskExecutionMode {
        TaskExecutionMode::Async
    }
}

#[tokio::test]
async fn filtered_concurrent_runs_keep_shared_usage_protected_while_other_hosts_retire() {
    for core in [
        CoreConfig::builder()
            .connection_idle_timeout(Duration::from_millis(25))
            .build(),
        CoreConfig::builder().max_idle_connections(0).build(),
        CoreConfig::builder()
            .connection_idle_timeout(Duration::from_millis(25))
            .max_idle_connections(0)
            .build(),
    ] {
        let runtime = runtime(2, "threaded", 1, core);
        let view = runtime
            .filter_hosts(|host| host.hostname() == Some("router0"))
            .unwrap();
        let other = runtime
            .filter_hosts(|host| host.hostname() == Some("router1"))
            .unwrap();
        let first_view = view.with_runner("serial").unwrap();
        let second_view = view.clone();
        let (first_started, first_handle) = oneshot::channel();
        let (second_started, second_handle) = oneshot::channel();
        let first_release = Arc::new(Semaphore::new(0));
        let second_release = Arc::new(Semaphore::new(0));
        let first_gate = first_release.clone();
        let second_gate = second_release.clone();
        let first = tokio::spawn(async move {
            first_view
                .run_task_async(
                    Hold {
                        entered: Mutex::new(Some(first_started)),
                        release: first_gate,
                    },
                    0,
                )
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap()
        });
        let first_handle = tokio::time::timeout(Duration::from_secs(3), first_handle)
            .await
            .unwrap()
            .unwrap();
        let second = tokio::spawn(async move {
            second_view
                .run_task_async(
                    Hold {
                        entered: Mutex::new(Some(second_started)),
                        release: second_gate,
                    },
                    0,
                )
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap()
        });
        let second_handle = tokio::time::timeout(Duration::from_secs(3), second_handle)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first_handle.generation(), second_handle.generation());
        assert_eq!(second_handle.usage().leases, 2);
        assert_eq!(second_handle.usage().runs, 2);
        let trace = Arc::new(Trace::default());
        assert_eq!(
            other
                .run_task_async(record("unrelated", &trace), 0)
                .await
                .map(|run| run.into_task_results().remove(0))
                .unwrap()
                .passed_hosts()
                .len(),
            1
        );
        until(|| counters(&runtime).close_calls == 1).await;
        assert!(!second_handle.usage().retiring);
        first_release.add_permits(1);
        assert_eq!(first.await.unwrap().passed_hosts().len(), 1);
        assert_eq!(second_handle.usage().leases, 1);
        assert_eq!(second_handle.usage().runs, 1);
        assert_eq!(counters(&runtime).close_calls, 1);
        assert!(second_handle.lock().await.unwrap().is_alive());
        second_release.add_permits(1);
        assert_eq!(second.await.unwrap().passed_hosts().len(), 1);
        until(|| counters(&runtime).close_calls == 2).await;
        assert_eq!(counters(&runtime).create_calls, 2);
        assert!(first_handle.lock().await.is_err());
        assert!(second_handle.lock().await.is_err());
    }
}
