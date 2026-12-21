//! Bounded manager shutdown protects actual work beyond caller cancellation.

use async_trait::async_trait;
use genja_core::inventory::{
    Connection, ConnectionCleanupBudget, ConnectionCloseError, ConnectionCloseReason,
    ConnectionKey, ConnectionManager, ConnectionOpenError, ConnectionOpenOptions,
    ManagedConnectionPool, ResolvedConnectionParams, RunCleanupDisposition,
};
use genja_core::settings::CoreConfig;
use log::{Level, Log, Metadata, Record};
use std::sync::{
    Arc, Mutex, Once,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Semaphore, oneshot};

struct ShutdownLogs(Mutex<Vec<(Level, String, String)>>);
static LOGS: ShutdownLogs = ShutdownLogs(Mutex::new(Vec::new()));
static INIT_LOGGER: Once = Once::new();

impl Log for ShutdownLogs {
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

#[derive(Debug)]
struct Opening {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Semaphore,
}

#[derive(Debug, Clone)]
struct Session {
    key: ConnectionKey,
    opened: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
    opening: Option<Arc<Opening>>,
    fail: bool,
}

#[async_trait]
impl Connection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(Self {
            key: key.clone(),
            ..self.clone()
        })
    }
    fn is_alive(&self) -> bool {
        true
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        if let Some(opening) = &self.opening {
            let entered = opening.entered.lock().unwrap().take();
            if let Some(entered) = entered {
                entered.send(()).unwrap();
                opening.release.acquire().await.unwrap().forget();
            }
        }
        Ok(())
    }
    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        self.closed.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            Err("controlled shutdown close failure".into())
        } else {
            Ok(self.key.clone())
        }
    }
}

struct Fixture {
    pool: ManagedConnectionPool,
    opened: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
    opening: Option<Arc<Opening>>,
    entered: Option<oneshot::Receiver<()>>,
}

fn setup(core: CoreConfig, blocked: bool, fail: bool) -> Fixture {
    let opened = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let (entered, receiver) = oneshot::channel();
    let opening = blocked.then(|| {
        Arc::new(Opening {
            entered: Mutex::new(Some(entered)),
            release: Semaphore::new(0),
        })
    });
    let prototype = Session {
        key: ConnectionKey::new("", "ssh"),
        opened: opened.clone(),
        closed: closed.clone(),
        opening: opening.clone(),
        fail,
    };
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        Some(Arc::new(tokio::sync::Mutex::new(Session {
            key: key.clone(),
            ..prototype.clone()
        })) as Arc<tokio::sync::Mutex<dyn Connection>>)
    }));
    let pool = manager.managed_pool();
    pool.configure_retention(&core).unwrap();
    Fixture {
        pool,
        opened,
        closed,
        opening,
        entered: blocked.then_some(receiver),
    }
}

fn params() -> ResolvedConnectionParams {
    ResolvedConnectionParams {
        hostname: "192.0.2.1".into(),
        port: Some(22),
        username: None,
        password: None,
        platform: None,
        extras: None,
    }
}

async fn until(mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn shutdown_logs_one_correlated_summary_for_empty_closed_failed_and_deferred_reports() {
    INIT_LOGGER.call_once(|| {
        log::set_logger(&LOGS).unwrap();
        log::set_max_level(log::LevelFilter::Info);
    });
    for (open, fail, active) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let fixture = setup(CoreConfig::default(), false, fail);
        let run = fixture.pool.begin_run().unwrap();
        let mut parameters = params();
        parameters.password = Some("secret-shutdown-credential".into());
        let lease = if open {
            fixture
                .pool
                .acquire(
                    &ConnectionKey::new("router1", "ssh"),
                    &parameters,
                    &ConnectionOpenOptions::default(),
                    &run,
                )
                .await
                .unwrap()
        } else {
            None
        };
        let held = if active {
            lease
        } else {
            drop(lease);
            None
        };
        let task = active.then(|| fixture.pool.admit_task("held", "router1").unwrap());
        let report = fixture
            .pool
            .request_shutdown(Duration::from_millis(40))
            .unwrap()
            .wait()
            .await;
        let repeated = fixture
            .pool
            .request_shutdown(Duration::from_secs(180))
            .unwrap()
            .wait()
            .await;
        assert_eq!(repeated.shutdown_id, report.shutdown_id);
        let prefix = format!("finished shutdown: shutdown_id={} ", report.shutdown_id);
        let records: Vec<_> = LOGS
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, _, message)| message.starts_with(&prefix))
            .cloned()
            .collect();
        assert_eq!(records.len(), 1);
        let (level, target, message) = &records[0];
        assert_eq!(*level, Level::Info);
        assert_eq!(target, "genja::cleanup");
        for (name, count) in [
            ("total", usize::from(open)),
            ("closed", usize::from(open && !fail && !active)),
            ("failed", usize::from(fail)),
            ("unconfirmed", 0),
            ("deferred", usize::from(active)),
            ("pending_tasks", usize::from(active)),
            ("pending_openings", 0),
        ] {
            assert!(message.contains(&format!("{name}={count} ")), "{message}");
        }
        assert!(message.ends_with(&format!("elapsed_seconds={:.6}", report.elapsed_seconds)));
        assert!(!message.contains("secret-shutdown-credential"));
        assert!(!message.contains("controlled shutdown close failure"));
        drop(held);
        drop(task);
        if active {
            until(|| fixture.closed.load(Ordering::SeqCst) == 1).await;
        }
    }
}

