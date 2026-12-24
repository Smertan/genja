use super::super::tests::{acquire, idle, setup};
use super::*;
use std::sync::Barrier;

#[tokio::test]
async fn idle_reason_survives_finalization_or_timeout_before_close_publication() {
    for reason in [
        ConnectionCloseReason::IdleExpiry,
        ConnectionCloseReason::IdleCapacity,
    ] {
        for finalize in [false, true] {
            let (pool, closes) = setup(None, false);
            let run = ConnectionRun::new();
            let lease = acquire(&pool, "router1", &run).await;
            let handle = lease.handle();
            drop(lease);
            let (since, epoch) = idle(&handle);
            {
                // Hold publication while maintenance bars new usage. This makes the
                // interval that raced CI observable without a scheduling sleep.
                let publication = handle.entry.retirement.lock().unwrap();
                let maintenance_pool = pool.clone();
                let entry = handle.entry.clone();
                let maintenance = std::thread::spawn(move || {
                    let _gate = maintenance_pool.gate(&entry.key).blocking_lock_owned();
                    maintenance_pool.retire_idle_candidate(
                        &entry,
                        epoch,
                        since.unwrap(),
                        reason,
                        None,
                    )
                });
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                while !handle.usage().retiring {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert!(publication.close.is_none());
                assert_eq!(
                    handle.entry.usage.lock().unwrap().retirement_reason,
                    Some(reason)
                );
                let observer_pool = pool.clone();
                let observer_handle = handle.clone();
                let runtime = tokio::runtime::Handle::current();
                let observer = std::thread::spawn(move || {
                    let _context = runtime.enter();
                    if finalize {
                        observer_pool.request_run_finalization(&run, Duration::from_secs(3));
                    } else {
                        observer_pool.request_close(observer_handle);
                    }
                });
                drop(publication);
                assert!(maintenance.join().unwrap());
                observer.join().unwrap();
            }
            let closed = observe_close(&handle).await;
            assert_eq!(closed.reason, reason);
            assert!(closed.local_termination_confirmed());
            assert_eq!(closes.load(Ordering::SeqCst), 1);
        }
    }
}

fn controlled_pool(
    fail_close: bool,
) -> (ManagedConnectionPool, Arc<std::sync::atomic::AtomicUsize>) {
    let (pool, closes) = setup(None, fail_close);
    pool.configure_retention(
        &CoreConfig::builder()
            .connection_idle_timeout(Duration::from_secs(60))
            .build(),
    )
    .unwrap();
    // Drive individual scans with Tokio's paused clock instead of the real service.
    pool.0.signal.stop();
    (pool, closes)
}

pub(super) async fn observe_close(handle: &ConnectionHandle) -> ConnectionCloseMetadata {
    // Real worker threads do not advance with Tokio's paused clock. Yield while
    // observing them without letting automatic clock advancement expire the wait.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(close) = handle.entry.close_snapshot() {
            if close.state != crate::inventory::ConnectionCloseState::Pending {
                return close;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "idle close should complete"
        );
        tokio::task::yield_now().await;
    }
}

#[test]
fn policy_binding_is_idempotent_and_conflicting_shared_settings_are_rejected() {
    let (pool, _) = setup(None, false);
    let core = CoreConfig::default();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| pool.configure_retention(&core).unwrap());
        }
    });
    assert_eq!(
        Arc::strong_count(&pool.0.signal),
        1,
        "disabled expiry starts no worker"
    );
    for core in [
        CoreConfig::builder()
            .connection_idle_timeout(Duration::from_secs(60))
            .build(),
        CoreConfig::builder().max_idle_connections(0).build(),
        CoreConfig::builder()
            .connection_idle_timeout(Duration::from_secs(60))
            .reuse_connections_across_runs(true)
            .build(),
    ] {
        let error = pool.configure_retention(&core).unwrap_err();
        assert!(error.message().contains("retention settings conflict"));
    }
    pool.configure_retention(&CoreConfig::default()).unwrap();
}

