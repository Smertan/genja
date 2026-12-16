use async_trait::async_trait;
use genja_core::inventory::{
    BaseBuilderHost, Connection, ConnectionCleanupBudget, ConnectionFailureKind, ConnectionKey,
    ConnectionManager, ConnectionOpenError, ConnectionOpenOptions, ResolvedConnectionParams,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};

#[derive(Debug, Default)]
struct State {
    opens: AtomicUsize,
    closes: AtomicUsize,
    close_fails: AtomicBool,
    started: Notify,
    release: Notify,
    sync_release: std::sync::Mutex<bool>,
    sync_wake: std::sync::Condvar,
}

#[derive(Debug)]
struct TestConnection {
    state: Arc<State>,
    failures: usize,
    kind: ConnectionFailureKind,
    gated: bool,
    blocking: bool,
    alive: bool,
}

#[async_trait]
impl Connection for TestConnection {
    fn create(&self, _: &ConnectionKey) -> Box<dyn Connection> {
        unreachable!()
    }
    fn is_alive(&self) -> bool {
        self.alive
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        let attempt = self.state.opens.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.started.notify_one();
        if self.blocking && attempt == 1 {
            let mut released = self.state.sync_release.lock().unwrap();
            while !*released {
                released = self.state.sync_wake.wait(released).unwrap();
            }
        }
        if self.gated && attempt == 1 {
            self.state.release.notified().await;
        }
        if attempt <= self.failures {
            return Err(ConnectionOpenError::new(self.kind, "scripted failure"));
        }
        self.alive = true;
        Ok(())
    }
    fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
        self.state.closes.fetch_add(1, Ordering::SeqCst);
        if self.state.close_fails.load(Ordering::SeqCst) {
            return Err("scripted close failure".into());
        }
        self.alive = false;
        Ok(ConnectionKey::new("host", "test"))
    }
}

fn manager(
    state: &Arc<State>,
    failures: usize,
    kind: ConnectionFailureKind,
    gated: bool,
) -> Arc<ConnectionManager> {
    let state = state.clone();
    Arc::new(ConnectionManager::with_connection_factory(Arc::new(
        move |_| {
            Some(Arc::new(Mutex::new(TestConnection {
                state: state.clone(),
                failures,
                kind,
                gated,
                blocking: false,
                alive: false,
            })))
        },
    )))
}
fn key() -> ConnectionKey {
    ConnectionKey::new("host", "test")
}
fn params() -> ResolvedConnectionParams {
    ResolvedConnectionParams {
        hostname: "host".into(),
        port: None,
        username: None,
        password: None,
        platform: None,
        extras: None,
    }
}
fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(10), future)
                .await
                .expect("test must not hang");
        });
}

#[test]
fn failed_close_preserves_opening_error_and_prevents_retry_or_reopening() {
    run(async {
        let state = Arc::new(State::default());
        state.close_fails.store(true, Ordering::SeqCst);
        let manager = manager(&state, 1, ConnectionFailureKind::Transient, false);
        let options = ConnectionOpenOptions::default();
        let error = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ConnectionFailureKind::Transient);
        assert_eq!(error.message(), "scripted failure");
        assert_eq!(
            error.cleanup_error().unwrap().message(),
            "scripted close failure"
        );
        assert!(!error.local_termination_confirmed());
        assert_eq!(error.attempts(), 1);
        let metadata = options.execution_metadata().unwrap();
        assert!(!metadata.retry_exhausted);
        assert_eq!(
            metadata.stop_reason,
            Some(genja_core::inventory::ConnectionStopReason::CleanupUnconfirmed)
        );
        let cleanup = metadata.cleanup.unwrap();
        assert!(cleanup.connection_close_observed);
        let close = cleanup.close.unwrap();
        assert_eq!(
            close.state,
            genja_core::inventory::ConnectionCloseState::Failed
        );
        assert!(close.close_returned);
        assert!(!close.close_success);
        assert_eq!(
            close.error.as_ref().unwrap().message(),
            "scripted close failure"
        );
        assert_eq!(error.cleanup_close(), Some(&close));
        let waiter = ConnectionOpenOptions {
            deadline: Some(Instant::now() + Duration::from_millis(20)),
            ..Default::default()
        };
        assert!(
            manager
                .open_connection_with_options(&key(), &params(), &waiter)
                .await
                .unwrap_err()
                .task_deadline_expired()
        );
        assert_eq!(state.opens.load(Ordering::SeqCst), 1);
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
        assert!(manager.get(&key()).is_none());
    });
}

