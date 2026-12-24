//! Pool-owned close execution independent of invocation runtime teardown.

use super::*;

/// One executor per pool, prepared before managed opening so drop cleanup does
/// not need to construct an executor. Explicit low-level retirement can also prepare it.
/// Async usage waits do not occupy backend worker slots. Queued close callbacks
/// are bounded to sixteen concurrent workers instead of one thread per instance.
#[derive(Debug)]
pub(super) struct RetirementExecutor(Option<tokio::runtime::Runtime>);

impl RetirementExecutor {
    fn new() -> Result<Self, String> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(16)
            .thread_name("genja-connection-cleanup")
            .enable_all()
            .build()
            .map(|runtime| Self(Some(runtime)))
            .map_err(|error| error.to_string())
    }

    fn handle(&self) -> &tokio::runtime::Handle {
        self.0.as_ref().expect("cleanup executor is live").handle()
    }
}

impl Drop for RetirementExecutor {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            // The last pool reference can be released by its own cleanup job.
            // Never join that executor from one of its workers or a caller runtime.
            runtime.shutdown_background();
        }
    }
}

impl ManagedConnectionPool {
    pub(super) fn retirement_handle(&self) -> Result<tokio::runtime::Handle, String> {
        let executor = self
            .0
            .retirement_executor
            .get_or_init(RetirementExecutor::new);
        executor
            .as_ref()
            .map(|executor| executor.handle().clone())
            .map_err(Clone::clone)
    }

    pub(super) fn dispatch_retirement(&self, entry: Arc<Entry>, close: ConnectionCloseHandle) {
        let executor = match self.retirement_handle() {
            Ok(executor) => executor,
            Err(error) => {
                close.unconfirmed(format!(
                    "could not start connection cleanup executor: {error}"
                ));
                return;
            }
        };
        let pool = self.clone();
        let worker = executor.clone();
        executor.spawn(async move {
            entry.wait_unused().await;
            close.set_deferred_active_use(false);
            let backend_entry = entry.clone();
            let backend_pool = pool.clone();
            let outcome = worker
                .spawn_blocking(move || {
                    let _context = backend_entry
                        .runtime
                        .as_ref()
                        .map(|runtime| runtime.enter());
                    backend_pool
                        .0
                        .backend
                        .close_connection_if_current(&backend_entry.key, &backend_entry.connection)
                })
                .await;
            if matches!(outcome, Ok(Ok(true))) {
                pool.0
                    .entries
                    .remove_if(&entry.key, |_, current| Arc::ptr_eq(current, &entry));
            }
            match outcome {
                Ok(Ok(true)) => close.complete(Ok(())),
                Ok(Err(error)) => close.complete(Err(error)),
                Ok(Ok(false)) => {
                    close.unconfirmed("expected connection instance was absent during retirement")
                }
                Err(_) => close.unconfirmed(
                    "connection retirement worker panicked; local cleanup is unconfirmed",
                ),
            }
            pool.0.shutdown_changed.notify_waiters();
        });
    }
}