#[tokio::test(start_paused = true)]
async fn default_acquisition_binds_disabled_expiry_without_starting_a_service() {
    let (pool, closes) = setup(None, false);
    let run = ConnectionRun::new();
    let lease = acquire(&pool, "router1", &run).await;
    drop(lease);
    tokio::time::advance(Duration::from_secs(3600)).await;
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    assert_eq!(Arc::strong_count(&pool.0.signal), 1);
    assert!(
        pool.configure_retention(
            &CoreConfig::builder()
                .connection_idle_timeout(Duration::from_secs(1))
                .build()
        )
        .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn expiry_uses_the_current_idle_interval_and_ignores_active_usage() {
    let (pool, closes) = controlled_pool(false);
    let run = ConnectionRun::new();
    let lease = acquire(&pool, "router1", &run).await;
    let handle = lease.handle();
    tokio::time::advance(Duration::from_secs(120)).await;
    assert_eq!(
        pool.expire_idle(Duration::from_secs(60), Instant::now()),
        None
    );
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(lease);
    let (Some(since), epoch) = idle(&handle) else {
        panic!("connection must be idle");
    };
    assert_eq!(
        pool.expire_idle(Duration::from_secs(60), Instant::now()),
        Some(since + Duration::from_secs(60))
    );
    let lease = acquire(&pool, "router1", &run).await;
    let operation = lease.handle().retain_usage().unwrap();
    drop(lease);
    tokio::time::advance(Duration::from_secs(120)).await;
    assert_eq!(
        pool.expire_idle(Duration::from_secs(60), Instant::now()),
        None
    );
    drop(operation);
    let _gate = pool.gate(handle.key()).lock_owned().await;
    assert!(!pool.expire_candidate(&handle.entry, epoch, since));
    drop(_gate);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    tokio::time::advance(Duration::from_secs(60)).await;
    pool.expire_idle(Duration::from_secs(60), Instant::now());
    let closed = observe_close(&handle).await;
    assert!(closed.local_termination_confirmed());
    assert_eq!(closed.reason, ConnectionCloseReason::IdleExpiry);
    assert_eq!(
        handle.usage().runs,
        1,
        "run ownership does not prevent expiry"
    );
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn busy_lifecycle_gate_does_not_delay_expiry_on_other_keys() {
    let (pool, closes) = controlled_pool(false);
    let run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &run).await;
    let second = acquire(&pool, "router2", &run).await;
    let first_handle = first.handle();
    let second_handle = second.handle();
    drop(first);
    drop(second);
    let gate = pool.gate(first_handle.key()).lock_owned().await;
    tokio::time::advance(Duration::from_secs(60)).await;
    let next = pool.expire_idle(Duration::from_secs(60), Instant::now());
    assert_eq!(next, Some(Instant::now() + Duration::from_millis(25)));
    assert!(
        observe_close(&second_handle)
            .await
            .local_termination_confirmed()
    );
    assert!(!first_handle.usage().retiring);
    drop(gate);
    pool.expire_idle(Duration::from_secs(60), Instant::now());
    assert!(
        observe_close(&first_handle)
            .await
            .local_termination_confirmed()
    );
    assert_eq!(closes.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn stale_generation_candidate_cannot_retire_its_replacement() {
    let (pool, closes) = controlled_pool(false);
    let run = ConnectionRun::new();
    let old = acquire(&pool, "router1", &run).await;
    let old_handle = old.handle();
    drop(old);
    let (Some(since), epoch) = idle(&old_handle) else {
        panic!("connection must be idle");
    };
    assert!(
        pool.request_close(old_handle.clone())
            .wait()
            .await
            .local_termination_confirmed()
    );
    let fresh = acquire(&pool, "router1", &run).await;
    let fresh_handle = fresh.handle();
    drop(fresh);
    let _gate = pool.gate(old_handle.key()).lock_owned().await;
    assert!(!pool.expire_candidate(&old_handle.entry, epoch, since));
    assert_ne!(old_handle.generation(), fresh_handle.generation());
    assert!(!fresh_handle.usage().retiring);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn idle_close_failure_fences_the_generation_and_surfaces_on_acquisition() {
    let (pool, closes) = controlled_pool(true);
    let run = ConnectionRun::new();
    let lease = acquire(&pool, "router1", &run).await;
    let handle = lease.handle();
    drop(lease);
    tokio::time::advance(Duration::from_secs(60)).await;
    pool.expire_idle(Duration::from_secs(60), Instant::now());
    assert!(!observe_close(&handle).await.local_termination_confirmed());
    let error = pool
        .acquire(
            handle.key(),
            &ResolvedConnectionParams {
                hostname: "router1".into(),
                port: Some(22),
                username: None,
                password: None,
                platform: None,
                extras: None,
            },
            &ConnectionOpenOptions::default(),
            &run,
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.cleanup_close().unwrap().reason,
        ConnectionCloseReason::IdleExpiry
    );
    assert_eq!(
        error.cleanup_error().unwrap().message(),
        "controlled close failure"
    );
    assert!(!error.local_termination_confirmed());
    assert_eq!(idle(&handle).0, None);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn background_expiry_progresses_during_unrelated_active_work_and_reopens() {
    let (pool, closes) = setup(None, false);
    pool.configure_retention(
        &CoreConfig::builder()
            .connection_idle_timeout(Duration::from_millis(30))
            .build(),
    )
    .unwrap();
    let run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &run).await;
    let old = first.handle();
    let active = acquire(&pool, "router2", &run).await;
    drop(first);
    let closed = observe_close(&old).await;
    assert_eq!(closed.reason, ConnectionCloseReason::IdleExpiry);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(!active.handle().usage().retiring);
    let fresh = acquire(&pool, "router1", &run).await;
    assert_ne!(fresh.handle().generation(), old.generation());
}

#[test]
fn service_survives_temporary_runtime_teardown_and_releases_pool_ownership() {
    let (pool, closes) = setup(None, false);
    pool.configure_retention(
        &CoreConfig::builder()
            .connection_idle_timeout(Duration::from_millis(30))
            .build(),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let run = ConnectionRun::new();
        drop(acquire(&pool, "router1", &run).await);
    });
    runtime.shutdown_timeout(Duration::ZERO);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while closes.load(Ordering::SeqCst) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "maintenance must outlive the invocation executor"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let weak = Arc::downgrade(&pool.0);
    let signal = pool.0.signal.clone();
    drop(pool);
    while weak.upgrade().is_some() || signal.epoch().is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "maintenance must not retain its pool"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(signal.epoch(), None, "pool destruction stops the service");
}

#[test]
fn different_runtime_cannot_silently_reuse_an_idle_managed_session() {
    let (pool, _) = controlled_pool(false);
    let first = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let run = ConnectionRun::new();
    first.block_on(async {
        drop(acquire(&pool, "router1", &run).await);
    });
    first.shutdown_timeout(Duration::ZERO);
    let second = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    second.block_on(async {
        let key = ConnectionKey::new("router1", "ssh");
        let error = pool
            .acquire(
                &key,
                &ResolvedConnectionParams {
                    hostname: "router1".into(),
                    port: Some(22),
                    username: None,
                    password: None,
                    platform: None,
                    extras: None,
                },
                &ConnectionOpenOptions::default(),
                &run,
            )
            .await
            .unwrap_err();
        assert!(error.message().contains("different Tokio runtimes"));
    });
}

#[tokio::test(start_paused = true)]
async fn acquisition_racing_idle_retirement_preserves_the_winning_transition() {
    let (pool, _) = controlled_pool(false);
    let run = ConnectionRun::new();
    for _ in 0..16 {
        let lease = acquire(&pool, "router1", &run).await;
        let handle = lease.handle();
        drop(lease);
        let (Some(since), epoch) = idle(&handle) else {
            panic!("connection must be idle");
        };
        let barrier = Barrier::new(2);
        let _gate = pool.gate(handle.key()).lock_owned().await;
        let (admitted, retired) = std::thread::scope(|scope| {
            let contender = scope.spawn(|| {
                barrier.wait();
                ConnectionLease::try_new(handle.entry.clone(), Some(&run))
            });
            barrier.wait();
            let retired = pool.expire_candidate(&handle.entry, epoch, since);
            (contender.join().unwrap(), retired)
        });
        assert_eq!(admitted.is_none(), retired);
        if let Some(lease) = admitted {
            assert_eq!(idle(&handle).0, None);
            assert!(!handle.usage().retiring);
            drop(lease);
        } else {
            assert!(handle.usage().retiring);
        }
        drop(_gate);
        assert!(
            pool.request_close(handle)
                .wait()
                .await
                .local_termination_confirmed()
        );
    }
}

#[test]
fn wake_before_wait_is_not_lost_and_stop_interrupts_waiting() {
    let signal = Arc::new(MaintenanceSignal::default());
    let epoch = signal.epoch().unwrap();
    signal.wake();
    signal.wait(epoch, None);
    let (done, finished) = std::sync::mpsc::channel();
    let worker_signal = signal.clone();
    let waiting_epoch = signal.epoch().unwrap();
    let worker = std::thread::spawn(move || {
        worker_signal.wait(waiting_epoch, None);
        done.send(()).unwrap();
    });
    signal.stop();
    finished.recv_timeout(Duration::from_secs(3)).unwrap();
    worker.join().unwrap();
}
