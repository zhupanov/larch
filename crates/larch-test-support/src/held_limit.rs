use std::{
    future::Future,
    thread,
    time::{Duration, Instant},
};

/// How long a fake may take to come up before the test fails.
const UP_WITHIN: Duration = Duration::from_secs(60);

/// Run `call`, whose time limit is `limit`, and let the limit pass only once
/// `up` says that the fake process it started is up.
///
/// A real limit starts with the fake and can end before the fake has done
/// anything, so that a test of what the limit kills has nothing to look at.
/// Here the runtime's clock stands still until the fake is up, and then moves
/// past the limit at once. From there on it runs in real time.
///
/// When the fake never comes up, the limit passes all the same, so that the
/// call ends what it started before the test fails.
///
/// # Panics
/// Panics when the fake is not up within a minute, or when the runtime cannot
/// be built.
pub fn run_to_limit<F: Future>(
    limit: Duration,
    up: impl Fn() -> bool + Send + 'static,
    call: F,
) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("paused runtime");
    runtime.block_on(async {
        // A paused clock moves by itself while the runtime is idle, except
        // while a blocking task runs.
        let watch = tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            loop {
                if up() {
                    return true;
                }
                if started.elapsed() >= UP_WITHIN {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        let pass = async {
            let came_up = watch.await;
            tokio::time::advance(limit).await;
            tokio::time::resume();
            came_up
        };
        let (output, came_up) = tokio::join!(call, pass);
        assert!(came_up.expect("watch"), "the fake never came up");
        output
    })
}