#[test]
fn transient_retry_uses_fresh_instance_and_cached_success_does_not_open_again() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 1, ConnectionFailureKind::Transient, false);
        let options = ConnectionOpenOptions::default();
        let first = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap()
            .unwrap();
        let recovered = options.execution_metadata().unwrap();
        assert_eq!(recovered.attempts, 2);
        assert!(recovered.recovered);
        assert!(!recovered.retry_exhausted);
        assert_eq!(
            recovered.last_failure.unwrap().kind,
            ConnectionFailureKind::Transient
        );
        assert!(recovered.cleanup.unwrap().connection_close_observed);
        let second = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let cached = options.execution_metadata().unwrap();
        assert_eq!(cached.attempts, 0);
        assert!(cached.cache_reused);
        assert!(!cached.recovered);
        assert!(cached.last_failure.is_none());
        assert!(cached.cleanup.is_none());
        let cached_json = serde_json::to_value(&cached).unwrap();
        assert!(cached_json.get("recovered").is_none());
        assert!(cached_json.get("retry_exhausted").is_none());
        assert_eq!(state.opens.load(Ordering::SeqCst), 2);
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
        assert_eq!(
            manager
                .connection_counters_for("test")
                .unwrap()
                .create_calls,
            2
        );
    });
}

#[test]
fn exhausted_permanent_and_unclassified_failures_stop_at_the_correct_limit() {
    run(async {
        for (kind, attempts) in [
            (ConnectionFailureKind::Transient, 3),
            (ConnectionFailureKind::Permanent, 1),
            (ConnectionFailureKind::Unclassified, 1),
        ] {
            let state = Arc::new(State::default());
            let manager = manager(&state, 10, kind, false);
            let error = manager
                .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
                .await
                .unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(error.attempts(), attempts);
            assert!(error.local_termination_confirmed());
            assert_eq!(state.opens.load(Ordering::SeqCst), attempts);
            assert_eq!(state.closes.load(Ordering::SeqCst), attempts);
            assert!(manager.get(&key()).is_none());
        }
    });
}

#[test]
fn timed_out_attempt_retries_only_after_open_returns_and_close_finishes() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let releaser = state.clone();
        tokio::spawn(async move {
            releaser.started.notified().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(releaser.opens.load(Ordering::SeqCst), 1);
            releaser.release.notify_one();
        });
        let options = ConnectionOpenOptions {
            timeout: Some(Duration::from_millis(5)),
            ..Default::default()
        };
        manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap();
        assert_eq!(state.opens.load(Ordering::SeqCst), 2);
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
        assert!(options.cleanup.elapsed() > Duration::ZERO);
    });
}

