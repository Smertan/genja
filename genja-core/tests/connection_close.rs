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
