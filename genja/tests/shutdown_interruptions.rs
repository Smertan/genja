//! Process-owned signal examples run in isolated children, never the test runner.
#![cfg(unix)]

// Compile and exercise the exact helper shipped in the runnable example.
#[allow(dead_code)]
#[path = "../examples/shutdown_observation.rs"]
mod application;

use genja::{Genja, GenjaError, async_trait};
use genja_core::{
    Settings,
    inventory::{
        BaseBuilderHost, ConnectionCloseError, ConnectionKey, ConnectionOpenError, Host, Hosts,
        Inventory, ResolvedConnectionParams,
    },
    settings::{CoreConfig, RunnerConfig},
    task::{
        BlockingTaskRuntimeContext, HostTaskResult, Task, TaskError, TaskExecutionMode, TaskInfo,
        TaskRuntimeContext, TaskSuccess,
    },
};
use genja_plugin_manager::{
    PluginManager,
    plugin_types::{Plugin, PluginConnection, Plugins},
};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

struct Session(ConnectionKey, bool);
impl Plugin for Session {
    fn name(&self) -> String {
        "interrupt_session".into()
    }
}
#[async_trait]
impl PluginConnection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn PluginConnection> {
        Box::new(Self(key.clone(), self.1))
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        Ok(())
    }
    fn is_alive(&self) -> bool {
        true
    }
    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        println!("CLOSED");
        if self.1 {
            Err("controlled application close failure".into())
        } else {
            Ok(self.0.clone())
        }
    }
}

