//! Initial opening policy and exclusive ownership of interrupted attempts.

use super::leases::OpeningScope;
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Shared maximum cleanup observation time for one task on one host.
#[derive(Debug)]
pub struct ConnectionCleanupBudget {
    limit: Duration,
    used_nanos: AtomicU64,
}

impl ConnectionCleanupBudget {
    /// Maximum cumulative observation time, separate from execution deadlines.
    pub const DEFAULT_LIMIT: Duration = Duration::from_secs(5);

    /// Create a positive, finite observation budget. This does not stop backend work.
    ///
    /// # Panics
    /// Panics for zero or a duration unrepresentable by the runtime clock.
    pub fn new(limit: Duration) -> Self {
        assert!(
            !limit.is_zero() && Instant::now().checked_add(limit).is_some(),
            "cleanup_timeout must be positive and representable by the runtime clock"
        );
        Self {
            limit,
            used_nanos: AtomicU64::new(0),
        }
    }

    /// Configured total observation limit for this task-host execution.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Time remaining for observing local completion and connection closure.
    pub fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.elapsed())
    }

    /// Total time spent observing cleanup for this task-host execution.
    pub fn elapsed(&self) -> Duration {
        Duration::from_nanos(self.used_nanos.load(Ordering::Acquire))
    }

    /// Charge elapsed observation time against this budget.
    pub fn record(&self, elapsed: Duration) {
        let nanos = elapsed.as_nanos().min(u64::MAX as u128) as u64;
        let _ = self
            .used_nanos
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                Some(used.saturating_add(nanos))
            });
    }
}

impl Default for ConnectionCleanupBudget {
    fn default() -> Self {
        Self::new(Self::DEFAULT_LIMIT)
    }
}

/// Initial connection limits for one task-host execution.
///
/// The overall deadline includes lock waits. The connection timeout starts only
/// after exclusive shared access is acquired and opening is necessary.
#[derive(Clone, Debug)]
pub struct ConnectionOpenOptions {
    /// Shared initial setup summary. Allocate a fresh slot for each task-host.
    pub metadata: Arc<std::sync::Mutex<Option<ConnectionExecutionMetadata>>>,
    /// Positive total opening attempt limit, including the first.
    pub max_attempts: usize,
    /// Optional maximum duration of each opening attempt.
    pub timeout: Option<Duration>,
    /// Existing overall task-host deadline; never reset between attempts.
    pub deadline: Option<Instant>,
    /// Cleanup budget shared with later task execution and verification.
    pub cleanup: Arc<ConnectionCleanupBudget>,
}

impl Default for ConnectionOpenOptions {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            timeout: None,
            deadline: None,
            cleanup: Arc::default(),
            metadata: Arc::default(),
        }
    }
}

impl ConnectionOpenOptions {
    /// Read the current initial connection summary, if setup was attempted.
    pub fn execution_metadata(&self) -> Option<ConnectionExecutionMetadata> {
        self.metadata
            .lock()
            .expect("connection metadata lock poisoned")
            .clone()
    }

    /// Record a final setup failure, including errors before the manager is called.
    pub fn record_failure(&self, error: &ConnectionOpenError) {
        let mut slot = self
            .metadata
            .lock()
            .expect("connection metadata lock poisoned");
        let metadata = slot.get_or_insert_with(|| self.initial_metadata());
        metadata.outcome = ConnectionOutcome::Failed;
        metadata.recovered = false;
        metadata.last_failure = Some(ConnectionFailureMetadata {
            kind: error.kind(),
            message: error.message().to_owned(),
        });
        if let Some(close) = error.cleanup_close() {
            metadata.cleanup = Some(ConnectionCleanupMetadata {
                grace_seconds: self.cleanup.limit().as_secs_f64(),
                elapsed_seconds: self.cleanup.elapsed().as_secs_f64(),
                local_termination_confirmed: error.local_termination_confirmed(),
                connection_close_observed: close.close_returned,
                close: Some(close.clone()),
                external_state_known: false,
            });
        }
        metadata.retry_exhausted = error.local_termination_confirmed
            && !error.task_deadline_expired
            && error.kind() == ConnectionFailureKind::Transient
            && metadata.attempts >= self.max_attempts;
        metadata.stop_reason = Some(if !error.local_termination_confirmed {
            ConnectionStopReason::CleanupUnconfirmed
        } else if error.task_deadline_expired {
            ConnectionStopReason::TaskDeadline
        } else if metadata.retry_exhausted {
            ConnectionStopReason::AttemptsExhausted
        } else if error.kind() == ConnectionFailureKind::Permanent {
            ConnectionStopReason::PermanentFailure
        } else {
            ConnectionStopReason::UnclassifiedFailure
        });
        if error.task_deadline_expired {
            metadata
                .timeout
                .get_or_insert_with(Default::default)
                .task_deadline_expired = true;
        }
    }

