use async_trait::async_trait;
use genja_core::inventory::{
    Connection, ConnectionFailureKind, ConnectionKey, ConnectionManager, ConnectionOpenError,
    ResolvedConnectionParams,
};
use std::sync::Arc;
use tokio::sync::Mutex;

struct LegacyTask;
impl genja_core::task::TaskInfo for LegacyTask {
    fn name(&self) -> &str {
        "legacy"
    }
}
#[async_trait]
impl genja_core::task::Task for LegacyTask {
    fn execution_mode(&self) -> genja_core::task::TaskExecutionMode {
        genja_core::task::TaskExecutionMode::Async
    }
}

struct LegacyResolver;
#[async_trait]
impl genja_core::task::TaskConnectionResolver for LegacyResolver {
    async fn resolve_task_connection(
        &self,
        _: &dyn genja_core::task::Task,
        _: &str,
        _options: &genja_core::inventory::ConnectionOpenOptions,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, genja_core::inventory::ConnectionOpenError>
    {
        Err(ConnectionOpenError::from("temporary timeout"))
    }
}

#[test]
fn string_conversion_in_resolver_does_not_guess_retry_eligibility() {
    use genja_core::task::TaskConnectionResolver;
    let error = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(LegacyResolver.resolve_task_connection(
            &LegacyTask,
            "host",
            &genja_core::inventory::ConnectionOpenOptions::default(),
        ))
        .unwrap_err();
    assert_eq!(error.kind(), ConnectionFailureKind::Unclassified);
    assert_eq!(error.message(), "temporary timeout");
}

#[derive(Debug, Clone)]
struct ClassifiedConnection(ConnectionFailureKind);

#[async_trait]
impl Connection for ClassifiedConnection {
    fn create(&self, _: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(self.clone())
    }
    fn is_alive(&self) -> bool {
        false
    }
    async fn open(&mut self, _: &ResolvedConnectionParams) -> Result<(), ConnectionOpenError> {
        Err(ConnectionOpenError::new(self.0, "backend diagnostic"))
    }
    fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
        Ok(ConnectionKey::new("host", "test"))
    }
}

#[derive(Debug)]
struct LegacyConnection;

#[async_trait]
impl Connection for LegacyConnection {
    fn create(&self, _: &ConnectionKey) -> Box<dyn Connection> {
        Box::new(Self)
    }
    fn is_alive(&self) -> bool {
        false
    }
    async fn open(
        &mut self,
        _: &ResolvedConnectionParams,
    ) -> Result<(), genja_core::inventory::ConnectionOpenError> {
        Err("temporary timeout".into())
    }
    fn close(&mut self) -> Result<ConnectionKey, genja_core::inventory::ConnectionCloseError> {
        Ok(ConnectionKey::new("host", "test"))
    }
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

#[test]
fn manager_preserves_classification_and_string_conversions_remain_unclassified() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let key = ConnectionKey::new("host", "test");
            for kind in [
                ConnectionFailureKind::Transient,
                ConnectionFailureKind::Permanent,
                ConnectionFailureKind::Unclassified,
            ] {
                let manager = ConnectionManager::with_connection_factory(Arc::new(move |_| {
                    Some(Arc::new(Mutex::new(ClassifiedConnection(kind)))
                        as Arc<Mutex<dyn Connection>>)
                }));
                let error = manager.open_connection(&key, &params()).await.unwrap_err();
                assert_eq!(error.kind(), kind);
                assert_eq!(error.message(), "backend diagnostic");
                assert_eq!(
                    manager
                        .open_connection(&key, &params())
                        .await
                        .unwrap_err()
                        .to_string(),
                    "backend diagnostic"
                );
            }
            let mut legacy = LegacyConnection;
            let error = legacy.open(&params()).await.unwrap_err();
            assert_eq!(error.kind(), ConnectionFailureKind::Unclassified);
            assert_eq!(error.message(), "temporary timeout");
            let manager = ConnectionManager::default();
            assert_eq!(
                manager
                    .open_connection(&key, &params())
                    .await
                    .unwrap_err()
                    .kind(),
                ConnectionFailureKind::Permanent
            );
            let manager = ConnectionManager::with_connection_factory(Arc::new(|_| None));
            assert!(
                manager
                    .open_connection(&key, &params())
                    .await
                    .unwrap()
                    .is_none()
            );
        });
}
