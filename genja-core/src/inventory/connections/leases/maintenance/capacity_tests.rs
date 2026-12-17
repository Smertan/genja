use super::super::tests::{acquire, idle, setup};
use super::tests::observe_close;
use super::*;
use std::sync::Barrier;
use std::sync::atomic::AtomicUsize;

fn controlled_pool(maximum: usize, fail_close: bool) -> (ManagedConnectionPool, Arc<AtomicUsize>) {
    let (pool, closes) = setup(None, fail_close);
    pool.configure_retention(&CoreConfig::builder().max_idle_connections(maximum).build())
        .unwrap();
    pool.0.signal.stop();
    (pool, closes)
}

fn count(pool: &ManagedConnectionPool) -> usize {
    *pool.0.idle_count.lock().unwrap()
}

#[tokio::test(start_paused = true)]
async fn unlimited_defaults_retain_more_than_sixty_four_idle_connections() {
    let (pool, closes) = setup(None, false);
    let run = ConnectionRun::new();
    for index in 0..80 {
        drop(acquire(&pool, &format!("router{index}"), &run).await);
    }
    tokio::time::advance(Duration::from_secs(3600)).await;
    assert_eq!(count(&pool), 80);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    assert_eq!(Arc::strong_count(&pool.0.signal), 1);
}

