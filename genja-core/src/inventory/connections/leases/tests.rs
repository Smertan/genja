use super::*;
use async_trait::async_trait;
use std::sync::Barrier;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;
use tokio::sync::Semaphore;

#[derive(Debug)]
pub(super) struct OpeningBarrier {
    entered: Notify,
    release: Semaphore,
}

#[derive(Debug)]
struct Session {
    key: ConnectionKey,
    closes: Arc<AtomicUsize>,
    opening: Option<Arc<OpeningBarrier>>,
    fail_close: bool,
}

#[async_trait]
impl Connection for Session {
    fn create(&self, key: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(Self {
            key: key.clone(),
            closes: self.closes.clone(),
            opening: self.opening.clone(),
            fail_close: self.fail_close,
        })
    }

    fn is_alive(&self) -> bool {
        true
    }

    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        if let Some(opening) = &self.opening {
            opening.entered.notify_one();
            opening.release.acquire().await.unwrap().forget();
        }
        Ok(())
    }

    fn close(&mut self) -> Result<ConnectionKey, super::super::ConnectionCloseError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        if self.fail_close {
            return Err("controlled close failure".into());
        }
        Ok(self.key.clone())
    }
}

pub(super) fn setup(
    opening: Option<Arc<OpeningBarrier>>,
    fail_close: bool,
) -> (ManagedConnectionPool, Arc<AtomicUsize>) {
    let closes = Arc::new(AtomicUsize::new(0));
    let count = closes.clone();
    let manager = ConnectionManager::with_connection_factory(Arc::new(move |key| {
        Some(Arc::new(AsyncMutex::new(Session {
            key: key.clone(),
            closes: count.clone(),
            opening: opening.clone(),
            fail_close,
        })) as Arc<AsyncMutex<dyn Connection>>)
    }));
    (manager.managed_pool(), closes)
}

pub(super) async fn acquire(
    pool: &ManagedConnectionPool,
    host: &str,
    run: &ConnectionRun,
) -> ConnectionLease {
    pool.acquire(
        &ConnectionKey::new(host, "ssh"),
        &ResolvedConnectionParams {
            hostname: host.into(),
            port: Some(22),
            username: None,
            password: None,
            platform: None,
            extras: None,
        },
        &ConnectionOpenOptions::default(),
        run,
    )
    .await
    .unwrap()
    .unwrap()
}

pub(super) fn idle(handle: &ConnectionHandle) -> (Option<Instant>, u64) {
    let usage = handle.entry.usage.lock().unwrap();
    (usage.idle_since, usage.idle_epoch)
}

#[tokio::test(start_paused = true)]
async fn opening_and_long_silent_usage_do_not_become_idle() {
    let opening = Arc::new(OpeningBarrier {
        entered: Notify::new(),
        release: Semaphore::new(0),
    });
    let (pool, closes) = setup(Some(opening.clone()), false);
    let run = ConnectionRun::new();
    let task_pool = pool.clone();
    let task = tokio::spawn(async move { acquire(&task_pool, "router1", &run).await });
    opening.entered.notified().await;
    tokio::time::advance(Duration::from_secs(600)).await;
    assert!(pool.0.entries.is_empty());
    opening.release.add_permits(1);
    let lease = task.await.unwrap();
    let handle = lease.handle();
    assert_eq!(idle(&handle), (None, 0));
    tokio::time::advance(Duration::from_secs(600)).await;
    drop(handle.lock().await.unwrap());
    assert_eq!(idle(&handle), (None, 0));
    drop(lease);
    assert_eq!(idle(&handle), (Some(Instant::now()), 1));
    tokio::time::advance(Duration::from_secs(600)).await;
    assert_eq!(closes.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn only_final_usage_starts_idle_and_run_ownership_does_not_reset_it() {
    let (pool, _) = setup(None, false);
    let first_run = ConnectionRun::new();
    let second_run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &first_run).await;
    let second = acquire(&pool, "router1", &second_run).await;
    let handle = first.handle();
    drop(first);
    assert_eq!(idle(&handle), (None, 0));
    tokio::time::advance(Duration::from_secs(120)).await;
    drop(second);
    let original = (Some(Instant::now()), 1);
    assert_eq!(idle(&handle), original);
    assert_eq!(handle.usage().runs, 2);
    tokio::time::advance(Duration::from_secs(120)).await;
    handle.revoke();
    drop(first_run);
    drop(second_run);
    assert_eq!(idle(&handle), original);
    assert_eq!(handle.usage().runs, 0);
    assert!(handle.retain_usage().is_err());
    assert_eq!(idle(&handle), original);
}

#[tokio::test(start_paused = true)]
async fn reacquisition_invalidates_old_idle_interval_without_affecting_other_keys() {
    let (pool, _) = setup(None, false);
    let run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &run).await;
    let other = acquire(&pool, "router2", &run).await;
    let handle = first.handle();
    let other_handle = other.handle();
    drop(first);
    drop(other);
    let old = idle(&handle);
    let other_idle = idle(&other_handle);
    tokio::time::advance(Duration::from_secs(120)).await;
    let second = acquire(&pool, "router1", &run).await;
    assert_eq!(second.handle().generation(), handle.generation());
    assert_eq!(idle(&handle), (None, old.1));
    drop(second);
    assert_eq!(idle(&handle), (Some(Instant::now()), old.1 + 1));
    assert_ne!(idle(&handle).0, old.0);
    assert_eq!(idle(&other_handle), other_idle);
}

