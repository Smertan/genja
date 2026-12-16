use async_trait::async_trait;
use genja_core::inventory::{
    Connection, ConnectionKey, ConnectionManager, ConnectionOpenError, ConnectionOpenOptions,
    ConnectionRun, ManagedConnectionPool, ResolvedConnectionParams,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Mutex;

#[derive(Debug)]
struct Session {
    key: ConnectionKey,
    alive: bool,
    closes: Arc<AtomicUsize>,
    panic_on_close: bool,
    error_on_close: bool,
    opening_block: Option<Arc<OpeningBlock>>,
}

#[derive(Debug)]
struct OpeningBlock {
    entered: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

#[async_trait]
impl Connection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(Self {
            key: key.clone(),
            alive: false,
            closes: self.closes.clone(),
            panic_on_close: self.panic_on_close,
            error_on_close: self.error_on_close,
            opening_block: self.opening_block.clone(),
        })
    }
    fn is_alive(&self) -> bool {
        self.alive
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        if let Some(block) = &self.opening_block {
            let _ = block.entered.lock().unwrap().take().unwrap().send(());
            block.release.lock().unwrap().recv().unwrap();
        }
        self.alive = true;
        Ok(())
    }
    fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        assert!(!self.panic_on_close, "controlled close panic");
        if self.error_on_close {
            return Err("controlled close failure".into());
        }
        self.alive = false;
        Ok(self.key.clone())
    }
}

fn setup(panic_on_close: bool) -> (ConnectionManager, ManagedConnectionPool, Arc<AtomicUsize>) {
    setup_with_close(panic_on_close, false)
}

fn setup_with_close(
    panic_on_close: bool,
    error_on_close: bool,
) -> (ConnectionManager, ManagedConnectionPool, Arc<AtomicUsize>) {
    let closes = Arc::new(AtomicUsize::new(0));
    let close_count = closes.clone();
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        Some(Arc::new(Mutex::new(Session {
            key: key.clone(),
            alive: false,
            closes: close_count.clone(),
            panic_on_close,
            error_on_close,
            opening_block: None,
        })) as Arc<Mutex<dyn Connection>>)
    }));
    let pool = manager.managed_pool();
    (manager, pool, closes)
}

fn params() -> ResolvedConnectionParams {
    ResolvedConnectionParams {
        hostname: "192.0.2.1".into(),
        port: Some(22),
        username: Some("admin".into()),
        password: Some("never-print-this".into()),
        platform: None,
        extras: None,
    }
}