#[tokio::test]
async fn closes_retained_instances_and_repeated_requests_share_the_first_report() {
    let fixture = setup(
        CoreConfig::builder()
            .connection_idle_timeout(Duration::from_secs(120))
            .reuse_connections_across_runs(true)
            .build(),
        false,
        false,
    );
    let run = fixture.pool.begin_run().unwrap();
    for index in 0..8 {
        drop(
            fixture
                .pool
                .acquire(
                    &ConnectionKey::new(format!("router{index}"), "ssh"),
                    &params(),
                    &ConnectionOpenOptions::default(),
                    &run,
                )
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let retained = fixture
        .pool
        .request_run_finalization(&run, Duration::from_secs(1))
        .wait()
        .await;
    assert!(
        retained
            .entries
            .iter()
            .all(|entry| entry.disposition == RunCleanupDisposition::Retained)
    );
    let shutdown = fixture
        .pool
        .request_shutdown(Duration::from_secs(1))
        .unwrap();
    let report = shutdown.wait().await;
    assert!(report.is_successful());
    assert_eq!(report.entries.len(), 8);
    assert!(
        report
            .entries
            .iter()
            .all(|entry| entry.close.as_ref().unwrap().reason == ConnectionCloseReason::Shutdown)
    );
    let repeated = fixture
        .pool
        .request_shutdown(Duration::from_secs(30))
        .unwrap()
        .wait()
        .await;
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        serde_json::to_value(repeated).unwrap()
    );
    assert_eq!(fixture.closed.load(Ordering::SeqCst), 8);
    assert_eq!(fixture.opened.load(Ordering::SeqCst), 8);
    assert!(fixture.pool.begin_run().is_err());
    assert!(
        fixture
            .pool
            .configure_retention(&CoreConfig::default())
            .is_err()
    );
}

#[tokio::test]
async fn one_total_deadline_defers_active_leases_and_does_not_rewrite_late_completion() {
    let fixture = setup(CoreConfig::default(), false, false);
    let run = fixture.pool.begin_run().unwrap();
    let mut leases = Vec::new();
    for index in 0..8 {
        leases.push(
            fixture
                .pool
                .acquire(
                    &ConnectionKey::new(format!("router{index}"), "ssh"),
                    &params(),
                    &ConnectionOpenOptions::default(),
                    &run,
                )
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let handles: Vec<_> = leases.iter().map(|lease| lease.handle()).collect();
    let operation = fixture
        .pool
        .request_shutdown(Duration::from_millis(40))
        .unwrap();
    let report = operation.wait().await;
    assert!(!report.is_successful());
    assert!(
        report.elapsed_seconds < 0.3,
        "one total interval, not one interval per host"
    );
    assert_eq!(report.entries.len(), 8);
    assert!(
        report
            .entries
            .iter()
            .all(|entry| entry.disposition == RunCleanupDisposition::Deferred)
    );
    assert_eq!(fixture.closed.load(Ordering::SeqCst), 0);
    assert!(handles[0].lock().await.unwrap().is_alive());
    drop(leases);
    until(|| fixture.closed.load(Ordering::SeqCst) == 8).await;
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        serde_json::to_value(operation.wait().await).unwrap()
    );
}

#[tokio::test]
async fn dropped_waiter_does_not_cancel_closure_and_external_task_tokens_are_counted() {
    let fixture = setup(CoreConfig::default(), false, false);
    let work = fixture.pool.admit_task("silent", "router1").unwrap();
    let handle = work.handle();
    let actual_worker = handle.retain().unwrap();
    drop(work);
    let operation = fixture
        .pool
        .request_shutdown(Duration::from_millis(40))
        .unwrap();
    let waiting = operation.clone();
    let waiter = tokio::spawn(async move { waiting.wait().await });
    waiter.abort();
    assert!(waiter.await.unwrap_err().is_cancelled());
    let report = operation.wait().await;
    assert_eq!(report.pending_tasks.len(), 1);
    assert_eq!(report.pending_tasks[0].task_name, "silent");
    assert!(report.entries.is_empty());
    drop(actual_worker);
    assert!(handle.retain().is_none());
    assert!(!report.is_successful());
    assert!(fixture.pool.admit_task("later", "router1").is_err());
}

#[tokio::test]
async fn timed_out_opening_remains_owned_after_its_caller_returns() {
    let mut fixture = setup(CoreConfig::default(), true, false);
    let run = fixture.pool.begin_run().unwrap();
    let pool = fixture.pool.clone();
    let caller = tokio::spawn(async move {
        let options = ConnectionOpenOptions {
            timeout: Some(Duration::from_millis(10)),
            cleanup: Arc::new(ConnectionCleanupBudget::new(Duration::from_millis(10))),
            ..Default::default()
        };
        pool.acquire(
            &ConnectionKey::new("router1", "ssh"),
            &params(),
            &options,
            &run,
        )
        .await
    });
    fixture.entered.take().unwrap().await.unwrap();
    let error = caller.await.unwrap().unwrap_err();
    assert!(!error.local_termination_confirmed());
    let operation = fixture
        .pool
        .request_shutdown(Duration::from_millis(30))
        .unwrap();
    let report = operation.wait().await;
    assert_eq!(report.pending_openings.len(), 1);
    assert_eq!(report.pending_openings[0].hostname, "router1");
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].generation, None);
    assert_eq!(fixture.closed.load(Ordering::SeqCst), 0);
    fixture.opening.as_ref().unwrap().release.add_permits(1);
    until(|| fixture.closed.load(Ordering::SeqCst) == 1).await;
    assert_eq!(operation.wait().await.pending_openings.len(), 1);
}

