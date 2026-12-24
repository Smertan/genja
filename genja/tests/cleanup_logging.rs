//! Correlated invocation logging through the public runtime API.

use genja::{Genja, GenjaError, RunResults, async_trait};
use genja_core::inventory::{
    BaseBuilderHost, ConnectionCloseError, ConnectionKey, ConnectionOpenError, Host, Hosts,
    Inventory, ResolvedConnectionParams,
};
use genja_core::task::{
    HostTaskResult, Task, TaskDefinition, TaskError, TaskExecutionMode, TaskInfo, TaskResults,
    TaskRunOptions, TaskRuntimeContext, TaskSuccess, Tasks,
};
use genja_plugin_manager::PluginManager;
use genja_plugin_manager::plugin_types::{Plugin, PluginConnection, PluginRunner, Plugins};
use log::{Level, Log, Metadata, Record};
use std::sync::{Arc, Mutex};

struct Capture(Mutex<Vec<(Level, String, String)>>);
static LOGS: Capture = Capture(Mutex::new(Vec::new()));

impl Log for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &Record<'_>) {
        self.0.lock().unwrap().push((
            record.level(),
            record.target().into(),
            record.args().to_string(),
        ));
    }
    fn flush(&self) {}
}

struct Read(&'static str);
impl TaskInfo for Read {
    fn name(&self) -> &str {
        self.0
    }
    fn connection_plugin_name(&self) -> Option<&str> {
        Some("reporting")
    }
}
#[async_trait]
impl Task for Read {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
    fn execution_mode(&self) -> TaskExecutionMode {
        TaskExecutionMode::Async
    }
}

struct Session {
    key: ConnectionKey,
    fail: bool,
}
impl Plugin for Session {
    fn name(&self) -> String {
        "reporting".into()
    }
}
#[async_trait]
impl PluginConnection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
        Box::new(Self {
            key: key.clone(),
            fail: self.fail,
        })
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        Ok(())
    }
    fn is_alive(&self) -> bool {
        true
    }
    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        if self.fail {
            Err("backend-sensitive-diagnostic".into())
        } else {
            Ok(self.key.clone())
        }
    }
}

struct BrokenRunner;
impl Plugin for BrokenRunner {
    fn name(&self) -> String {
        "broken".into()
    }
}
#[async_trait]
impl PluginRunner for BrokenRunner {
    async fn run_task(
        &self,
        _: &TaskDefinition,
        _: &Hosts,
        _: Option<Arc<dyn genja_core::task::TaskConnectionResolver>>,
        _: &genja_core::settings::RunnerConfig,
        _: TaskRunOptions,
    ) -> Result<TaskResults, GenjaError> {
        Err(GenjaError::Message("controlled runner failure".into()))
    }
}

fn runtime(fail: bool) -> Genja {
    let mut hosts = Hosts::new();
    hosts.add_host("router1", Host::builder().hostname("192.0.2.1").build());
    let mut plugins = PluginManager::new();
    plugins.register_plugin(Plugins::Connection(Box::new(Session {
        key: ConnectionKey::new("", "reporting"),
        fail,
    })));
    plugins.register_plugin(Plugins::Runner(Box::new(BrokenRunner)));
    Genja::builder(Inventory::builder().hosts(hosts).build())
        .with_plugin_manager(plugins)
        .build()
        .unwrap()
}

fn assert_summary(run: &RunResults) {
    let summary = run.cleanup_summary();
    let marker = format!("run_id={} ", summary.run_id);
    let records = LOGS.0.lock().unwrap();
    let found: Vec<_> = records
        .iter()
        .enumerate()
        .filter(|(_, (level, target, message))| {
            *level == Level::Info
                && target == "genja::cleanup"
                && message.starts_with("finished run cleanup:")
                && message.contains(&marker)
        })
        .collect();
    assert_eq!(found.len(), 1, "exactly one summary per invocation");
    let message = &found[0].1.2;
    for (name, count) in [
        ("total", summary.total),
        ("closed", summary.closed),
        ("failed", summary.failed),
        ("unconfirmed", summary.unconfirmed),
        ("deferred", summary.deferred),
        ("shared", summary.shared),
        ("retained", summary.retained),
    ] {
        assert!(message.contains(&format!("{name}={count} ")));
    }
    assert!(message.ends_with(&format!("elapsed_seconds={:.6}", summary.elapsed_seconds)));
}

#[tokio::test]
async fn summaries_correlate_lists_empty_concurrent_and_failed_invocations_without_backend_text() {
    log::set_logger(&LOGS).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
    let runtime = runtime(false);
    let mut tasks = Tasks::new();
    tasks.add_task(Read("first_root"));
    tasks.add_task(Read("second_root"));
    let list = runtime.run_tasks_async(tasks, 0).await.unwrap();
    assert_eq!(list.cleanup_summary().closed, 1);
    assert_summary(&list);
    let empty = runtime.run_tasks_async(Tasks::new(), 0).await.unwrap();
    assert_eq!(empty.cleanup_summary().total, 0);
    assert_summary(&empty);
    let (a, b) = tokio::join!(
        runtime.run_task_async(Read("concurrent_a"), 0),
        runtime.run_task_async(Read("concurrent_b"), 0)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.cleanup_summary().run_id, b.cleanup_summary().run_id);
    assert_summary(&a);
    assert_summary(&b);
    let broken = runtime.with_runner("broken").unwrap();
    let GenjaError::Run(error) = broken
        .run_task_async(Read("failed_execution"), 0)
        .await
        .unwrap_err()
    else {
        panic!("expected preserved run failure");
    };
    assert_summary(error.results());
    let failed = self::runtime(true);
    let GenjaError::Run(error) = failed
        .run_task_async(Read("failed_cleanup"), 0)
        .await
        .unwrap_err()
    else {
        panic!("expected cleanup failure");
    };
    assert_eq!(error.results().cleanup_summary().failed, 1);
    assert_summary(error.results());
    let marker = format!("run_id={} ", error.results().cleanup_summary().run_id);
    let records = LOGS.0.lock().unwrap();
    assert!(
        records
            .iter()
            .any(|(level, target, message)| *level == Level::Warn
                && target == "genja::cleanup"
                && message.contains(&marker)
                && message.contains("host=\"router1\"")
                && message.contains("plugin=\"reporting\"")
                && message.contains("diagnostic=backend_close_failed"))
    );
    assert!(
        records
            .iter()
            .all(|(_, _, message)| !message.contains("backend-sensitive-diagnostic"))
    );
    assert!(
        error.results().cleanup_details()[0]
            .close
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .message()
            .contains("backend-sensitive-diagnostic")
    );
}
