//! Invocation ownership and observation guarantees exposed by the managed pool.

use async_trait::async_trait;
use genja_core::inventory::{
    Connection, ConnectionCleanupBudget, ConnectionCloseError, ConnectionCloseReason,
    ConnectionKey, ConnectionManager, ConnectionOpenError, ConnectionOpenOptions, ConnectionRun,
    ManagedConnectionPool, ResolvedConnectionParams, RunCleanupDisposition,
};
use genja_core::settings::CoreConfig;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[derive(Debug)]
struct Session {
    key: ConnectionKey,
    calls: Arc<AtomicUsize>,
    fail: bool,
}

#[async_trait]
impl Connection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(Self {
            key: key.clone(),
            calls: self.calls.clone(),
            fail: self.fail,
        })
    }
    fn is_alive(&self) -> bool {
        true
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        Ok(())
    }
    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            Err("controlled run cleanup failure".into())
        } else {
            Ok(self.key.clone())
        }
    }
}

fn setup(core: CoreConfig, fail: bool) -> (ManagedConnectionPool, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        Some(Arc::new(tokio::sync::Mutex::new(Session {
            key: key.clone(),
            calls: counter.clone(),
            fail,
        })) as Arc<tokio::sync::Mutex<dyn Connection>>)
    }));
    let pool = manager.managed_pool();
    pool.configure_retention(&core).unwrap();
    (pool, calls)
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

#[tokio::test]
async fn default_finalization_closes_once_and_a_new_invocation_opens_a_new_generation() {
    let (pool, calls) = setup(CoreConfig::default(), false);
    let run = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    let old = lease.handle();
    drop(lease);
    let finalization = pool.request_run_finalization(&run, Duration::from_secs(1));
    let report = finalization.wait().await;
    assert!(report.is_successful());
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].disposition, RunCleanupDisposition::Closed);
    assert_eq!(
        report.entries[0].close.as_ref().unwrap().reason,
        ConnectionCloseReason::RunFinalization
    );
    let again = pool
        .request_run_finalization(&run, Duration::from_secs(2))
        .wait()
        .await;
    assert_eq!(again.elapsed_seconds, report.elapsed_seconds);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        pool.acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
            .await
            .is_err()
    );
    let next = ConnectionRun::new();
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &next)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(lease.handle().generation(), old.generation());
    drop(lease);
    assert!(
        pool.request_run_finalization(&next, Duration::from_secs(1))
            .wait()
            .await
            .is_successful()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn finishing_one_run_preserves_other_owners_until_the_last_run_finishes() {
    let (pool, calls) = setup(CoreConfig::default(), false);
    let first = ConnectionRun::new();
    let second = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let a = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &first)
        .await
        .unwrap()
        .unwrap();
    let b = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &second)
        .await
        .unwrap()
        .unwrap();
    drop(a);
    let report = pool
        .request_run_finalization(&first, Duration::from_secs(1))
        .wait()
        .await;
    assert!(report.is_successful());
    assert_eq!(report.entries[0].disposition, RunCleanupDisposition::Shared);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!b.handle().usage().retiring);
    assert!(b.handle().lock().await.unwrap().is_alive());
    drop(b);
    assert!(
        pool.request_run_finalization(&second, Duration::from_secs(1))
            .wait()
            .await
            .is_successful()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(report.entries[0].disposition, RunCleanupDisposition::Shared);
}

#[tokio::test]
async fn cross_run_reuse_retains_eligible_instances_and_empty_runs_still_report() {
    let core = CoreConfig::builder()
        .connection_idle_timeout(Duration::from_secs(120))
        .reuse_connections_across_runs(true)
        .build();
    let (pool, calls) = setup(core, false);
    let first = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &first)
        .await
        .unwrap()
        .unwrap();
    let generation = lease.handle().generation();
    drop(lease);
    let report = pool
        .request_run_finalization(&first, Duration::from_secs(1))
        .wait()
        .await;
    assert_eq!(
        report.entries[0].disposition,
        RunCleanupDisposition::Retained
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let second = ConnectionRun::new();
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.handle().generation(), generation);
    drop(lease);
    assert!(
        pool.request_run_finalization(&second, Duration::from_secs(1))
            .wait()
            .await
            .is_successful()
    );
    let empty = ConnectionRun::new();
    let report = pool
        .request_run_finalization(&empty, Duration::from_secs(1))
        .wait()
        .await;
    assert_eq!(report.run_id, empty.id());
    assert!(report.entries.is_empty());
}

#[tokio::test]
async fn failed_finalization_preserves_error_and_fences_the_generation() {
    let (pool, calls) = setup(CoreConfig::default(), true);
    let run = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    drop(lease);
    let report = pool
        .request_run_finalization(&run, Duration::from_secs(1))
        .wait()
        .await;
    assert!(!report.is_successful());
    assert_eq!(report.entries[0].disposition, RunCleanupDisposition::Failed);
    let next = ConnectionRun::new();
    let error = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &next)
        .await
        .unwrap_err();
    assert_eq!(
        error.cleanup_error().unwrap().message(),
        "controlled run cleanup failure"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn deferred_work_uses_one_observation_interval_and_timeout_cleanup_gets_no_reset() {
    for task_timeout_cleanup in [false, true] {
        let (pool, calls) = setup(CoreConfig::default(), false);
        let run = ConnectionRun::new();
        let options = ConnectionOpenOptions {
            cleanup: Arc::new(ConnectionCleanupBudget::new(Duration::from_millis(50))),
            ..Default::default()
        };
        let lease = pool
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
        let operation = handle.retain_usage().unwrap();
        drop(lease);
        let close = if task_timeout_cleanup {
            let close = pool.request_close(handle.clone());
            options.cleanup.record(Duration::from_millis(50));
            Some(close)
        } else {
            None
        };
        let limit = if task_timeout_cleanup {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(50)
        };
        let report = pool.request_run_finalization(&run, limit).wait().await;
        assert!(
            report.elapsed_seconds < 0.5,
            "cleanup must not get another per-instance interval"
        );
        assert_eq!(
            report.entries[0].disposition,
            RunCleanupDisposition::Deferred
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        drop(operation);
        let observed = close.unwrap_or_else(|| pool.request_close(handle));
        assert!(
            tokio::time::timeout(Duration::from_secs(2), observed.wait())
                .await
                .unwrap()
                .local_termination_confirmed()
        );
        assert_eq!(
            report.entries[0].disposition,
            RunCleanupDisposition::Deferred
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
