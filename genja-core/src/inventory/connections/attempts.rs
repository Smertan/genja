//! Initial opening policy and exclusive ownership of interrupted attempts.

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

/// The worker owns the lifecycle guard until it receives acceptance or finishes
/// closure. Dropping the caller's acceptance sender requests cleanup; the worker
/// never mutates a cache slot, so late completion cannot evict a newer instance.
struct OpeningWorker {
    opened: oneshot::Receiver<Opened>,
    accept: std::sync::mpsc::Sender<()>,
    finished: oneshot::Receiver<()>,
}

fn spawn_opening(
    factory: Arc<ConnectionFactory>,
    key: ConnectionKey,
    params: ResolvedConnectionParams,
    lifecycle: OwnedMutexGuard<()>,
    existing: Option<tokio::sync::OwnedMutexGuard<dyn Connection>>,
    counters: Arc<DashMap<String, ConnectionCounters>>,
) -> Result<OpeningWorker, ConnectionOpenError> {
    let (opened_tx, opened) = oneshot::channel();
    let (accept, accepted) = std::sync::mpsc::channel();
    let (finished_tx, finished) = oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("genja-connection-open".into())
        .spawn(move || {
            let _runtime_context = runtime.enter();
            // Catch panics only to keep cleanup ownership. A panic is never evidence
            // of successful termination/closure: no completion acknowledgement is sent.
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
                    let _ = finished_tx.send(());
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
                if !(successful && sent && accepted.recv().is_ok()) {
                    guard.close();
                    counters
                        .entry(key.plugin_name.clone())
                        .or_default()
                        .close_calls += 1;
                }
                drop(guard);
                let _ = finished_tx.send(());
            }));
            if completed.is_err() {
                // A panicking backend cannot confirm cleanup. Keep this key fenced
                // even if another invocation was already waiting for its lifecycle lock.
                std::mem::forget(lifecycle);
            }
        })
        .map_err(|error| ConnectionOpenError::from(error.to_string()))?;
    Ok(OpeningWorker {
        opened,
        accept,
        finished,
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
            let lifecycle = until(options.deadline, self.lock_connection_lifecycle(key)).await?;
            let cached = self.get(key);
            let existing = match cached {
                Some(connection) => {
                    let guard = until(options.deadline, connection.lock_owned()).await?;
                    if guard.is_alive() {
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
            let cutoff = match (options.deadline, attempt_cutoff) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let OpeningWorker {
                mut opened,
                accept,
                finished,
            } = spawn_opening(
                factory.clone(),
                key.clone(),
                params.clone(),
                lifecycle,
                existing,
                self.counters.clone(),
            )?;
            let outcome = until(cutoff, &mut opened).await;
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
                    return Ok(Some(connection));
                }
                Ok(Ok(Err(error))) => error,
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
            let cleanup_started = Instant::now();
            error.local_termination_confirmed =
                tokio::time::timeout(options.cleanup.remaining(), finished)
                    .await
                    .is_ok_and(|result| result.is_ok());
            options.cleanup.record(cleanup_started.elapsed());
            error.cleanup_elapsed = options.cleanup.elapsed();
            error.attempts = attempt;
            if options
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                error.task_deadline_expired = true;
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