#[tokio::test(start_paused = true)]
async fn external_work_and_mutex_waiters_delay_idle_until_actual_release() {
    for cancel_waiter in [false, true] {
        let (pool, _) = setup(None, false);
        let run = ConnectionRun::new();
        let lease = acquire(&pool, "router1", &run).await;
        let handle = lease.handle();
        let external = handle.retain_usage().unwrap();
        let guard = handle.lock().await.unwrap();
        let mut waiter = Box::pin(handle.lock());
        tokio::select! {
            biased;
            _ = &mut waiter => panic!("command mutex must remain occupied"),
            _ = std::future::ready(()) => {}
        }
        drop(lease);
        assert_eq!(handle.usage().operations, 3);
        assert_eq!(idle(&handle), (None, 0));
        drop(external);
        drop(guard);
        assert_eq!(handle.usage().operations, 1);
        assert_eq!(idle(&handle), (None, 0));
        tokio::time::advance(Duration::from_secs(600)).await;
        if cancel_waiter {
            drop(waiter);
        } else {
            let guard = waiter.await.unwrap();
            assert_eq!(idle(&handle), (None, 0));
            drop(guard);
        }
        assert_eq!(idle(&handle), (Some(Instant::now()), 1));
        assert!(handle.entry.connection.try_lock().is_ok());
    }
}

#[tokio::test(start_paused = true)]
async fn retirement_clears_idle_and_final_release_never_restarts_it() {
    for fail_close in [false, true] {
        for active_operation in [false, true] {
            let (pool, closes) = setup(None, fail_close);
            let run = ConnectionRun::new();
            let lease = acquire(&pool, "router1", &run).await;
            let handle = lease.handle();
            let operation = active_operation.then(|| handle.retain_usage().unwrap());
            drop(lease);
            assert_eq!(idle(&handle).0.is_some(), !active_operation);
            let close = pool.request_close(handle.clone());
            assert_eq!(idle(&handle).0, None);
            assert!(ConnectionLease::try_new(handle.entry.clone(), Some(&run)).is_none());
            drop(operation);
            assert_eq!(idle(&handle).0, None);
            let completed = close.wait().await;
            assert_eq!(completed.local_termination_confirmed(), !fail_close);
            assert_eq!(idle(&handle).0, None);
            assert_eq!(closes.load(Ordering::SeqCst), 1);
        }
    }
}

#[test]
fn final_operation_release_racing_acquisition_never_leaves_active_usage_idle() {
    for _ in 0..32 {
        let lease = ConnectionLease::unmanaged(
            ConnectionKey::new("router1", "ssh"),
            Arc::new(AsyncMutex::new(Session {
                key: ConnectionKey::new("router1", "ssh"),
                closes: Arc::default(),
                opening: None,
                fail_close: false,
            })),
        );
        let handle = lease.handle();
        let operation = handle.retain_usage().unwrap();
        drop(lease);
        let barrier = Barrier::new(2);
        let acquired = std::thread::scope(|scope| {
            let release = scope.spawn(|| {
                barrier.wait();
                drop(operation);
            });
            barrier.wait();
            let acquired = ConnectionLease::try_new(handle.entry.clone(), None).unwrap();
            release.join().unwrap();
            acquired
        });
        assert_eq!(handle.usage().leases, 1);
        assert_eq!(handle.usage().operations, 0);
        assert_eq!(idle(&handle).0, None);
        let epoch = idle(&handle).1;
        drop(acquired);
        assert_eq!(idle(&handle).1, epoch + 1);
        assert!(idle(&handle).0.is_some());
    }
}
