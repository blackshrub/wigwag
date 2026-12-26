//! Runs what the WhatsApp library does for one number, so that a fault in there stays with that number.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use whatsapp_rust::TokioRuntime;
use whatsapp_rust::wacore::runtime::{AbortHandle, Runtime};

use crate::guard;

type Task<T = ()> = Pin<Box<dyn Future<Output = T> + Send>>;

pub(super) struct Careful {
    /// Told about every fault. The connection may have lost the part that reads or the part that answers.
    pub broken: Arc<dyn Fn() + Send + Sync>,
}

impl Careful {
    fn kept(&self, task: Task) -> Task {
        let broken = self.broken.clone();
        Box::pin(async move {
            if guard::task(task).await.is_err() {
                broken();
            }
        })
    }
}

impl Runtime for Careful {
    fn spawn(&self, task: Task) -> AbortHandle {
        TokioRuntime.spawn(self.kept(task))
    }

    fn spawn_detached(&self, task: Task) {
        TokioRuntime.spawn_detached(self.kept(task));
    }

    fn sleep(&self, time: Duration) -> Task {
        TokioRuntime.sleep(time)
    }

    fn spawn_blocking(&self, f: Box<dyn FnOnce() + Send + 'static>) -> Task {
        let broken = self.broken.clone();
        TokioRuntime.spawn_blocking(Box::new(move || {
            if guard::work(f).is_err() {
                broken();
            }
        }))
    }

    fn yield_now(&self) -> Option<Task> {
        TokioRuntime.yield_now()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[tokio::test]
    async fn a_fault_in_the_library_is_told_and_goes_no_further() {
        let told = Arc::new(AtomicU32::new(0));
        let count = told.clone();
        let broken = Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let run = Careful { broken };
        run.spawn_blocking(Box::new(|| panic!("a file"))).await;
        run.spawn_detached(Box::pin(async { panic!("a message") }));
        let (tx, rx) = tokio::sync::oneshot::channel();
        run.spawn(Box::pin(async { tx.send(7).unwrap() })).detach();
        assert_eq!(rx.await, Ok(7));
        while told.load(Ordering::Relaxed) < 2 {
            run.sleep(Duration::from_millis(1)).await;
        }
    }
}
