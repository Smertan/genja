//! Shared shutdown admission without revoking already admitted work.

use async_trait::async_trait;
use genja_core::inventory::{
    Connection, ConnectionCloseError, ConnectionFailureKind, ConnectionKey, ConnectionManager,
    ConnectionOpenError, ConnectionOpenOptions, ManagedConnectionPool, ResolvedConnectionParams,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, oneshot};

#[derive(Debug)]
struct OpenControl {
    ordinal: usize,
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Semaphore,
}

#[derive(Clone, Debug)]
struct Session {
    key: ConnectionKey,
    opened: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
    control: Option<Arc<OpenControl>>,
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
        let ordinal = self.opened.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(control) = &self.control {
            if ordinal == control.ordinal {
                control
                    .entered
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(())
                    .unwrap();
                control.release.acquire().await.unwrap().forget();
            }
        }
        Ok(())
    }
    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        self.closed.fetch_add(1, Ordering::SeqCst);
        Ok(self.key.clone())
    }
}

type Fixture = (
    ManagedConnectionPool,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    Option<(oneshot::Receiver<()>, Arc<OpenControl>)>,
);

fn setup(block_ordinal: Option<usize>) -> Fixture {
    let opened = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let blocked = block_ordinal.map(|ordinal| {
        let (entered, receiver) = oneshot::channel();
        (
            receiver,
            Arc::new(OpenControl {
                ordinal,
                entered: Mutex::new(Some(entered)),
                release: Semaphore::new(0),
            }),
        )
    });
    let prototype = Session {
        key: ConnectionKey::new("", "ssh"),
        opened: opened.clone(),
        closed: closed.clone(),
        control: blocked.as_ref().map(|(_, control)| control.clone()),
    };
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        Some(Arc::new(tokio::sync::Mutex::new(Session {
            key: key.clone(),
            ..prototype.clone()
        })) as Arc<tokio::sync::Mutex<dyn Connection>>)
    }));
    (manager.managed_pool(), opened, closed, blocked)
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

#[test]
fn admission_stop_is_idempotent_shared_and_isolated_from_independent_managers() {
    let (pool, opened, closed, _) = setup(None);
    let other = setup(None).0;
    let scope = pool.begin_run().unwrap();
    let clone = pool.clone();
    assert!(!pool.is_shutting_down());
    assert!(clone.stop_admission());
    assert!(pool.is_shutting_down());
    assert!(!pool.stop_admission());
    assert_eq!(
        pool.begin_run().unwrap_err().kind(),
        ConnectionFailureKind::Permanent
    );
    drop(scope);
    assert!(pool.begin_run().is_err());
    assert!(other.begin_run().is_ok());
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    assert_eq!(closed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn existing_lease_stays_usable_but_no_run_can_admit_another_lease() {
    let (pool, opened, closed, _) = setup(None);
    let run = pool.begin_run().unwrap();
    let key = ConnectionKey::new("router1", "ssh");
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    assert!(pool.stop_admission());
    assert!(lease.handle().lock().await.unwrap().is_alive());
    let error = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ConnectionFailureKind::Permanent);
    assert!(error.message().contains("shutting down"));
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    assert_eq!(closed.load(Ordering::SeqCst), 0);
    drop(lease);
    assert!(
        pool.request_run_finalization(&run, Duration::from_secs(1))
            .wait()
            .await
            .is_successful()
    );
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    assert!(pool.is_shutting_down());
}

#[tokio::test]
async fn opening_or_replacement_finishing_after_stop_cannot_publish_new_access() {
    for replacement in [false, true] {
        let (pool, opened, closed, blocked) = setup(Some(if replacement { 2 } else { 1 }));
        let (entered, control) = blocked.unwrap();
        let run = pool.begin_run().unwrap();
        let key = ConnectionKey::new("router1", "ssh");
        let previous = if replacement {
            Some(
                pool.acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
                    .await
                    .unwrap()
                    .unwrap(),
            )
        } else {
            None
        };
        let worker = pool.clone();
        let pending = tokio::spawn(async move {
            if let Some(previous) = previous {
                worker
                    .replace(&key, &params(), &run, Some(&previous.handle()))
                    .await
            } else {
                worker
                    .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(2), entered)
            .await
            .unwrap()
            .unwrap();
        pool.stop_admission();
        control.release.add_permits(1);
        let error = pending.await.unwrap().unwrap_err();
        assert!(error.message().contains("shutting down"));
        let expected = if replacement { 2 } else { 1 };
        tokio::time::timeout(Duration::from_secs(2), async {
            while closed.load(Ordering::SeqCst) != expected {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(opened.load(Ordering::SeqCst), expected);
        assert!(pool.begin_run().is_err());
    }
}