#[test]
fn unconfirmed_timeout_returns_without_starting_another_attempt() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let options = ConnectionOpenOptions {
            timeout: Some(Duration::from_millis(10)),
            ..Default::default()
        };
        options.cleanup.record(options.cleanup.limit());
        let error = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        assert!(error.attempt_timed_out());
        assert!(!error.local_termination_confirmed());
        let metadata = options.execution_metadata().unwrap();
        assert_eq!(
            metadata.stop_reason,
            Some(genja_core::inventory::ConnectionStopReason::CleanupUnconfirmed)
        );
        assert!(!metadata.retry_exhausted);
        assert_eq!(metadata.timeout.unwrap().attempt_timeouts, 1);
        assert!(!metadata.cleanup.unwrap().connection_close_observed);
        assert_eq!(state.opens.load(Ordering::SeqCst), 1);
        assert!(manager.get(&key()).is_none());
        state.release.notify_one();
        // The still-owned lifecycle lock prevents the next caller from racing cleanup.
        manager
            .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
            .await
            .unwrap();
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn waiter_task_deadline_does_not_close_another_callers_connection() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let first_manager = manager.clone();
        let first = tokio::spawn(async move {
            first_manager
                .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
                .await
        });
        state.started.notified().await;
        let options = ConnectionOpenOptions {
            deadline: Some(Instant::now() + Duration::from_millis(20)),
            timeout: Some(Duration::from_millis(1)),
            ..Default::default()
        };
        let error = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        assert!(error.task_deadline_expired());
        assert!(!error.attempt_timed_out());
        assert_eq!(error.attempts(), 0);
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);
        state.release.notify_one();
        first.await.unwrap().unwrap();
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn connection_timer_excludes_waiting_for_shared_access() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let first_manager = manager.clone();
        let first = tokio::spawn(async move {
            first_manager
                .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
                .await
        });
        state.started.notified().await;
        let second_manager = manager.clone();
        let second = tokio::spawn(async move {
            second_manager
                .open_connection_with_options(
                    &key(),
                    &params(),
                    &ConnectionOpenOptions {
                        timeout: Some(Duration::from_millis(1)),
                        ..Default::default()
                    },
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!second.is_finished());
        state.release.notify_one();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        assert_eq!(state.opens.load(Ordering::SeqCst), 1);
    });
}