#[tokio::test]
async fn timeout_retirement_gets_no_new_observation_budget_from_shutdown() {
    let fixture = setup(CoreConfig::default(), false, false);
    let run = fixture.pool.begin_run().unwrap();
    let options = ConnectionOpenOptions {
        cleanup: Arc::new(ConnectionCleanupBudget::new(Duration::from_millis(20))),
        ..Default::default()
    };
    let lease = fixture
        .pool
        .acquire(
            &ConnectionKey::new("router1", "ssh"),
            &params(),
            &options,
            &run,
        )
        .await
        .unwrap()
        .unwrap();
    let handle = lease.handle();
    let usage = handle.retain_usage().unwrap();
    drop(lease);
    let close = fixture.pool.request_close(handle);
    options.cleanup.record(Duration::from_millis(20));
    let report = fixture
        .pool
        .request_shutdown(Duration::from_secs(1))
        .unwrap()
        .wait()
        .await;
    assert!(report.elapsed_seconds < 0.3);
    assert_eq!(
        report.entries[0].disposition,
        RunCleanupDisposition::Deferred
    );
    assert_eq!(
        report.entries[0].close.as_ref().unwrap().reason,
        ConnectionCloseReason::TaskTimeout
    );
    drop(usage);
    assert!(close.wait().await.local_termination_confirmed());
}

#[tokio::test]
async fn failed_close_is_fenced_and_empty_shutdown_is_successful() {
    let fixture = setup(CoreConfig::default(), false, true);
    let run = fixture.pool.begin_run().unwrap();
    drop(
        fixture
            .pool
            .acquire(
                &ConnectionKey::new("router1", "ssh"),
                &params(),
                &ConnectionOpenOptions::default(),
                &run,
            )
            .await
            .unwrap()
            .unwrap(),
    );
    let operation = fixture
        .pool
        .request_shutdown(Duration::from_secs(1))
        .unwrap();
    let report = operation.wait().await;
    assert_eq!(report.entries[0].disposition, RunCleanupDisposition::Failed);
    assert!(
        report.entries[0]
            .close
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .message()
            .contains("controlled shutdown")
    );
    assert!(!report.is_successful());
    assert!(fixture.pool.begin_run().is_err());
    assert_eq!(fixture.closed.load(Ordering::SeqCst), 1);
    let empty = setup(CoreConfig::default(), false, false)
        .pool
        .request_shutdown(Duration::from_secs(1))
        .unwrap()
        .wait()
        .await;
    assert!(empty.is_successful());
    assert!(empty.entries.is_empty());
}

#[test]
fn shutdown_observation_and_final_usage_release_survive_the_invoking_runtime() {
    let fixture = setup(CoreConfig::default(), false, false);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let run = fixture.pool.begin_run().unwrap();
    let lease = runtime
        .block_on(fixture.pool.acquire(
            &ConnectionKey::new("router1", "ssh"),
            &params(),
            &ConnectionOpenOptions::default(),
            &run,
        ))
        .unwrap()
        .unwrap();
    let shutdown = fixture
        .pool
        .request_shutdown(Duration::from_secs(1))
        .unwrap();
    runtime.shutdown_background();
    drop(lease);
    let observer_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let report = observer_runtime.block_on(shutdown.wait());
    assert!(report.is_successful());
    assert_eq!(report.entries.len(), 1);
    assert_eq!(fixture.closed.load(Ordering::SeqCst), 1);
}
