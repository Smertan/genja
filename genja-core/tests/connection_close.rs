use genja_core::inventory::{
    ConnectionCloseOperation, ConnectionCloseReason, ConnectionCloseState, ConnectionKey,
};
use std::time::Duration;

#[tokio::test]
async fn cancelled_waiter_does_not_cancel_shared_failure_or_allow_overwrite() {
    let operation = ConnectionCloseOperation::new(
        &ConnectionKey::new("router1", "ssh"),
        Some(42),
        ConnectionCloseReason::TaskTimeout,
    );
    operation.request();
    operation.set_deferred_active_use(true);
    let close = operation.handle();
    let (release, released) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        released.await.unwrap();
        operation.complete(Err("backend close failed".into()));
        operation.complete(Ok(()));
    });
    assert!(
        tokio::time::timeout(Duration::ZERO, close.wait())
            .await
            .is_err()
    );
    assert_eq!(close.snapshot().state, ConnectionCloseState::Pending);
    assert!(close.snapshot().deferred_active_use);
    release.send(()).unwrap();
    let completed = close.wait().await;
    assert_eq!(completed.state, ConnectionCloseState::Failed);
    assert!(completed.close_requested);
    assert!(completed.close_returned);
    assert!(!completed.close_success);
    assert!(!completed.deferred_active_use);
    assert_eq!(completed.generation, Some(42));
    assert_eq!(
        completed.error.as_ref().unwrap().message(),
        "backend close failed"
    );
    assert_eq!(completed, close.wait().await);
    let json = serde_json::to_value(&completed).unwrap();
    assert_eq!(json["state"], "failed");
    assert_eq!(json["error"]["message"], "backend close failed");
    assert!(json["elapsed_seconds"].as_f64().unwrap().is_finite());
}

#[tokio::test]
async fn no_instance_and_unconfirmed_completion_never_claim_a_returned_close() {
    let key = ConnectionKey::new("router1", "ssh");
    let absent = ConnectionCloseOperation::new(&key, None, ConnectionCloseReason::OpeningCleanup);
    absent.not_required();
    let absent = absent.handle().wait().await;
    assert!(absent.local_termination_confirmed());
    assert!(!absent.close_requested);
    assert!(!absent.close_returned);
    assert!(!absent.close_success);
    let unconfirmed =
        ConnectionCloseOperation::new(&key, None, ConnectionCloseReason::OpeningCleanup);
    unconfirmed.unconfirmed("worker panicked");
    let unconfirmed = unconfirmed.handle().wait().await;
    assert!(!unconfirmed.local_termination_confirmed());
    assert!(!unconfirmed.close_returned);
    assert_eq!(unconfirmed.state, ConnectionCloseState::Unconfirmed);
    let abandoned = ConnectionCloseOperation::new(&key, None, ConnectionCloseReason::TaskTimeout);
    let observer = abandoned.handle();
    drop(abandoned);
    assert_eq!(
        observer.wait().await.state,
        ConnectionCloseState::Unconfirmed
    );
}

#[tokio::test]
async fn concurrent_observers_share_each_terminal_outcome_without_lost_notifications() {
    use std::sync::Arc;

    tokio::time::timeout(Duration::from_secs(5), async {
        for state in [
            ConnectionCloseState::Closed,
            ConnectionCloseState::Failed,
            ConnectionCloseState::Unconfirmed,
        ] {
            let operation = ConnectionCloseOperation::new(
                &ConnectionKey::new("many-observers", "ssh"),
                Some(7),
                ConnectionCloseReason::Replacement,
            );
            operation.request();
            let close = operation.handle();
            let before = close.snapshot();
            let ready = Arc::new(tokio::sync::Barrier::new(17));
            let mut observers = tokio::task::JoinSet::new();
            for _ in 0..16 {
                let close = close.clone();
                let ready = ready.clone();
                observers.spawn(async move {
                    ready.wait().await;
                    close.wait().await
                });
            }
            ready.wait().await;
            match state {
                ConnectionCloseState::Closed => operation.complete(Ok(())),
                ConnectionCloseState::Failed => operation.complete(Err("backend failed".into())),
                ConnectionCloseState::Unconfirmed => {
                    operation.unconfirmed("worker completion unknown")
                }
                _ => unreachable!(),
            }
            drop(operation);
            let terminal = close.wait().await;
            while let Some(observed) = observers.join_next().await {
                assert_eq!(observed.unwrap(), terminal);
            }
            assert_eq!(before.state, ConnectionCloseState::Pending);
            assert_eq!(terminal.state, state);
            assert_eq!(
                terminal.local_termination_confirmed(),
                state == ConnectionCloseState::Closed
            );
            assert_eq!(close.snapshot(), terminal);
        }
    })
    .await
    .expect("all observers must see completion");
}

struct CleanupWarnings;

static CLEANUP_WARNINGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static LOGGER: CleanupWarnings = CleanupWarnings;

impl log::Log for CleanupWarnings {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() == log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        let message = record.args().to_string();
        if record.level() == log::Level::Warn && message.contains("host=\"warning-once-host\" ") {
            CLEANUP_WARNINGS.lock().unwrap().push(message);
        }
    }

    fn flush(&self) {}
}

#[tokio::test]
async fn failed_operation_logs_once_for_all_observers_and_completion_attempts() {
    log::set_logger(&LOGGER).expect("this test binary installs one logger");
    log::set_max_level(log::LevelFilter::Warn);
    let operation = ConnectionCloseOperation::new(
        &ConnectionKey::new("warning-once-host", "ssh"),
        Some(9),
        ConnectionCloseReason::TaskTimeout,
    );
    let observers: Vec<_> = (0..8).map(|_| operation.handle()).collect();
    operation.complete(Err("controlled diagnostic".into()));
    operation.complete(Ok(()));
    operation.unconfirmed("late diagnostic must not replace the original");
    drop(operation);
    for observer in observers {
        assert_eq!(
            observer.wait().await.error.unwrap().message(),
            "controlled diagnostic"
        );
    }
    let warnings = CLEANUP_WARNINGS.lock().unwrap();
    assert_eq!(warnings.len(), 1);
    for expected in [
        "plugin=\"ssh\"",
        "generation=Some(9)",
        "reason=TaskTimeout",
        "state=Failed",
        "diagnostic=backend_close_failed",
    ] {
        assert!(warnings[0].contains(expected), "{}", warnings[0]);
    }
    assert!(!warnings[0].contains("controlled diagnostic"));
}
