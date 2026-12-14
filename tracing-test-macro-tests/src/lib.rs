//! This crate is only here to test the `tracing-test-macro` crate (because proc macros cannot be
//! tested from within the crate itself).

#[cfg(test)]
mod tests {
    use tracing::{info, warn};
    use tracing_test::traced_test;

    #[tokio::test]
    #[traced_test]
    async fn test_logs_are_captured() {
        // Local log
        info!("This is being logged on the info level");

        info!("CountMe");
        // Log from a spawned task (which runs in a separate thread)
        tokio::spawn(async {
            warn!("This is being logged on the warn level from a spawned task");
            info!("CountMe");
        })
        .await
        .unwrap();

        // Ensure that `logs_contain` works as intended
        assert!(logs_contain("logged on the info level"));
        assert!(logs_contain("logged on the warn level"));
        assert!(!logs_contain("logged on the error level"));

        // Ensure that `logs_assert` works as intended (with a closure)
        logs_assert(|lines: &[&str]| {
            match lines.iter().filter(|line| line.contains("CountMe")).count() {
                2 => Ok(()),
                n => Err(format!("Count should be 2, but was {}", n)),
            }
        });

        // Ensure that `logs_assert` works as intended (with a function)
        fn assert_fn(lines: &[&str]) -> Result<(), String> {
            match lines.iter().filter(|line| line.contains("CountMe")).count() {
                2 => Ok(()),
                n => Err(format!("Count should be 2, but was {}", n)),
            }
        }
        logs_assert(assert_fn);
    }

    #[traced_test]
    #[test]
    fn annotate_sync_test() {
        assert!(!logs_contain("Logging from a non-async test"));
        info!("Logging from a non-async test");
        assert!(logs_contain("Logging from a non-async test"));
        assert!(!logs_contain("This was never logged"));
    }

    #[traced_test]
    #[test]
    fn no_log_from_other_test1() {
        info!("log count");
        logs_assert(|lines: &[&str]| {
            match lines
                .iter()
                .filter(|line| line.contains("log count"))
                .count()
            {
                1 => Ok(()),
                n => Err(format!("Count should be 1, but was {}", n)),
            }
        });
    }

    #[traced_test]
    #[test]
    fn no_log_from_other_test2() {
        info!("log count");
        logs_assert(|lines: &[&str]| {
            match lines
                .iter()
                .filter(|line| line.contains("log count"))
                .count()
            {
                1 => Ok(()),
                n => Err(format!("Count should be 1, but was {}", n)),
            }
        });
    }

    /// A `tokio::spawn`ed task on **another thread** does not carry the scope prefix. That is a
    /// `tracing` semantic, not a defect in this crate. It is pinned as a test because the upstream
    /// docs once claimed spawned tasks are captured too — true for the default `#[tokio::test]`
    /// (current-thread runtime), but the same assertion silently becomes a false negative as soon
    /// as a user switches to `multi_thread` after reading the old "runs in a separate thread" note.
    ///
    /// This asserts the **real** semantic: under `multi_thread` the spawned log has no scope
    /// prefix, so `logs_contain` cannot see it; capturing it requires `.instrument(span)`.
    /// If this crate ever implements cross-thread propagation this test turns red — then update
    /// the docs and the test, not the other way round.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[traced_test]
    async fn spawned_task_on_another_thread_is_not_captured() {
        const MARKER: &str = "marker-from-another-thread";

        tokio::spawn(async {
            warn!("{}", MARKER);
        })
        .await
        .unwrap();

        assert!(
            !logs_contain(MARKER),
            "a cross-thread spawned log must not carry the scope prefix; if this goes green the \
             propagation semantic changed and the docs need updating"
        );

        // Control group: a log written on this thread must be captured, proving the assertion
        // above is not "captures nothing at all".
        info!("marker-from-this-thread");
        assert!(logs_contain("marker-from-this-thread"));
    }

    /// `.instrument(span)` on the task restores the scope — this is what the docs recommend.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[traced_test]
    async fn instrumented_spawned_task_is_captured() {
        use tracing::Instrument;

        const MARKER: &str = "marker-from-instrumented-task";
        let span = tracing::info_span!("child_span");

        tokio::spawn(
            async {
                warn!("{}", MARKER);
            }
            .instrument(span),
        )
        .await
        .unwrap();

        // The line carries `<test>:child_span:` and `logs_contain` filters on `<test>:`, so it is
        // visible.
        assert!(
            logs_contain(MARKER),
            "an instrumented task must be captured; a failure here means the documented recipe \
             stopped working"
        );
    }
}
