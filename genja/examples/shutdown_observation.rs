//! Application-owned interrupt handling; importing Genja installs no signal handlers.

use genja::genja_core::inventory::{BaseBuilderHost, Host, Hosts, Inventory};
use genja::genja_core::task::{HostTaskResult, TaskError, TaskRuntimeContext, TaskSuccess};
use genja::genja_core::{Settings, settings::CoreConfig, task::Task};
use genja::{ConnectionShutdownReport, Genja, RunResults, genja_task};
use std::{error::Error, io, time::Duration};

/// Signal registrations owned by this example application, not by Genja.
struct ApplicationSignals {
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
    #[cfg(windows)]
    interrupt: tokio::signal::windows::CtrlC,
}

impl ApplicationSignals {
    fn new() -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            interrupt: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
            #[cfg(unix)]
            terminate: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
            #[cfg(windows)]
            interrupt: tokio::signal::windows::ctrl_c()?,
        })
    }

    async fn wait(&mut self) -> io::Result<&'static str> {
        #[cfg(unix)]
        let (received, name) = tokio::select! {
            received = self.interrupt.recv() => (received, "Ctrl-C"),
            received = self.terminate.recv() => (received, "SIGTERM"),
        };
        #[cfg(windows)]
        let (received, name) = (self.interrupt.recv().await, "Ctrl-C");
        #[cfg(not(any(unix, windows)))]
        let (received, name) = (tokio::signal::ctrl_c().await.ok(), "Ctrl-C");
        received
            .map(|()| name)
            .ok_or_else(|| io::Error::other("application signal listener closed"))
    }
}

/// Run one invocation and always attempt bounded shutdown before propagating errors.
///
/// This is application code, not a Genja API. A first interrupt starts shutdown;
/// a further interrupt during observation exits immediately without claiming cleanup.
pub(crate) async fn run_application<T: Task + 'static>(
    genja: &Genja,
    task: T,
    max_depth: usize,
) -> Result<(Option<RunResults>, ConnectionShutdownReport), Box<dyn Error>> {
    // Register before task startup so a task's readiness means listeners are active.
    let mut signals = ApplicationSignals::new()?;
    let task_runtime = genja.clone();
    let mut invocation =
        tokio::spawn(async move { task_runtime.run_task_async(task, max_depth).await });
    let (completed, first_interrupt) = tokio::select! {
        result = &mut invocation => (Some(result), None),
        signal = signals.wait() => (None, Some(signal)),
    };
    let mut interrupted = false;
    if let Some(Ok(signal)) = &first_interrupt {
        println!("shutdown requested: {signal}");
        interrupted = true;
    }
    let mut signal_error = first_interrupt.and_then(Result::err);
    let mut signals_available = signal_error.is_none();
    let shutdown = genja.shutdown_async();
    tokio::pin!(shutdown);
    let observed = loop {
        tokio::select! {
            report = &mut shutdown => break report,
            signal = signals.wait(), if signals_available => {
                match signal {
                    Ok(signal) if interrupted => {
                        eprintln!("Further interrupt during shutdown; cleanup may be abandoned.");
                        std::process::exit(if signal == "SIGTERM" { 143 } else { 130 });
                    }
                    Ok(signal) => {
                        println!("shutdown requested: {signal}");
                        interrupted = true;
                    }
                    Err(error) => {
                        signal_error = Some(error);
                        signals_available = false;
                    }
                }
            }
        }
    };
    if let Ok(report) = &observed {
        println!("shutdown report: {}", serde_json::to_string(report)?);
    } else {
        eprintln!("Shutdown observation could not be initialized.");
    }
    // Attempt cleanup first, then retain the original execution error as primary.
    let run = match completed {
        Some(result) => Some(result??),
        None => None,
    };
    if let Some(error) = signal_error {
        return Err(error.into());
    }
    Ok((run, observed?))
}

struct SlowTask;

#[genja_task(name = "slow_task")]
impl SlowTask {
    async fn start_async(
        &self,
        _: &Host,
        _: &TaskRuntimeContext,
    ) -> Result<HostTaskResult, TaskError> {
        println!("Task started; press Ctrl-C to request shutdown.");
        tokio::time::sleep(Duration::from_secs(120)).await;
        Ok(HostTaskResult::passed(TaskSuccess::new()))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut hosts = Hosts::new();
    hosts.add_host("router1", Host::builder().hostname("192.0.2.1").build());
    let genja = Genja::builder(Inventory::builder().hosts(hosts).build())
        .with_settings(
            Settings::builder()
                .core(
                    CoreConfig::builder()
                        .shutdown_timeout(Duration::from_secs(5))
                        .build(),
                )
                .build(),
        )
        .build()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(run_application(&genja, SlowTask, 0));
    // Do not turn an expired observation interval into an unbounded blocking-worker join.
    runtime.shutdown_timeout(Duration::ZERO);
    let (run, shutdown) = outcome?;
    if let Some(run) = run {
        println!(
            "passed hosts: {}",
            run.task_results()[0].passed_hosts().len()
        );
    }
    if !shutdown.is_successful() {
        return Err("shutdown observation incomplete; inspect the report".into());
    }
    Ok(())
}
