//! Internal functionality used by the [`#[traced_test]`](attr.traced_test.html) macro.
//!
//! These functions should usually not be accessed from user code. The stability of these functions
//! is not guaranteed, the API may change even in patch releases.
use std::cell::Cell;
use std::sync::{Mutex, Once, OnceLock};

pub use crate::subscriber::{get_subscriber, MockWriter};

/// Static variable to ensure that logging is only initialized once.
pub static INITIALIZED: Once = Once::new();

/// The global log output buffer used in tests.
#[doc(hidden)]
pub fn global_buf() -> &'static Mutex<Vec<u8>> {
    static GLOBAL_BUF: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();
    GLOBAL_BUF.get_or_init(|| Mutex::new(vec![]))
}

thread_local! {
    /// Byte offset in [`global_buf`] where the current test started, written by [`mark_start`].
    ///
    /// The default `0` means "scan everything" — the pre-fix behaviour — which keeps direct
    /// (non-macro) callers working.
    static TEST_START: Cell<usize> = const { Cell::new(0) };
}

/// Record the current test's start offset in [`global_buf`] so later assertions scan only the
/// new part.
///
/// Called once at the beginning of the test body by `#[traced_test]`. Only the **current thread**
/// is affected: assertions run on the test thread, so thread-local state is sufficient and cannot
/// interfere with other tests running in parallel.
///
/// Why it exists: the buffer is process-global and append-only, so an assertion that scans all of
/// it costs time proportional to *every log emitted by every test so far*. A test binary is
/// therefore O(n²) (issue #59: 1 MB of history turned 200 assertions from 56µs into 419ms, about
/// 7400x). Scanning the delta bounds it by this test's own output instead.
#[doc(hidden)]
pub fn mark_start() {
    let start = global_buf().lock().unwrap().len();
    TEST_START.with(|cell| cell.set(start));
}

/// Start offset recorded on the current thread; `0` if [`mark_start`] was never called.
#[doc(hidden)]
pub fn current_start() -> usize {
    TEST_START.with(Cell::get)
}

/// Return whether the logs with the specified scope contain the specified value.
///
/// This function should usually not be used directly, instead use the `logs_contain(val: &str)`
/// function injected by the [`#[traced_test]`](attr.traced_test.html) macro.
///
/// Only the part written after [`mark_start`] is scanned.
pub fn logs_with_scope_contain(scope: &str, val: &str) -> bool {
    logs_with_scope_contain_from(scope, val, current_start())
}

/// [`logs_with_scope_contain`] with an explicit start offset: only the buffer after `start` is
/// scanned.
pub fn logs_with_scope_contain_from(scope: &str, val: &str, start: usize) -> bool {
    let buf = global_buf().lock().unwrap();
    let from = start.min(buf.len());
    let logs = String::from_utf8_lossy(&buf[from..]);
    let needle = format!(" {}:", scope);
    logs.split('\n')
        .any(|line| line.contains(&needle) && line.contains(val))
}

/// Run a function against a slice of logs for the specified scope and return
/// its result.
///
/// This function should usually not be used directly, instead use the
/// `logs_assert(F) where F: Fn(&[&str]) -> Result<(), String>` function
/// injected by the [`#[traced_test]`](attr.traced_test.html) macro.
///
/// Only the lines after [`mark_start`] that belong to this scope are passed to `f`.
pub fn logs_assert<F>(scope: &str, f: F) -> std::result::Result<(), String>
where
    F: Fn(&[&str]) -> std::result::Result<(), String>,
{
    logs_assert_from(scope, current_start(), f)
}

/// [`logs_assert`] with an explicit start offset: only lines after `start` that belong to this
/// scope are passed to `f`.
pub fn logs_assert_from<F>(scope: &str, start: usize, f: F) -> std::result::Result<(), String>
where
    F: Fn(&[&str]) -> std::result::Result<(), String>,
{
    let buf = global_buf().lock().unwrap();
    let from = start.min(buf.len());
    let logs = String::from_utf8_lossy(&buf[from..]);
    let needle = format!(" {}:", scope);
    let filtered: Vec<&str> = logs.lines().filter(|line| line.contains(&needle)).collect();
    f(&filtered)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Append one raw log line straight to the global buffer, simulating a log left behind by a
    /// test that already ran.
    fn write_raw(line: &str) {
        let mut buf = global_buf().lock().unwrap();
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
    }

    /// issue #59: lines written before the start offset must not take part in assertions.
    ///
    /// Mutation check: turn `mark_start` into a no-op and `current_start()` stays `0`, so the
    /// first assertion matches the historical line and fails — exactly the behaviour this guards.
    #[test]
    fn only_scans_logs_after_start() {
        write_raw("2026-01-01T00:00:00Z  WARN scope_x: history entry HISTORY_MARKER");

        mark_start();

        // Nothing has been written since the start offset, so the historical line must be invisible.
        assert!(
            !logs_with_scope_contain("scope_x", "HISTORY_MARKER"),
            "scanned a log from before mark_start (the root cause of issue #59)"
        );

        // Control group: write one line after the start offset; it must be visible, proving the
        // assertion above is not vacuously true.
        write_raw("2026-01-01T00:00:01Z  WARN scope_x: current entry LIVE_MARKER");
        assert!(logs_with_scope_contain("scope_x", "LIVE_MARKER"));
    }

    /// `logs_assert` likewise only receives lines after the start offset.
    #[test]
    fn logs_assert_only_receives_lines_after_start() {
        write_raw("2026-01-01T00:00:00Z  WARN scope_y: HISTORY_ONLY");
        mark_start();
        write_raw("2026-01-01T00:00:02Z  WARN scope_y: LIVE_ONLY");

        logs_assert("scope_y", |lines: &[&str]| {
            if lines.iter().any(|l| l.contains("HISTORY_ONLY")) {
                return Err(format!("received a historical line: {:?}", lines));
            }
            if !lines.iter().any(|l| l.contains("LIVE_ONLY")) {
                return Err(format!("did not receive the current line: {:?}", lines));
            }
            Ok(())
        })
        .expect("logs_assert should only see lines after the start offset");
    }

    /// Without `mark_start` (direct use, no macro) the offset is `0`, i.e. "scan everything" —
    /// the pre-fix behaviour, kept for backward compatibility. This test pins that semantic so
    /// nobody turns it into "scan nothing".
    #[test]
    fn scans_everything_when_start_was_not_marked() {
        write_raw("2026-01-01T00:00:00Z  WARN scope_z: UNMARKED_MARKER");
        assert_eq!(
            current_start(),
            0,
            "this thread must not inherit a start offset set by another test"
        );
        assert!(logs_with_scope_contain("scope_z", "UNMARKED_MARKER"));
    }
}