struct Work {
    mode: String,
    starts: Arc<AtomicUsize>,
}
impl TaskInfo for Work {
    fn name(&self) -> &str {
        "interrupt_work"
    }
    fn connection_plugin_name(&self) -> Option<&str> {
        Some("interrupt_session")
    }
}
impl Work {
    fn announce(&self) {
        self.starts.fetch_add(1, Ordering::SeqCst);
        println!("READY");
        std::io::stdout().flush().unwrap();
    }
    fn wait_release() -> Result<HostTaskResult, TaskError> {
        let mut release = String::new();
        std::io::stdin()
            .read_line(&mut release)
            .map_err(TaskError::new)?;
        println!("BODY_FINISHED");
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}
#[async_trait]
impl Task for Work {
    fn start(&self, _: &Host, _: &BlockingTaskRuntimeContext) -> Result<HostTaskResult, TaskError> {
        self.announce();
        Self::wait_release()
    }
    async fn start_async(
        &self,
        _: &Host,
        context: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        if matches!(self.mode.as_str(), "normal" | "error") {
            self.starts.fetch_add(1, Ordering::SeqCst);
            return Ok(HostTaskResult::passed(TaskSuccess::new()));
        }
        self.announce();
        let task_usage = context.retain_task_usage();
        let connection_usage = context
            .connection()
            .map(|connection| connection.retain_usage())
            .transpose()
            .map_err(TaskError::new)?;
        tokio::task::spawn_blocking(move || {
            let _task_usage = task_usage;
            let _connection_usage = connection_usage;
            Self::wait_release()
        })
        .await
        .map_err(TaskError::new)?
    }
    fn execution_mode(&self) -> TaskExecutionMode {
        if matches!(self.mode.as_str(), "blocking" | "cancel") {
            TaskExecutionMode::Blocking
        } else {
            TaskExecutionMode::Async
        }
    }
}

#[test]
fn child_application() {
    let Ok(mode) = std::env::var("GENJA_SHUTDOWN_EXAMPLE_CASE") else {
        return;
    };
    let mut hosts = Hosts::new();
    for index in 0..2 {
        hosts.add_host(
            format!("router{index}"),
            Host::builder().hostname("192.0.2.1").build(),
        );
    }
    let mut plugins = PluginManager::new();
    plugins.register_plugin(Plugins::Connection(Box::new(Session(
        ConnectionKey::new("", "interrupt_session"),
        mode == "error",
    ))));
    let timeout = if matches!(mode.as_str(), "pending" | "blocking" | "cancel") {
        Duration::from_millis(80)
    } else {
        Duration::from_secs(5)
    };
    let core = CoreConfig::builder()
        .shutdown_timeout(timeout)
        .connection_idle_timeout(Duration::from_secs(60))
        .reuse_connections_across_runs(mode != "error")
        .build();
    let genja = Genja::builder(Inventory::builder().hosts(hosts).build())
        .with_plugin_manager(plugins)
        .with_settings(
            Settings::builder()
                .core(core)
                .runner(
                    RunnerConfig::builder()
                        .plugin("serial")
                        .worker_count(1)
                        .build(),
                )
                .build(),
        )
        .build()
        .unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = genja.inventory().unwrap().managed_connections().clone();
    let outcome = runtime.block_on(async {
        tokio::spawn(async move {
            pool.wait_for_admission_stop().await;
            println!("ADMISSION_STOPPED");
            std::io::stdout().flush().unwrap();
        });
        let work = Work {
            mode: mode.clone(),
            starts: starts.clone(),
        };
        if mode == "cancel" {
            let task_runtime = genja.clone();
            let invocation =
                tokio::spawn(async move { task_runtime.run_task_async(work, 0).await });
            while starts.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            invocation.abort();
            let cancelled = invocation.await.unwrap_err();
            let report = genja.shutdown_async().await.unwrap();
            assert!(cancelled.is_cancelled());
            println!(
                "shutdown report: {}",
                serde_json::to_string(&report).unwrap()
            );
            println!("ORIGINAL_CANCELLATION");
            Ok((None, report))
        } else {
            application::run_application(&genja, work, 0).await
        }
    });
    runtime.shutdown_timeout(Duration::ZERO);
    if mode == "error" {
        let error = outcome.unwrap_err();
        let Some(GenjaError::Run(run)) = error.downcast_ref::<GenjaError>() else {
            panic!("original Run error lost: {error}");
        };
        assert_eq!(run.results().task_results()[0].passed_hosts().len(), 2);
        println!("ORIGINAL_RUN_ERROR");
    } else {
        let (run, _) = outcome.unwrap();
        if mode == "normal" {
            assert_eq!(run.unwrap().task_results()[0].passed_hosts().len(), 2);
        }
    }
    println!("STARTS={}", starts.load(Ordering::SeqCst));
}

struct ApplicationProcess {
    child: Child,
    lines: mpsc::Receiver<String>,
    reader: Option<thread::JoinHandle<()>>,
    output: Vec<String>,
}
impl ApplicationProcess {
    fn spawn(mode: &str) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_application", "--nocapture"])
            .env("GENJA_SHUTDOWN_EXAMPLE_CASE", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if sender.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            reader: Some(reader),
            output: Vec::new(),
        }
    }
    fn wait_line(&mut self, prefix: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for {prefix}: {error}; {:?}", self.output));
            let found = line.starts_with(prefix);
            self.output.push(line);
            if found {
                return;
            }
        }
    }
    fn signal(&self, signal: &str) {
        assert!(
            Command::new("kill")
                .args([signal, &self.child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }
    fn release(&mut self) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"release\n")
            .unwrap();
    }
    fn finish(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "child exceeded bound: {:?}",
                self.output
            );
            thread::sleep(Duration::from_millis(10));
        };
        self.reader.take().unwrap().join().unwrap();
        self.output.extend(self.lines.try_iter());
        status
    }
    fn report(&self) -> Value {
        self.output
            .iter()
            .find_map(|line| line.strip_prefix("shutdown report: "))
            .map(|json| serde_json::from_str(json).unwrap())
            .unwrap_or_else(|| panic!("report missing: {:?}", self.output))
    }
}
impl Drop for ApplicationProcess {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[test]
fn normal_and_failed_invocations_attempt_shutdown_and_preserve_run_errors() {
    for mode in ["normal", "error"] {
        let mut process = ApplicationProcess::spawn(mode);
        assert!(process.finish().success(), "{:?}", process.output);
        let report = process.report();
        assert_eq!(report["pending_tasks"], serde_json::json!([]));
        let expected = if mode == "error" { "failed" } else { "closed" };
        assert_eq!(report["entries"].as_array().unwrap().len(), 2);
        assert!(
            report["entries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["disposition"] == expected)
        );
        if mode == "error" {
            assert!(
                process
                    .output
                    .iter()
                    .any(|line| line == "ORIGINAL_RUN_ERROR")
            );
        }
    }
}

#[test]
fn ctrl_c_and_sigterm_drain_actual_work_and_skip_queued_hosts() {
    for signal in ["-INT", "-TERM"] {
        let mut process = ApplicationProcess::spawn("drain");
        process.wait_line("READY");
        process.signal(signal);
        process.wait_line("shutdown requested:");
        process.wait_line("ADMISSION_STOPPED");
        process.release();
        assert!(process.finish().success(), "{:?}", process.output);
        let report = process.report();
        assert_eq!(report["pending_tasks"], serde_json::json!([]));
        assert_eq!(report["entries"].as_array().unwrap().len(), 1);
        assert_eq!(report["entries"][0]["disposition"], "closed");
        assert!(process.output.iter().any(|line| line == "STARTS=1"));
        let body = process
            .output
            .iter()
            .position(|line| line == "BODY_FINISHED")
            .unwrap();
        let close = process
            .output
            .iter()
            .position(|line| line == "CLOSED")
            .unwrap();
        assert!(body < close);
    }
}

#[test]
fn async_and_blocking_work_outside_the_bound_stays_pending_without_closure() {
    for mode in ["pending", "blocking"] {
        let mut process = ApplicationProcess::spawn(mode);
        process.wait_line("READY");
        process.signal("-INT");
        assert!(process.finish().success(), "{:?}", process.output);
        let report = process.report();
        assert_eq!(report["pending_tasks"].as_array().unwrap().len(), 1);
        assert_eq!(report["entries"][0]["disposition"], "deferred");
        assert!(report["elapsed_seconds"].as_f64().unwrap() < 2.0);
        assert!(!process.output.iter().any(|line| line == "CLOSED"));
        assert!(process.output.iter().any(|line| line == "STARTS=1"));
    }
}

#[test]
fn cancelling_an_invocation_does_not_hide_its_actual_blocking_work() {
    let mut process = ApplicationProcess::spawn("cancel");
    assert!(process.finish().success(), "{:?}", process.output);
    let report = process.report();
    assert_eq!(report["pending_tasks"].as_array().unwrap().len(), 1);
    assert_eq!(report["entries"][0]["disposition"], "deferred");
    assert!(
        process
            .output
            .iter()
            .any(|line| line == "ORIGINAL_CANCELLATION")
    );
    assert!(!process.output.iter().any(|line| line == "CLOSED"));
}

#[test]
fn a_further_interrupt_can_abandon_shutdown_observation() {
    let mut process = ApplicationProcess::spawn("force");
    process.wait_line("READY");
    process.signal("-INT");
    process.wait_line("shutdown requested:");
    process.signal("-INT");
    assert_eq!(process.finish().code(), Some(130));
    // Forced exit makes no promise about destructors or backend close callbacks.
}

#[test]
fn sigkill_has_no_graceful_cleanup_guarantee() {
    use std::os::unix::process::ExitStatusExt;
    let mut process = ApplicationProcess::spawn("force");
    process.wait_line("READY");
    process.signal("-KILL");
    assert_eq!(process.finish().signal(), Some(9));
}