#[test]
fn raw_close_helpers_report_failures_and_attempt_every_selected_entry() {
    let (manager, _, closes) = setup_with_close(false, true);
    let first = ConnectionKey::new("router1", "ssh");
    let second = ConnectionKey::new("router2", "ssh");
    let connection = manager.get_or_create(first.clone()).unwrap().unwrap();
    let error = manager
        .close_connection_if_current(&first, &connection)
        .unwrap_err();
    assert_eq!(error.message(), "controlled close failure");
    assert!(
        !manager
            .close_connection_if_current(&first, &connection)
            .unwrap()
    );
    manager.get_or_create(first.clone()).unwrap().unwrap();
    manager.get_or_create(second.clone()).unwrap().unwrap();
    let error = manager.close_all_connections().unwrap_err();
    assert!(
        error
            .message()
            .contains("router1/ssh: controlled close failure")
    );
    assert!(
        error
            .message()
            .contains("router2/ssh: controlled close failure")
    );
    assert_eq!(closes.load(Ordering::SeqCst), 3);
    assert!(manager.get(&first).is_none());
    assert!(manager.get(&second).is_none());
    manager.get_or_create(first.clone()).unwrap().unwrap();
    assert_eq!(
        manager.close_connection(&first).unwrap_err().to_string(),
        "controlled close failure"
    );
    manager.close_connection(&first).unwrap();
    assert_eq!(closes.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn failed_retirement_preserves_error_and_fences_generation() {
    let (manager, pool, closes) = setup_with_close(false, true);
    let key = ConnectionKey::new("router1", "ssh");
    let run = ConnectionRun::new();
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    let handle = lease.handle();
    drop(lease);
    let close = pool.request_close(handle.clone()).wait().await;
    assert!(!close.local_termination_confirmed());
    assert_eq!(
        close.state,
        genja_core::inventory::ConnectionCloseState::Failed
    );
    assert!(close.close_returned);
    assert!(!close.close_success);
    assert_eq!(close.generation, Some(handle.generation()));
    assert_eq!(close.hostname, "router1");
    assert_eq!(
        close.reason,
        genja_core::inventory::ConnectionCloseReason::TaskTimeout
    );
    assert!(
        !serde_json::to_string(&close)
            .unwrap()
            .contains("never-print-this")
    );
    assert!(handle.lock().await.is_err());
    let error = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap_err();
    assert!(!error.local_termination_confirmed());
    assert_eq!(
        error.cleanup_error().unwrap().message(),
        "controlled close failure"
    );
    let error = pool
        .replace(&key, &params(), &run, Some(&handle))
        .await
        .unwrap_err();
    assert_eq!(
        error.cleanup_error().unwrap().message(),
        "controlled close failure"
    );
    assert!(
        !pool
            .request_close(handle)
            .wait()
            .await
            .local_termination_confirmed()
    );
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert_eq!(
        manager.connection_counters_for("ssh").unwrap().create_calls,
        1
    );
}

#[tokio::test]
async fn concurrent_runs_share_a_generation_but_not_authorization() {
    let (_, pool, _) = setup(false);
    let key = ConnectionKey::new("router1", "ssh");
    let first_run = ConnectionRun::new();
    let second_run = ConnectionRun::new();
    let options = ConnectionOpenOptions::default();
    let first = pool
        .acquire(&key, &params(), &options, &first_run)
        .await
        .unwrap()
        .unwrap();
    let second = pool
        .acquire(&key, &params(), &options, &second_run)
        .await
        .unwrap()
        .unwrap();
    let first_handle = first.handle();
    let second_handle = second.handle();
    assert_ne!(first_run.id(), second_run.id());
    assert_eq!(first_run.id(), first_run.clone().id());
    assert_eq!(first_handle.generation(), second_handle.generation());
    assert_eq!(first_handle.usage().leases, 2);
    assert_eq!(first_handle.usage().runs, 2);
    assert!(!format!("{first_handle:?}").contains("never-print-this"));
    drop(first);
    assert!(first_handle.lock().await.is_err());
    assert!(second_handle.lock().await.unwrap().is_alive());
    assert_eq!(second_handle.usage().leases, 1);
    drop(second);
    assert_eq!(second_handle.usage().leases, 0);
    drop(first_run);
    drop(second_run);
    assert_eq!(second_handle.usage().runs, 0);
}

#[tokio::test]
async fn admitted_mutex_waiter_protects_usage_after_execution_revocation() {
    let (_, pool, closes) = setup(false);
    let key = ConnectionKey::new("router1", "ssh");
    let run = ConnectionRun::new();
    let options = ConnectionOpenOptions::default();
    let first = pool
        .acquire(&key, &params(), &options, &run)
        .await
        .unwrap()
        .unwrap();
    let second = pool
        .acquire(&key, &params(), &options, &run)
        .await
        .unwrap()
        .unwrap();
    let first_handle = first.handle();
    let second_handle = second.handle();
    let first_guard = first_handle.lock().await.unwrap();
    let mut waiting = Box::pin(second_handle.lock());
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("the first operation still owns the mutex"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(first_handle.usage().operations, 2);
    drop(second);
    let closed = pool.request_close(first_handle.clone());
    let also_closed = pool.request_close(first_handle.clone());
    drop(first);
    assert_eq!(first_handle.usage().leases, 0);
    assert!(closed.snapshot().deferred_active_use);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(first_guard);
    let second_guard = waiting.await.unwrap();
    assert!(second_guard.is_alive());
    assert!(closed.snapshot().deferred_active_use);
    drop(second_guard);
    let completed = closed.wait().await;
    assert!(completed.local_termination_confirmed());
    assert_eq!(completed, also_closed.wait().await);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(second_handle.lock().await.is_err());
}

#[tokio::test]
async fn cancelling_a_mutex_waiter_releases_only_its_operation_usage() {
    let (_, pool, _) = setup(false);
    let run = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    let handle = lease.handle();
    let guard = handle.lock().await.unwrap();
    let mut waiting = Box::pin(handle.lock());
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("mutex is occupied"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(handle.usage().operations, 2);
    drop(waiting);
    assert_eq!(handle.usage().operations, 1);
    drop(guard);
    assert_eq!(handle.usage().operations, 0);
    assert_eq!(handle.usage().leases, 1);
}

#[tokio::test]
async fn admitted_external_work_delays_retirement_without_holding_the_mutex() {
    let (_, pool, closes) = setup(false);
    let run = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    let handle = lease.handle();
    let external_work = handle.retain_usage().unwrap();
    assert!(handle.lock().await.unwrap().is_alive());
    drop(lease);
    let retired = pool.request_close(handle.clone());
    assert_eq!(handle.usage().leases, 0);
    assert_eq!(handle.usage().operations, 1);
    assert!(handle.lock().await.is_err());
    assert!(retired.snapshot().deferred_active_use);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(external_work);
    assert!(retired.wait().await.local_termination_confirmed());
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn parameter_change_waits_for_existing_execution_and_opens_a_new_generation() {
    let (_, pool, closes) = setup(false);
    let run = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let options = ConnectionOpenOptions::default();
    let first = pool
        .acquire(&key, &params(), &options, &run)
        .await
        .unwrap()
        .unwrap();
    let old = first.handle();
    let mut changed = params();
    changed.username = Some("other-user".into());
    let mut replacement = Box::pin(pool.acquire(&key, &changed, &options, &run));
    tokio::select! {
        biased;
        _ = &mut replacement => panic!("existing execution still holds its lease"),
        _ = std::future::ready(()) => {}
    }
    assert!(old.usage().retiring);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(first);
    let new = replacement.await.unwrap().unwrap();
    assert_ne!(old.generation(), new.handle().generation());
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn fresh_replacement_revokes_its_old_access_and_waits_for_another_run() {
    let (_, pool, closes) = setup(false);
    let first_run = ConnectionRun::new();
    let other_run = ConnectionRun::new();
    let key = ConnectionKey::new("router1", "ssh");
    let options = ConnectionOpenOptions::default();
    let parameters = params();
    let first = pool
        .acquire(&key, &parameters, &options, &first_run)
        .await
        .unwrap()
        .unwrap();
    let other = pool
        .acquire(&key, &parameters, &options, &other_run)
        .await
        .unwrap()
        .unwrap();
    let old = first.handle();
    let mut replacement = Box::pin(pool.replace(&key, &parameters, &first_run, Some(&old)));
    tokio::select! {
        biased;
        _ = &mut replacement => panic!("the other run still holds a lease"),
        _ = std::future::ready(()) => {}
    }
    assert!(old.lock().await.is_err());
    assert!(other.handle().lock().await.unwrap().is_alive());
    drop(other);
    let new = replacement.await.unwrap().unwrap();
    assert_ne!(old.generation(), new.handle().generation());
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(
        pool.request_close(old)
            .wait()
            .await
            .local_termination_confirmed()
    );
    assert!(new.handle().lock().await.unwrap().is_alive());
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn raw_helpers_cannot_retrieve_managed_instances() {
    let (manager, pool, _) = setup(false);
    let key = ConnectionKey::new("router1", "ssh");
    let run = ConnectionRun::new();
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    assert!(manager.get(&key).is_none());
    let raw = manager
        .open_connection(&key, &params())
        .await
        .unwrap()
        .unwrap();
    assert!(raw.lock().await.is_alive());
    assert!(lease.handle().lock().await.unwrap().is_alive());
    assert_eq!(
        manager.connection_counters_for("ssh").unwrap().create_calls,
        2
    );
}

#[tokio::test]
async fn verification_releases_its_lease_before_waiting_for_a_contended_lifecycle_gate() {
    let (_, pool, closes) = setup(false);
    let key = ConnectionKey::new("router1", "ssh");
    let run = ConnectionRun::new();
    let other_run = ConnectionRun::new();
    let options = ConnectionOpenOptions::default();
    let original = params();
    let first = pool
        .acquire(&key, &original, &options, &run)
        .await
        .unwrap()
        .unwrap();
    let old = first.handle();
    let mut changed = params();
    changed.username = Some("another-user".into());
    let mut change = Box::pin(pool.acquire(&key, &changed, &options, &other_run));
    tokio::select! {
        biased;
        _ = &mut change => panic!("the original lease must block parameter replacement"),
        _ = std::future::ready(()) => {}
    }
    let mut verification = Box::pin(pool.replace(&key, &original, &run, Some(&old)));
    tokio::select! {
        biased;
        _ = &mut verification => panic!("the parameter replacement owns the gate"),
        _ = std::future::ready(()) => {}
    }
    assert!(old.lock().await.is_err());
    let other = tokio::time::timeout(std::time::Duration::from_secs(1), change)
        .await
        .expect("verification must release the lease the gate owner needs")
        .unwrap()
        .unwrap();
    drop(other);
    let verified = verification.await.unwrap().unwrap();
    assert_ne!(old.generation(), verified.handle().generation());
    assert_eq!(closes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn dropped_replacement_retains_ownership_until_its_unaccepted_session_closes() {
    let closes = Arc::new(AtomicUsize::new(0));
    let creations = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let block = Arc::new(OpeningBlock {
        entered: std::sync::Mutex::new(Some(entered_tx)),
        release: std::sync::Mutex::new(release_rx),
    });
    let count = creations.clone();
    let closed = closes.clone();
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        let creation = count.fetch_add(1, Ordering::SeqCst) + 1;
        Some(Arc::new(Mutex::new(Session {
            key: key.clone(),
            alive: false,
            closes: closed.clone(),
            panic_on_close: false,
            error_on_close: false,
            opening_block: (creation == 2).then(|| block.clone()),
        })) as Arc<Mutex<dyn Connection>>)
    }));
    let pool = manager.managed_pool();
    let key = ConnectionKey::new("router1", "ssh");
    let run = ConnectionRun::new();
    let lease = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    let handle = lease.handle();
    let worker_pool = pool.clone();
    let worker_run = run.clone();
    let previous = handle.clone();
    let worker_key = key.clone();
    let replacement = tokio::spawn(async move {
        worker_pool
            .replace(&worker_key, &params(), &worker_run, Some(&previous))
            .await
    });
    entered_rx.await.unwrap();
    replacement.abort();
    assert!(replacement.await.unwrap_err().is_cancelled());
    let retired = pool.request_close(handle);
    assert!(retired.snapshot().lifecycle_pending);
    assert!(retired.snapshot().close_success);
    assert!(!retired.snapshot().local_termination_confirmed());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), retired.wait())
            .await
            .is_err()
    );
    release_tx.send(()).unwrap();
    assert!(retired.wait().await.local_termination_confirmed());
    assert_eq!(closes.load(Ordering::SeqCst), 2);
    let fresh = pool
        .acquire(&key, &params(), &ConnectionOpenOptions::default(), &run)
        .await
        .unwrap()
        .unwrap();
    assert!(fresh.handle().lock().await.unwrap().is_alive());
    assert_eq!(creations.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn close_panic_fences_the_generation_and_does_not_repeat_close() {
    let (_, pool, closes) = setup(true);
    let key = ConnectionKey::new("router1", "ssh");
    let run = ConnectionRun::new();
    let options = ConnectionOpenOptions::default();
    let lease = pool
        .acquire(&key, &params(), &options, &run)
        .await
        .unwrap()
        .unwrap();
    let handle = lease.handle();
    let closed = pool.request_close(handle.clone()).wait().await;
    assert_eq!(
        closed.state,
        genja_core::inventory::ConnectionCloseState::Unconfirmed
    );
    assert!(!closed.close_returned);
    assert!(
        !pool
            .request_close(handle)
            .wait()
            .await
            .local_termination_confirmed()
    );
    let error = pool
        .acquire(&key, &params(), &options, &run)
        .await
        .unwrap_err();
    assert!(!error.local_termination_confirmed());
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}