    fn initial_metadata(&self) -> ConnectionExecutionMetadata {
        ConnectionExecutionMetadata {
            attempts: 0,
            max_attempts: self.max_attempts,
            cache_reused: false,
            outcome: ConnectionOutcome::Failed,
            recovered: false,
            retry_exhausted: false,
            timeout_seconds: self.timeout.map(|value| value.as_secs_f64()),
            stop_reason: None,
            last_failure: None,
            timeout: None,
            cleanup: None,
        }
    }
}

fn deadline_error() -> ConnectionOpenError {
    let mut error = ConnectionOpenError::new(
        ConnectionFailureKind::Permanent,
        "task deadline expired during connection setup",
    );
    error.task_deadline_expired = true;
    error
}

async fn until<F: std::future::Future>(
    deadline: Option<Instant>,
    future: F,
) -> Result<F::Output, ConnectionOpenError> {
    match deadline {
        Some(deadline) => {
            if Instant::now() >= deadline {
                return Err(deadline_error());
            }
            tokio::time::timeout_at(deadline.into(), future)
                .await
                .map_err(|_| deadline_error())
        }
        None => Ok(future.await),
    }
}

type Opened = Result<Arc<Mutex<dyn Connection>>, ConnectionOpenError>;

async fn until_admission<F: std::future::Future>(
    scope: Option<&OpeningScope>,
    deadline: Option<Instant>,
    future: F,
) -> Result<F::Output, ConnectionOpenError> {
    if let Some(scope) = scope {
        scope.check()?;
        tokio::select! { result = until(deadline, future) => result,
        _ = scope.stopped() => Err(super::leases::admission_error()) }
    } else {
        until(deadline, future).await
    }
}

/// The worker owns the lifecycle guard until it receives acceptance or finishes
/// closure. Dropping the caller's acceptance sender requests cleanup; the worker
/// never mutates a cache slot, so late completion cannot evict a newer instance.
struct OpeningWorker {
    opened: oneshot::Receiver<Opened>,
    accept: std::sync::mpsc::Sender<()>,
    close: ConnectionCloseHandle,
}

fn spawn_opening(
    factory: Arc<ConnectionFactory>,
    key: ConnectionKey,
    params: ResolvedConnectionParams,
    lifecycle: OwnedMutexGuard<()>,
    existing: Option<tokio::sync::OwnedMutexGuard<dyn Connection>>,
    counters: Arc<DashMap<String, ConnectionCounters>>,
    shutdown: Option<(OpeningScope, Arc<ConnectionCleanupBudget>)>,
) -> Result<OpeningWorker, ConnectionOpenError> {
    let (opened_tx, opened) = oneshot::channel();
    let (accept, accepted) = std::sync::mpsc::channel();
    let close = ConnectionCloseHandle::new(&key, None, ConnectionCloseReason::OpeningCleanup);
    let worker_close = close.clone();
    if let Some((scope, budget)) = &shutdown {
        scope.check()?;
        scope.track_close(close.clone(), budget.clone());
    }
    let runtime = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("genja-connection-open".into())
        .spawn(move || {
            let _shutdown_owner = shutdown;
            let _runtime_context = runtime.enter();
            // Catch panics only to keep cleanup ownership. A panic is never evidence
            // of successful termination/closure: no completion acknowledgement is sent.
            let mut cleanup_failed = false;
            let completed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let connection = match existing {
                    Some(guard) => {
                        let connection = tokio::sync::OwnedMutexGuard::mutex(&guard).clone();
                        drop(guard);
                        Some(connection)
                    }
                    None => {
                        let connection = factory(&key);
                        if connection.is_some() {
                            counters
                                .entry(key.plugin_name.clone())
                                .or_default()
                                .create_calls += 1;
                        }
                        connection
                    }
                };
                let Some(connection) = connection else {
                    let _ = opened_tx.send(Err(ConnectionOpenError::new(
                        ConnectionFailureKind::Permanent,
                        "required connection plugin supplied no instance",
                    )));
                    worker_close.not_required();
                    return;
                };
                let mut guard = connection.blocking_lock();
                let result = runtime.block_on(guard.open(&params));
                if result.is_ok() {
                    counters
                        .entry(key.plugin_name.clone())
                        .or_default()
                        .open_calls += 1;
                }
                let successful = result.is_ok();
                let sent = opened_tx.send(result.map(|()| connection.clone())).is_ok();
                let close_required = !(successful && sent && accepted.recv().is_ok());
                let cleanup = if close_required {
                    worker_close.request();
                    counters
                        .entry(key.plugin_name.clone())
                        .or_default()
                        .close_calls += 1;
                    guard.close().map(|_| true)
                } else {
                    Ok(false)
                };
                cleanup_failed = cleanup.is_err();
                drop(guard);
                if close_required {
                    worker_close.complete(cleanup.map(|_| ()));
                } else {
                    worker_close.not_required();
                }
            }));
            if completed.is_err() || cleanup_failed {
                if completed.is_err() {
                    worker_close.unconfirmed(
                        "connection opening worker panicked; local cleanup is unconfirmed",
                    );
                }
                // Failed or panicking closure cannot confirm cleanup. Keep this key fenced
                // even if another invocation was already waiting for its lifecycle lock.
                std::mem::forget(lifecycle);
            }
        })
        .map_err(|error| {
            close.not_required();
            ConnectionOpenError::from(error.to_string())
        })?;
    Ok(OpeningWorker {
        opened,
        accept,
        close,
    })
}

