//! One tokio runtime for the app's network work, and the hand-over from
//! NSH's executor to it.
//!
//! iroh spawns its tasks on the tokio runtime it is used in, so every call
//! that touches an endpoint runs on [`runtime`]. The NSH side only awaits a
//! oneshot receiver, which works on any executor.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::Runtime;
use tokio::sync::oneshot;

/// The app's network runtime, started on first use and kept for the life
/// of the process.
pub(crate) fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fuji-link")
            .enable_all()
            .build()
            .expect("the network runtime starts")
    })
}

/// Runs `work` on the network runtime and resolves with its result, from
/// whatever executor awaits it.
pub(crate) async fn run<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: Future<Output = Result<T, String>> + Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    runtime().spawn(async move {
        let _ = tx.send(work.await);
    });
    rx.await
        .map_err(|_| "The network task stopped before it finished.".to_string())?
}

/// Runs blocking `work` (decoding an image) on the runtime's blocking
/// threads, off the engine thread.
pub(crate) async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    runtime().spawn_blocking(move || {
        let _ = tx.send(work());
    });
    rx.await
        .map_err(|_| "The task stopped before it finished.".to_string())?
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    // pollster is not tokio: this is how NSH's executor awaits the bridge.
    #[test]
    fn runs_tokio_work_from_another_executor() {
        let v = pollster::block_on(run(async {
            // Needs a tokio context: it panics outside one.
            tokio::time::sleep(Duration::from_millis(5)).await;
            Ok::<_, String>(tokio::runtime::Handle::current().metrics().num_workers())
        }))
        .unwrap();
        assert_eq!(v, 2);
    }

    #[test]
    fn errors_and_blocking_work_come_back() {
        let e = pollster::block_on(run(async { Err::<(), _>("no".to_string()) }));
        assert_eq!(e, Err("no".to_string()));
        let v = pollster::block_on(run_blocking(|| Ok::<_, String>(6 * 7))).unwrap();
        assert_eq!(v, 42);
    }

    #[test]
    fn a_panic_rejects_instead_of_hanging() {
        let e = pollster::block_on(run(async {
            if true {
                panic!("boom");
            }
            Ok::<(), String>(())
        }));
        assert!(e.unwrap_err().contains("stopped"));
    }
}