struct PolicyResolver(Arc<ConnectionManager>);
#[async_trait]
impl genja_core::task::TaskConnectionResolver for PolicyResolver {
    async fn resolve_task_connection(
        &self,
        _: &dyn genja_core::task::Task,
        _: &str,
        options: &ConnectionOpenOptions,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, ConnectionOpenError> {
        self.0
            .open_connection_with_options(&key(), &params(), options)
            .await
    }
}

struct BodyTask(bool);
impl genja_core::task::TaskInfo for BodyTask {
    fn name(&self) -> &str {
        "body"
    }
    fn connection_plugin_name(&self) -> Option<&str> {
        Some("test")
    }
}
#[async_trait]
impl genja_core::task::Task for BodyTask {
    fn execution_mode(&self) -> genja_core::task::TaskExecutionMode {
        if self.0 {
            genja_core::task::TaskExecutionMode::Blocking
        } else {
            genja_core::task::TaskExecutionMode::Async
        }
    }
    async fn start_async(
        &self,
        _: &genja_core::inventory::Host,
        _: &genja_core::task::TaskRuntimeContext,
    ) -> Result<genja_core::task::HostTaskResult, genja_core::task::TaskError> {
        Ok(genja_core::task::HostTaskResult::passed(
            genja_core::task::TaskSuccess::new(),
        ))
    }
}

#[test]
fn connection_retries_do_not_consume_task_attempts() {
    run(async {
        use genja_core::task::{TaskDefinition, TaskResults, TaskRunOptions};
        for (failures, expected_task_attempts) in [(1, 1), (10, 0)] {
            let state = Arc::new(State::default());
            let resolver = PolicyResolver(manager(
                &state,
                failures,
                ConnectionFailureKind::Transient,
                false,
            ));
            let definition = TaskDefinition::new(BodyTask(false));
            let mut results = TaskResults::new("body");
            let config = genja_core::settings::RunnerConfig::builder()
                .max_connection_attempts(2)
                .build();
            definition
                .start_with_connection_resolver_runner_config_and_options(
                    "host",
                    &genja_core::inventory::Host::builder().build(),
                    &mut results,
                    Some(&resolver),
                    &config,
                    TaskRunOptions::new(0),
                )
                .await
                .unwrap();
            assert_eq!(state.opens.load(Ordering::SeqCst), 2);
            let result = results.host_result("host").unwrap();
            assert_eq!(
                result.execution_metadata().attempts(),
                expected_task_attempts
            );
            let connection = result.execution_metadata().connection().unwrap();
            assert_eq!(connection.attempts, 2);
            assert_eq!(connection.max_attempts, 2);
            assert_eq!(connection.recovered, failures == 1);
            assert_eq!(connection.retry_exhausted, failures == 10);
            let connection_json = serde_json::to_value(connection).unwrap();
            assert_eq!(
                connection_json.get("recovered"),
                if failures == 1 {
                    Some(&serde_json::Value::Bool(true))
                } else {
                    None
                }
            );
            assert_eq!(
                connection_json.get("retry_exhausted"),
                if failures == 10 {
                    Some(&serde_json::Value::Bool(true))
                } else {
                    None
                }
            );
            assert_eq!(
                connection.stop_reason,
                if failures == 10 {
                    Some(genja_core::inventory::ConnectionStopReason::AttemptsExhausted)
                } else {
                    None
                }
            );
            let raw: serde_json::Value =
                serde_json::from_str(&results.to_raw_json_string().unwrap()).unwrap();
            let human: serde_json::Value =
                serde_json::from_str(&results.to_json_string().unwrap()).unwrap();
            assert_eq!(
                raw["hosts"]["host"]["execution_metadata"]["connection"],
                human["hosts"]["host"]["execution_metadata"]["connection"]
            );
            assert_eq!(
                raw["hosts"]["host"]["execution_metadata"]["connection"]["last_failure"]["kind"],
                "transient"
            );
        }
    });
}

#[test]
fn blocking_explicit_task_timeout_is_rejected_before_connection_setup() {
    run(async {
        use genja_core::task::{TaskDefinition, TaskResults, TaskRunOptions};
        let state = Arc::new(State::default());
        let resolver = PolicyResolver(manager(&state, 0, ConnectionFailureKind::Transient, false));
        let definition = TaskDefinition::new(BodyTask(true));
        let mut results = TaskResults::new("body");
        assert!(
            definition
                .start_with_connection_resolver_and_options(
                    "host",
                    &genja_core::inventory::Host::builder().build(),
                    &mut results,
                    Some(&resolver),
                    TaskRunOptions::new(0).with_task_timeout(Duration::from_secs(1))
                )
                .await
                .is_err()
        );
        assert_eq!(state.opens.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn overall_deadline_wins_during_open_and_during_cleanup() {
    run(async {
        for connection_timeout in [None, Some(Duration::from_millis(5))] {
            let state = Arc::new(State::default());
            let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
            let releaser = state.clone();
            tokio::spawn(async move {
                releaser.started.notified().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                releaser.release.notify_one();
            });
            let options = ConnectionOpenOptions {
                deadline: Some(Instant::now() + Duration::from_millis(20)),
                timeout: connection_timeout,
                ..Default::default()
            };
            let error = manager
                .open_connection_with_options(&key(), &params(), &options)
                .await
                .unwrap_err();
            assert!(error.task_deadline_expired());
            assert!(error.local_termination_confirmed());
            assert_eq!(state.opens.load(Ordering::SeqCst), 1);
            assert_eq!(state.closes.load(Ordering::SeqCst), 1);
        }
    });
}

#[test]
fn blocking_backend_cannot_stall_the_callers_timeout() {
    run(async {
        let state = Arc::new(State::default());
        let factory_state = state.clone();
        let manager = ConnectionManager::with_connection_factory(Arc::new(move |_| {
            Some(Arc::new(Mutex::new(TestConnection {
                state: factory_state.clone(),
                failures: 0,
                kind: ConnectionFailureKind::Transient,
                gated: false,
                blocking: true,
                alive: false,
            })))
        }));
        let options = ConnectionOpenOptions {
            timeout: Some(Duration::from_millis(20)),
            ..Default::default()
        };
        options.cleanup.record(options.cleanup.limit());
        let error = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        assert!(error.attempt_timed_out());
        assert!(!error.local_termination_confirmed());
        *state.sync_release.lock().unwrap() = true;
        state.sync_wake.notify_one();
        manager
            .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
            .await
            .unwrap();
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn dropped_caller_leaves_cleanup_owned_and_never_publishes_late_success() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let first_manager = manager.clone();
        let first = tokio::spawn(async move {
            first_manager
                .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
                .await
        });
        state.started.notified().await;
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(manager.get(&key()).is_none());
        state.release.notify_one();
        // The next caller can open only after the abandoned instance was closed.
        manager
            .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
            .await
            .unwrap();
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
        assert_eq!(state.opens.load(Ordering::SeqCst), 2);
    });
}

#[test]
fn configured_cleanup_budget_is_cumulative_and_does_not_confirm_stalled_opening() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let cleanup = Arc::new(ConnectionCleanupBudget::new(Duration::from_millis(30)));
        cleanup.record(Duration::from_millis(20));
        assert_eq!(cleanup.remaining(), Duration::from_millis(10));
        let options = ConnectionOpenOptions {
            timeout: Some(Duration::from_millis(10)),
            cleanup: cleanup.clone(),
            ..Default::default()
        };
        let error = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        assert!(error.attempt_timed_out());
        assert!(!error.local_termination_confirmed());
        assert!(cleanup.remaining().is_zero());
        assert_eq!(state.opens.load(Ordering::SeqCst), 1);
        state.release.notify_one();
        manager
            .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
            .await
            .unwrap();
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn no_connection_metadata_is_omitted_and_missing_instance_does_not_claim_close() {
    use genja_core::task::{HostTaskResult, TaskSuccess};
    let plain = HostTaskResult::passed(TaskSuccess::new());
    assert!(plain.execution_metadata().connection().is_none());
    assert!(
        serde_json::to_value(plain).unwrap()["execution_metadata"]
            .get("connection")
            .is_none()
    );
    run(async {
        let manager = ConnectionManager::with_connection_factory(Arc::new(|_| None));
        let options = ConnectionOpenOptions::default();
        manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        let metadata = options.execution_metadata().unwrap();
        assert_eq!(metadata.attempts, 1);
        assert_eq!(
            metadata.stop_reason,
            Some(genja_core::inventory::ConnectionStopReason::PermanentFailure)
        );
        let cleanup = metadata.cleanup.unwrap();
        assert!(cleanup.local_termination_confirmed);
        assert!(!cleanup.connection_close_observed);
    });
}

#[test]
fn expired_task_deadline_starts_no_connection_attempt() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, false);
        let options = ConnectionOpenOptions {
            deadline: Some(Instant::now()),
            ..Default::default()
        };
        let error = manager
            .open_connection_with_options(&key(), &params(), &options)
            .await
            .unwrap_err();
        assert!(error.task_deadline_expired());
        assert_eq!(error.attempts(), 0);
        assert_eq!(state.opens.load(Ordering::SeqCst), 0);
        let metadata = options.execution_metadata().unwrap();
        assert_eq!(metadata.attempts, 0);
        assert_eq!(
            metadata.stop_reason,
            Some(genja_core::inventory::ConnectionStopReason::TaskDeadline)
        );
        assert!(metadata.cleanup.is_none());
    });
}

#[test]
fn stalled_initial_opening_does_not_block_another_connection_key() {
    run(async {
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let first_manager = manager.clone();
        let first = tokio::spawn(async move {
            first_manager
                .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
                .await
        });
        state.started.notified().await;
        let second = tokio::time::timeout(
            Duration::from_secs(1),
            manager.open_connection_with_options(
                &ConnectionKey::new("other-host", "test"),
                &params(),
                &ConnectionOpenOptions::default(),
            ),
        )
        .await;
        state.release.notify_one();
        assert!(
            second
                .expect("independent key must not wait for the stalled opening")
                .is_ok()
        );
        first.await.unwrap().unwrap();
        assert_eq!(state.opens.load(Ordering::SeqCst), 2);
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn blocking_body_honors_connection_timeout_and_ignores_runner_task_timeout() {
    run(async {
        use genja_core::task::{TaskDefinition, TaskFailureKind, TaskResults};
        let state = Arc::new(State::default());
        let manager = manager(&state, 0, ConnectionFailureKind::Transient, true);
        let resolver = PolicyResolver(manager.clone());
        let config = genja_core::settings::RunnerConfig::builder()
            .task_timeout(Duration::from_millis(1))
            .connection_timeout(Duration::from_millis(10))
            .cleanup_timeout(Duration::from_millis(10))
            .build();
        let mut results = TaskResults::new("body");
        TaskDefinition::new(BodyTask(true))
            .start_with_connection_resolver_and_runner_config(
                "host",
                &genja_core::inventory::Host::builder().build(),
                &mut results,
                Some(&resolver),
                &config,
                0,
            )
            .await
            .unwrap();
        let result = results.host_result("host").unwrap();
        assert!(matches!(
            result.failure().unwrap().kind(),
            TaskFailureKind::Timeout
        ));
        assert_eq!(result.execution_metadata().attempts(), 0);
        let connection = result.execution_metadata().connection().unwrap();
        assert_eq!(connection.attempts, 1);
        assert_eq!(connection.timeout.as_ref().unwrap().attempt_timeouts, 1);
        assert!(!connection.timeout.as_ref().unwrap().task_deadline_expired);
        assert!(
            !connection
                .cleanup
                .as_ref()
                .unwrap()
                .local_termination_confirmed
        );
        state.release.notify_one();
        manager
            .open_connection_with_options(&key(), &params(), &ConnectionOpenOptions::default())
            .await
            .unwrap();
    });
}

#[test]
fn task_application_failures_never_restart_initial_connection_setup() {
    use genja_core::task::{
        Task, TaskDefinition, TaskExecutionMode, TaskFailure, TaskInfo, TaskResults,
        TaskRetryConfig,
    };
    struct FailingBody(Arc<AtomicUsize>);
    impl TaskInfo for FailingBody {
        fn name(&self) -> &str {
            "failing_body"
        }
        fn connection_plugin_name(&self) -> Option<&str> {
            Some("test")
        }
    }
    #[async_trait]
    impl Task for FailingBody {
        fn execution_mode(&self) -> TaskExecutionMode {
            TaskExecutionMode::Async
        }
        async fn start_async(
            &self,
            _: &genja_core::inventory::Host,
            _: &genja_core::task::TaskRuntimeContext,
        ) -> Result<genja_core::task::HostTaskResult, genja_core::task::TaskError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(genja_core::task::HostTaskResult::failed(
                TaskFailure::new(genja_core::GenjaError::Message(
                    "task application failed".into(),
                ))
                .with_retryable(true),
            ))
        }
    }
    run(async {
        for task_attempts in [1, 3] {
            let state = Arc::new(State::default());
            let resolver =
                PolicyResolver(manager(&state, 1, ConnectionFailureKind::Transient, false));
            let calls = Arc::new(AtomicUsize::new(0));
            let config = genja_core::settings::RunnerConfig::builder()
                .max_connection_attempts(3)
                .task_retry(
                    TaskRetryConfig::builder()
                        .allow(task_attempts > 1)
                        .max_attempts(task_attempts)
                        .build(),
                )
                .build();
            let mut results = TaskResults::new("failing_body");
            TaskDefinition::new(FailingBody(calls.clone()))
                .start_with_connection_resolver_and_runner_config(
                    "host",
                    &genja_core::inventory::Host::builder().build(),
                    &mut results,
                    Some(&resolver),
                    &config,
                    0,
                )
                .await
                .unwrap();
            let result = results.host_result("host").unwrap();
            assert!(result.is_failed());
            assert_eq!(calls.load(Ordering::SeqCst), task_attempts);
            assert_eq!(result.execution_metadata().attempts(), task_attempts);
            assert_eq!(state.opens.load(Ordering::SeqCst), 2);
            let connection = result.execution_metadata().connection().unwrap();
            assert_eq!(connection.attempts, 2);
            assert_eq!(
                connection.outcome,
                genja_core::inventory::ConnectionOutcome::Opened
            );
            assert!(connection.recovered);
            assert!(!connection.retry_exhausted);
        }
    });
}
