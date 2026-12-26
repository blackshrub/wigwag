//! Keeps a fault where it happens. One broken message, file or request may not stop the numbers beside it.

use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::Poll;
use std::time::Duration;

/// Something in here panicked. Where it was is in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("A fault in Wigwag stopped this piece of work. The log says where.")
    }
}

impl std::error::Error for Broken {}

/// How many faults there were since the start.
pub static FAULTS: AtomicU64 = AtomicU64::new(0);

/// Called once, when the program starts. Tests leave it out and see their panics as usual.
pub fn watch() {
    std::panic::set_hook(Box::new(|info| {
        FAULTS.fetch_add(1, Ordering::Relaxed);
        // Never the words of the panic: they can quote the message somebody wrote.
        let at = info.location().map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        tracing::error!(at, "a fault in Wigwag. Please report this place: https://github.com/blackshrub/wigwag/issues");
    }));
}

pub fn work<T>(f: impl FnOnce() -> T) -> Result<T, Broken> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| Broken)
}

pub async fn task<F: Future>(f: F) -> Result<F::Output, Broken> {
    let mut f = pin!(f);
    poll_fn(|cx| match work(|| f.as_mut().poll(cx)) {
        Ok(poll) => poll.map(Ok),
        Err(broken) => Poll::Ready(Err(broken)),
    })
    .await
}

/// For a clock or a queue that has to run as long as the program. After a fault it starts again.
pub fn lasting<S, F>(on: S, run: impl Fn(S) -> F + Send + 'static)
where
    S: Clone + Send + 'static,
    F: Future<Output = ()> + Send,
{
    tokio::spawn(async move {
        while task(run(on.clone())).await.is_err() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test]
    async fn a_fault_comes_back_as_an_answer() {
        assert_eq!(task(async { 1 }).await, Ok(1));
        let broken = task(async {
            tokio::task::yield_now().await;
            panic!("in the middle")
        });
        assert_eq!(broken.await, Err::<(), _>(Broken));
    }

    #[tokio::test]
    async fn a_clock_goes_on_after_a_fault() {
        let turns = Arc::new(AtomicU64::new(0));
        lasting(turns.clone(), async |turns| {
            assert!(turns.fetch_add(1, Ordering::Relaxed) > 1, "the first two turns break");
        });
        while turns.load(Ordering::Relaxed) < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Runs this test again as a program of its own, because the hook belongs to a whole program.
    #[test]
    fn the_log_names_the_place_of_a_fault_and_not_what_was_written() {
        const AGAIN: &str = "WIGWAG_TEST_FAULT";
        if std::env::var_os(AGAIN).is_some() {
            tracing_subscriber::fmt().with_writer(std::io::stderr).init();
            watch();
            assert_eq!(work(|| panic!("could not read {:?}", "my secret")), Err::<(), _>(Broken));
            assert_eq!(FAULTS.load(Ordering::Relaxed), 1);
            return;
        }
        let name = "guard::tests::the_log_names_the_place_of_a_fault_and_not_what_was_written";
        let mut again = std::process::Command::new(std::env::current_exe().unwrap());
        let ran = again.args([name, "--exact", "--nocapture"]).env(AGAIN, "1").output().unwrap();
        let told = String::from_utf8(ran.stderr).unwrap();
        assert!(ran.status.success() && told.contains("src/guard.rs:") && !told.contains("my secret"), "{told}");
    }
}