impl ConnectionManager {
    /// Open an initial connection using bounded attempts and exclusive cleanup.
    ///
    /// Live cache reuse consumes no opening attempt. Failed instances are evicted
    /// and closed before retrying. Opening and closure run on an owned thread, so
    /// synchronous backend work cannot block the caller's deadline. A timeout
    /// stops waiting for success, then observes natural local completion and close
    /// within the remaining cleanup budget; it does not claim remote cancellation.
    /// An unconfirmed attempt retains its lifecycle guard and must block its host.
    pub async fn open_connection_with_options(
        &self,
        key: &ConnectionKey,
        params: &ResolvedConnectionParams,
        options: &ConnectionOpenOptions,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, ConnectionOpenError> {
        self.open_connection_tracked(key, params, options, None)
            .await
    }

    pub(super) async fn open_connection_with_admission(
        &self,
        key: &ConnectionKey,
        params: &ResolvedConnectionParams,
        options: &ConnectionOpenOptions,
        scope: &OpeningScope,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, ConnectionOpenError> {
        self.open_connection_tracked(key, params, options, Some(scope))
            .await
    }

    async fn open_connection_tracked(
        &self,
        key: &ConnectionKey,
        params: &ResolvedConnectionParams,
        options: &ConnectionOpenOptions,
        scope: Option<&OpeningScope>,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, ConnectionOpenError> {
        *options
            .metadata
            .lock()
            .expect("connection metadata lock poisoned") = Some(options.initial_metadata());
        let mut result = self
            .open_initial_connection(key, params, options, scope)
            .await;
        if let Err(error) = &mut result {
            error.attempts = options
                .execution_metadata()
                .map_or(0, |metadata| metadata.attempts);
            error.cleanup_elapsed = options.cleanup.elapsed();
        }
        if let Err(error) = &result {
            options.record_failure(error);
        }
        result
    }

    async fn open_initial_connection(
        &self,
        key: &ConnectionKey,
        params: &ResolvedConnectionParams,
        options: &ConnectionOpenOptions,
        scope: Option<&OpeningScope>,
    ) -> Result<Option<Arc<Mutex<dyn Connection>>>, ConnectionOpenError> {
        if options.max_attempts == 0
            || options
                .timeout
                .is_some_and(|limit| limit.is_zero() || Instant::now().checked_add(limit).is_none())
        {
            return Err(ConnectionOpenError::new(
                ConnectionFailureKind::Permanent,
                "invalid initial connection limits",
            ));
        }
        let factory = self.connection_factory().map_err(|message| {
            ConnectionOpenError::new(ConnectionFailureKind::Permanent, message)
        })?;
        for attempt in 1..=options.max_attempts {
            let lifecycle =
                until_admission(scope, options.deadline, self.lock_connection_lifecycle(key))
                    .await?;
            let cached = self.get(key);
            let existing = match cached {
                Some(connection) => {
                    let guard =
                        until_admission(scope, options.deadline, connection.lock_owned()).await?;
                    if guard.is_alive() {
                        let mut slot = options
                            .metadata
                            .lock()
                            .expect("connection metadata lock poisoned");
                        let metadata = slot.as_mut().expect("initialized connection metadata");
                        metadata.cache_reused = true;
                        metadata.outcome = ConnectionOutcome::CacheReused;
                        metadata.recovered = metadata.last_failure.is_some();
                        return Ok(Some(tokio::sync::OwnedMutexGuard::mutex(&guard).clone()));
                    }
                    Some(guard)
                }
                None => None,
            };
            let started = Instant::now();
            if options.deadline.is_some_and(|deadline| started >= deadline) {
                return Err(deadline_error());
            }
            // Keep a cached instance reachable until we have committed to opening
            // under this lifecycle guard. Deadline expiry while waiting owns no cleanup.
            if existing.is_some() {
                self.connections_map.remove(key);
            }
            let attempt_cutoff = options.timeout.and_then(|limit| started.checked_add(limit));
            options
                .metadata
                .lock()
                .expect("connection metadata lock poisoned")
                .as_mut()
                .expect("initialized connection metadata")
                .attempts += 1;
            let cutoff = match (options.deadline, attempt_cutoff) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let OpeningWorker {
                mut opened,
                accept,
                close,
            } = spawn_opening(
                factory.clone(),
                key.clone(),
                params.clone(),
                lifecycle,
                existing,
                self.counters.clone(),
                scope.map(|scope| (scope.clone(), options.cleanup.clone())),
            )?;
            let outcome = until_admission(scope, cutoff, &mut opened).await;
            let mut error = match outcome {
                Ok(Ok(Ok(connection)))
                    if options
                        .deadline
                        .is_none_or(|deadline| Instant::now() < deadline) =>
                {
                    self.connections_map.insert(key.clone(), connection.clone());
                    if accept.send(()).is_err() {
                        self.connections_map.remove(key);
                        let mut error =
                            ConnectionOpenError::from("opening worker ended before acceptance");
                        error.local_termination_confirmed = false;
                        return Err(error);
                    }
                    let mut slot = options
                        .metadata
                        .lock()
                        .expect("connection metadata lock poisoned");
                    let metadata = slot.as_mut().expect("initialized connection metadata");
                    metadata.outcome = ConnectionOutcome::Opened;
                    metadata.recovered = metadata.last_failure.is_some();
                    return Ok(Some(connection));
                }
                Ok(Ok(Err(error))) => error,
                Err(error) if scope.is_some_and(|scope| scope.check().is_err()) => error,
                Ok(Err(_)) => ConnectionOpenError::from("connection opening worker failed"),
                _ => {
                    if options
                        .deadline
                        .is_some_and(|deadline| Instant::now() >= deadline)
                    {
                        deadline_error()
                    } else {
                        let mut error = ConnectionOpenError::new(
                            ConnectionFailureKind::Transient,
                            "connection attempt timed out",
                        );
                        error.attempt_timeout = true;
                        error
                    }
                }
            };
            drop(accept);
            close.request();
            let cleanup_started = Instant::now();
            let cleanup_observation =
                tokio::time::timeout(options.cleanup.remaining(), close.wait())
                    .await
                    .unwrap_or_else(|_| close.snapshot());
            let close_observed = cleanup_observation.close_returned;
            error.local_termination_confirmed = cleanup_observation.local_termination_confirmed();
            error.cleanup_error = cleanup_observation.error.clone();
            error.cleanup_close = Some(Box::new(cleanup_observation.clone()));
            options.cleanup.record(cleanup_started.elapsed());
            error.cleanup_elapsed = options.cleanup.elapsed();
            error.attempts = attempt;
            if options
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                error.task_deadline_expired = true;
            }
            {
                let mut slot = options
                    .metadata
                    .lock()
                    .expect("connection metadata lock poisoned");
                let metadata = slot.as_mut().expect("initialized connection metadata");
                metadata.last_failure = Some(ConnectionFailureMetadata {
                    kind: error.kind(),
                    message: error.message().to_owned(),
                });
                if error.attempt_timeout {
                    metadata
                        .timeout
                        .get_or_insert_with(Default::default)
                        .attempt_timeouts += 1;
                }
                if error.task_deadline_expired {
                    metadata
                        .timeout
                        .get_or_insert_with(Default::default)
                        .task_deadline_expired = true;
                }
                metadata.cleanup = Some(ConnectionCleanupMetadata {
                    grace_seconds: options.cleanup.limit().as_secs_f64(),
                    elapsed_seconds: options.cleanup.elapsed().as_secs_f64(),
                    local_termination_confirmed: error.local_termination_confirmed,
                    connection_close_observed: close_observed,
                    close: Some(cleanup_observation),
                    external_state_known: false,
                });
            }
            if !error.local_termination_confirmed
                || error.task_deadline_expired
                || error.kind != ConnectionFailureKind::Transient
                || attempt == options.max_attempts
            {
                return Err(error);
            }
        }
        unreachable!("positive attempt limit validated above")
    }
}