#[tokio::test(start_paused = true)]
async fn capacity_retires_oldest_idle_intervals_and_preserves_active_connections() {
    let (pool, closes) = controlled_pool(1, false);
    let run = ConnectionRun::new();
    let mut handles = Vec::new();
    for index in 0..3 {
        let lease = acquire(&pool, &format!("router{index}"), &run).await;
        handles.push(lease.handle());
        drop(lease);
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    let active = acquire(&pool, "active", &run).await;
    assert_eq!(count(&pool), 3);
    assert_eq!(pool.enforce_capacity(1, Instant::now()), None);
    for handle in &handles[..2] {
        let close = observe_close(handle).await;
        assert_eq!(close.reason, ConnectionCloseReason::IdleCapacity);
        assert!(close.local_termination_confirmed());
    }
    assert_eq!(count(&pool), 1);
    assert!(!handles[2].usage().retiring);
    assert_eq!(handles[2].usage().runs, 1);
    assert!(!active.handle().usage().retiring);
    assert_eq!(closes.load(Ordering::SeqCst), 2);
    pool.enforce_capacity(1, Instant::now());
    assert_eq!(closes.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn zero_capacity_waits_for_final_operation_including_a_mutex_waiter() {
    let (pool, closes) = controlled_pool(0, false);
    let run = ConnectionRun::new();
    let lease = acquire(&pool, "router1", &run).await;
    let handle = lease.handle();
    let guard = handle.lock().await.unwrap();
    let mut waiter = Box::pin(handle.lock());
    tokio::select! {
        biased;
        _ = &mut waiter => panic!("command access must remain occupied"),
        _ = std::future::ready(()) => {}
    }
    drop(lease);
    pool.enforce_capacity(0, Instant::now());
    assert_eq!(count(&pool), 0);
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(guard);
    pool.enforce_capacity(0, Instant::now());
    assert_eq!(count(&pool), 0);
    drop(waiter);
    assert_eq!(count(&pool), 1);
    pool.enforce_capacity(0, Instant::now());
    assert_eq!(count(&pool), 0);
    let close = observe_close(&handle).await;
    assert_eq!(close.reason, ConnectionCloseReason::IdleCapacity);
    assert!(close.local_termination_confirmed());
}

#[tokio::test(start_paused = true)]
async fn reacquisition_prevents_extra_eviction_and_revisiting_moves_idle_order() {
    let (pool, closes) = controlled_pool(2, false);
    let run = ConnectionRun::new();
    let mut handles = Vec::new();
    for index in 0..3 {
        let lease = acquire(&pool, &format!("router{index}"), &run).await;
        handles.push(lease.handle());
        drop(lease);
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    let (Some(since), epoch) = idle(&handles[0]) else {
        panic!("idle expected");
    };
    let active = acquire(&pool, "router0", &run).await;
    assert_eq!(count(&pool), 2);
    let (Some(other_since), other_epoch) = idle(&handles[1]) else {
        panic!("idle expected");
    };
    let gate = pool.gate(handles[1].key()).lock_owned().await;
    assert!(!pool.retire_idle_candidate(
        &handles[1].entry,
        other_epoch,
        other_since,
        ConnectionCloseReason::IdleCapacity,
        Some(2)
    ));
    drop(gate);
    pool.enforce_capacity(2, Instant::now());
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    drop(active);
    assert_eq!(count(&pool), 3);
    let gate = pool.gate(handles[0].key()).lock_owned().await;
    assert!(!pool.retire_idle_candidate(
        &handles[0].entry,
        epoch,
        since,
        ConnectionCloseReason::IdleCapacity,
        Some(2)
    ));
    drop(gate);
    pool.enforce_capacity(2, Instant::now());
    assert_eq!(
        observe_close(&handles[1]).await.reason,
        ConnectionCloseReason::IdleCapacity
    );
    assert!(!handles[0].usage().retiring);
    assert!(!handles[2].usage().retiring);
    assert_eq!(count(&pool), 2);
}

#[tokio::test(start_paused = true)]
async fn busy_oldest_key_defers_capacity_without_evicting_younger_instances() {
    let (pool, _) = controlled_pool(1, false);
    let run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &run).await;
    let old = first.handle();
    drop(first);
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = acquire(&pool, "router2", &run).await;
    let young = second.handle();
    drop(second);
    let gate = pool.gate(old.key()).lock_owned().await;
    assert_eq!(
        pool.enforce_capacity(1, Instant::now()),
        Some(Instant::now() + Duration::from_millis(25))
    );
    assert_eq!(count(&pool), 2);
    assert!(!young.usage().retiring);
    drop(gate);
    pool.enforce_capacity(1, Instant::now());
    assert!(observe_close(&old).await.local_termination_confirmed());
    assert!(!young.usage().retiring);
}

#[tokio::test(start_paused = true)]
async fn expiry_reduces_capacity_before_any_extra_eviction_is_selected() {
    let (pool, closes) = controlled_pool(2, false);
    let run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &run).await;
    let old = first.handle();
    drop(first);
    tokio::time::advance(Duration::from_secs(60)).await;
    let second = acquire(&pool, "router2", &run).await;
    let third = acquire(&pool, "router3", &run).await;
    let recent = [second.handle(), third.handle()];
    drop(second);
    drop(third);
    pool.maintain_idle(
        &RetentionPolicy {
            idle_timeout: Some(Duration::from_secs(60)),
            maximum: Some(2),
            cross_run: false,
        },
        Instant::now(),
    );
    assert_eq!(
        observe_close(&old).await.reason,
        ConnectionCloseReason::IdleExpiry
    );
    assert_eq!(count(&pool), 2);
    assert!(recent.iter().all(|handle| !handle.usage().retiring));
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn failed_capacity_close_stays_fenced_without_consuming_idle_capacity() {
    let (pool, closes) = controlled_pool(1, true);
    let run = ConnectionRun::new();
    let first = acquire(&pool, "router1", &run).await;
    let old = first.handle();
    drop(first);
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = acquire(&pool, "router2", &run).await;
    let retained = second.handle();
    drop(second);
    pool.enforce_capacity(1, Instant::now());
    let close = observe_close(&old).await;
    assert_eq!(close.reason, ConnectionCloseReason::IdleCapacity);
    assert!(!close.local_termination_confirmed());
    assert_eq!(count(&pool), 1);
    pool.enforce_capacity(1, Instant::now());
    assert!(!retained.usage().retiring);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    let error = pool
        .acquire(
            old.key(),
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
        ConnectionCloseReason::IdleCapacity
    );
    assert_eq!(
        error.cleanup_error().unwrap().message(),
        "controlled close failure"
    );
    assert_eq!(pool.request_close(old).wait().await, close);
}

#[tokio::test(start_paused = true)]
async fn capacity_selection_racing_acquisition_preserves_exact_idle_count() {
    for _ in 0..16 {
        let (pool, _) = controlled_pool(1, false);
        let run = ConnectionRun::new();
        let first = acquire(&pool, "router1", &run).await;
        let old = first.handle();
        drop(first);
        let second = acquire(&pool, "router2", &run).await;
        let other = second.handle();
        drop(second);
        let (Some(since), epoch) = idle(&old) else {
            panic!("idle expected");
        };
        let barrier = Barrier::new(2);
        let gate = pool.gate(old.key()).lock_owned().await;
        let (admitted, retired) = std::thread::scope(|scope| {
            let contender = scope.spawn(|| {
                barrier.wait();
                ConnectionLease::try_new(old.entry.clone(), Some(&run))
            });
            barrier.wait();
            let retired = pool.retire_idle_candidate(
                &old.entry,
                epoch,
                since,
                ConnectionCloseReason::IdleCapacity,
                Some(1),
            );
            (contender.join().unwrap(), retired)
        });
        assert_eq!(admitted.is_none(), retired);
        assert_eq!(count(&pool), 1);
        drop(admitted);
        drop(gate);
        assert!(
            pool.request_close(old)
                .wait()
                .await
                .local_termination_confirmed()
        );
        assert!(
            pool.request_close(other)
                .wait()
                .await
                .local_termination_confirmed()
        );
        assert_eq!(count(&pool), 0);
    }
}

#[tokio::test]
async fn capacity_only_background_service_starts_without_an_idle_timeout() {
    let (pool, closes) = setup(None, false);
    pool.configure_retention(&CoreConfig::builder().max_idle_connections(0).build())
        .unwrap();
    let run = ConnectionRun::new();
    let lease = acquire(&pool, "router1", &run).await;
    let handle = lease.handle();
    assert_eq!(count(&pool), 0);
    drop(lease);
    let closed = observe_close(&handle).await;
    assert_eq!(closed.reason, ConnectionCloseReason::IdleCapacity);
    assert!(closed.local_termination_confirmed());
    assert_eq!(count(&pool), 0);
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    let fresh = acquire(&pool, "router1", &run).await;
    assert_ne!(fresh.handle().generation(), handle.generation());
}
