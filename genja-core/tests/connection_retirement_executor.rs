//! Owned retirement must remain bounded and independent of the invoking runtime.

use async_trait::async_trait;
use genja_core::inventory::{
    Connection, ConnectionCloseError, ConnectionKey, ConnectionManager, ConnectionOpenError,
    ConnectionOpenOptions, ConnectionRun, ManagedConnectionPool, ResolvedConnectionParams,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

#[derive(Debug)]
struct CloseControl {
    entered: mpsc::Sender<()>,
    release: Mutex<bool>,
    changed: Condvar,
    active: AtomicUsize,
    peak: AtomicUsize,
    calls: AtomicUsize,
}

#[derive(Debug)]
struct Session {
    key: ConnectionKey,
    control: Arc<CloseControl>,
}

#[async_trait]
impl Connection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(Self {
            key: key.clone(),
            control: self.control.clone(),
        })
    }
    fn is_alive(&self) -> bool {
        true
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        Ok(())
    }
    fn close(&mut self) -> Result<ConnectionKey, ConnectionCloseError> {
        let active = self.control.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.control.peak.fetch_max(active, Ordering::SeqCst);
        self.control.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.control.entered.send(());
        let mut released = self.control.release.lock().unwrap();
        while !*released {
            released = self.control.changed.wait(released).unwrap();
        }
        self.control.active.fetch_sub(1, Ordering::SeqCst);
        Ok(self.key.clone())
    }
}

fn setup(released: bool) -> (ManagedConnectionPool, Arc<CloseControl>, mpsc::Receiver<()>) {
    let (entered, received) = mpsc::channel();
    let control = Arc::new(CloseControl {
        entered,
        release: Mutex::new(released),
        changed: Condvar::new(),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
    });
    let factory_control = control.clone();
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        Some(Arc::new(tokio::sync::Mutex::new(Session {
            key: key.clone(),
            control: factory_control.clone(),
        })) as Arc<tokio::sync::Mutex<dyn Connection>>)
    }));
    (manager.managed_pool(), control, received)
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

struct ReleaseOnDrop(Arc<CloseControl>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        *self.0.release.lock().unwrap() = true;
        self.0.changed.notify_all();
    }
}

#[tokio::test]
async fn many_retirements_use_bounded_backend_workers_without_blocking_other_opening() {
    let (pool, control, entered) = setup(false);
    let release = ReleaseOnDrop(control.clone());
    let run = ConnectionRun::new();
    let mut closes = Vec::new();
    for index in 0..40 {
        let lease = pool
            .acquire(
                &ConnectionKey::new(format!("router{index}"), "ssh"),
                &params(),
                &ConnectionOpenOptions::default(),
                &run,
            )
            .await
            .unwrap()
            .unwrap();
        let handle = lease.handle();
        drop(lease);
        closes.push(pool.request_close(handle));
    }
    for _ in 0..16 {
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert_eq!(control.active.load(Ordering::SeqCst), 16);
    assert!(entered.try_recv().is_err());
    let unrelated = pool
        .acquire(
            &ConnectionKey::new("unrelated", "ssh"),
            &params(),
            &ConnectionOpenOptions::default(),
            &run,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(unrelated.handle().lock().await.unwrap().is_alive());
    drop(release);
    for close in closes {
        assert!(
            tokio::time::timeout(Duration::from_secs(5), close.wait())
                .await
                .unwrap()
                .local_termination_confirmed()
        );
    }
    assert!(control.peak.load(Ordering::SeqCst) <= 16);
    assert_eq!(control.calls.load(Ordering::SeqCst), 40);
}

#[test]
fn final_usage_release_after_runtime_teardown_still_completes_owned_retirement() {
    let (pool, control, _) = setup(true);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (operation, close) = runtime.block_on(async {
        let run = ConnectionRun::new();
        let lease = pool
            .acquire(
                &ConnectionKey::new("router1", "ssh"),
                &params(),
                &ConnectionOpenOptions::default(),
                &run,
            )
            .await
            .unwrap()
            .unwrap();
        let handle = lease.handle();
        let operation = handle.retain_usage().unwrap();
        drop(lease);
        (operation, pool.request_close(handle))
    });
    assert_eq!(control.calls.load(Ordering::SeqCst), 0);
    runtime.shutdown_timeout(Duration::ZERO);
    drop(operation);
    let observer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let closed = observer.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), close.wait())
            .await
            .unwrap()
    });
    assert!(closed.local_termination_confirmed());
    assert_eq!(control.calls.load(Ordering::SeqCst), 1);
}
