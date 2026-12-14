//! Helper functions and macros that allow for easier testing of crates that use `tracing`.
//!
//! The focus is on testing the logging, not on debugging the tests. That's why the
//! library ensures that the logs do not depend on external state. For example, the
//! `RUST_LOG` env variable is not used for log filtering.
//!
//! Similar crates:
//!
//! - [test-log](https://crates.io/crates/test-log): Initialize loggers before
//!   running tests
//! - [tracing-fluent-assertions](https://crates.io/crates/tracing-fluent-assertions):
//!   More powerful assertions that also allow analyzing spans
//!
//! ## Usage
//!
//! This crate should mainly be used through the
//! [`#[traced_test]`](attr.traced_test.html) macro.
//!
//! First, add a dependency on `tracing-test` in `Cargo.toml`:
//!
//! ```toml
//! tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
//! tracing = "0.1"
//! tracing-test = "0.2"
//! ```
//!
//! Then, annotate your test function with the `#[traced_test]` macro.
//!
//! ```rust
//! use tracing::{info, warn};
//! use tracing_test::traced_test;
//!
//! #[tokio::test]
//! #[traced_test]
//! async fn test_logs_are_captured() {
//!     // Local log
//!     info!("This is being logged on the info level");
//!
//!     // Log from a spawned task. Note that `#[tokio::test]` uses the
//!     // current-thread runtime by default, so this future is polled on the
//!     // same thread and the span is still entered. See "Limitations" below:
//!     // on a multi-thread runtime the span does NOT propagate.
//!     tokio::spawn(async {
//!         warn!("This is being logged on the warn level from a spawned task");
//!     })
//!     .await
//!     .unwrap();
//!
//!     // Ensure that certain strings are or aren't logged
//!     assert!(logs_contain("logged on the info level"));
//!     assert!(logs_contain("logged on the warn level"));
//!     assert!(!logs_contain("logged on the error level"));
//!
//!     // Ensure that the string `logged` is logged exactly twice
//!     logs_assert(|lines: &[&str]| {
//!         match lines.iter().filter(|line| line.contains("logged")).count() {
//!             2 => Ok(()),
//!             n => Err(format!("Expected two matching logs, but found {}", n)),
//!         }
//!     });
//! }
//! ```
//!
//! ## Limitations: logs from other threads have no span prefix
//!
//! The injected span is entered with [`Span::enter`], which is **thread-local**:
//! the span is entered only on the thread that runs the test body. A future that
//! is polled on a *different* thread therefore logs **without** the `{test_name}:`
//! prefix, and `logs_contain` (which filters on that prefix) will not see it —
//! even though the event did reach the buffer.
//!
//! This matters as soon as you switch to a multi-thread runtime:
//!
//! ```rust
//! # use tracing::warn;
//! # use tracing_test::traced_test;
//! #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
//! #[traced_test]
//! async fn spawned_task_loses_the_span() {
//!     tokio::spawn(async { warn!("from another thread"); }).await.unwrap();
//!     // Fails: the log line has no `<test name>:` prefix.
//!     assert!(!logs_contain("from another thread"));
//! }
//! ```
//!
//! If you need those logs, give the task its own span with
//! [`Instrument`](tracing::Instrument). The log line then carries
//! `{test_name}:{your_span}:`, so the prefix filter still matches:
//!
//! ```rust
//! # use tracing::{warn, Instrument};
//! # use tracing_test::traced_test;
//! #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
//! #[traced_test]
//! async fn instrument_the_task() {
//!     let span = tracing::info_span!("task");
//!     tokio::spawn(async { warn!("from another thread"); }.instrument(span))
//!         .await
//!         .unwrap();
//!     assert!(logs_contain("from another thread"));
//! }
//! ```
//!
//! The same applies to plain `std::thread::spawn`: enter the span inside the
//! thread, or instrument it.
//!
//! ## Limitations: only the first line of a multi-line message carries the prefix
//!
//! A message containing `\n` is written as several lines, but the subscriber
//! emits the span prefix only once, at the start of the event:
//!
//! ```text
//! 2026-01-01T00:00:00Z  WARN my_test: my_crate: first line
//! second line
//! ```
//!
//! The continuation lines have no span prefix, so `logs_contain` cannot
//! attribute them to any test and will not find them:
//!
//! ```rust
//! # use tracing::warn;
//! # use tracing_test::traced_test;
//! #[traced_test]
//! fn multi_line_message() {
//!     warn!("first line\nSECOND_LINE");
//!     assert!(logs_contain("first line"));
//!     // Fails: the continuation line carries no span prefix.
//!     assert!(!logs_contain("SECOND_LINE"));
//! }
//! multi_line_message();
//! ```
//!
//! Assert on the first line, or log the details as separate events (or
//! structured fields) instead of embedding newlines in one message.
//!
//! Done! You can write assertions using one of two injected functions:
//!
//! - `logs_contain(&str) -> bool`: Use this within an `assert!` call to ensure
//!   that a certain string is (or isn't) logged anywhere in the logs.
//! - `logs_assert(f: impl Fn(&[&str]) -> Result<(), String>)`:  Run a function
//!   against the log lines. If the function returns an `Err`, panic. This can
//!   be used to run arbitrary assertion logic against the logs.
//!
//! Logs are written to stdout, so they are captured by the cargo test runner
//! by default, but printed if the test fails.
//!
//! Of course, you can also annotate regular non-async tests:
//!
//! ```rust
//! use tracing::info;
//! use tracing_test::traced_test;
//!
//! #[traced_test]
//! fn plain_old_test() {
//!     assert!(!logs_contain("Logging from a non-async test"));
//!     info!("Logging from a non-async test");
//!     assert!(logs_contain("Logging from a non-async test"));
//!     assert!(!logs_contain("This was never logged"));
//! }
//! plain_old_test();
//! ```
//!
//! ## Rationale / Why You Need This
//!
//! Tracing allows you to set a default subscriber within a scope:
//!
//! ```rust
//! # let subscriber = tracing::Dispatch::new(tracing_subscriber::FmtSubscriber::new());
//! # let req = 123;
//! # fn get_response(fake_req: u8) {}
//! let response = tracing::dispatcher::with_default(&subscriber, || get_response(req));
//! ```
//!
//! This works fine, as long as no threads are involved. As soon as you use a
//! multi-threaded test runtime (e.g. the `#[tokio::test]` with the
//! `rt-multi-thread` feature) and spawn tasks, the tracing logs in those tasks
//! will not be captured by the subscriber.
//!
//! The macro provided in this crate registers a global default subscriber instead.
//! This subscriber contains a writer which logs into a global static in-memory buffer.
//!
//! At the beginning of every test, the macro injects span opening code. The span
//! uses the name of the test function (unless it's already taken, then a counter
//! is appended). This means that the logs from a test are prefixed with the test
//! name, which helps when debugging.
//!
//! Finally, a function called `logs_contain(value: &str)` is injected into every
//! annotated test. It keeps only the lines whose span chain contains the test's
//! name as a whole component, then searches the value in those lines. This can be
//! used to assert that a message was logged during a test.
//!
//! The name must be a span in the line's prefix, not a substring of the message:
//! a test that logs the text `victim: ...` cannot satisfy `victim`'s assertions.
//!
//! ## Per-crate Filtering
//!
//! By default, `tracing-test` sets an env filter that filters out all logs
//! except the ones from your crate (equivalent to
//! `RUST_LOG=<your_crate>=trace`). If you need to capture logs from other crates
//! as well, you can turn off this log filtering globally by enabling the
//! `no-env-filter` Cargo feature:
//!
//! ```toml
//! tracing-test = { version = "0.2", features = ["no-env-filter"] }
//! ```
//!
//! Note that this will result in _all_ logs from _all_ your dependencies being
//! captured! This means that the `logs_contain` function may become less
//! useful, and you might need to use `logs_assert` instead, with your own
//! custom filtering logic.
//!
//! **Note:** Rust "integration tests" (in the `tests/` directory) are each
//! built into a separate crate from the crate they test. As a result,
//! integration tests must use `no-env-filter` to capture and observe logs.

pub mod internal;
mod subscriber;

pub use tracing_test_macro::traced_test;
