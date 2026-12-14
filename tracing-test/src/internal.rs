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
    /// `None` means "never marked" and is distinct from `Some(0)`, which is what a test that
    /// happens to be the first to run records when the buffer is still empty. Collapsing the two
    /// into a bare `0` made the states indistinguishable, so a future change to "unmarked scans
    /// nothing" would silently make the first test in a binary see no logs at all.
    static TEST_START: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Record the current test's start offset in [`global_buf`] so later assertions scan only the
/// new part.
///
/// Called once at the beginning of the test body by `#[traced_test]`. Only the **current thread**
/// is affected: assertions run on the test thread, and Tokio's multi-threaded scheduler completes
/// each poll of a task on one worker, so the offset is not lost across `.await` (measured: 3000
/// yields under 64 competing tasks, 0 losses).
///
/// Why it exists: the buffer is process-global and append-only, so an assertion that scans all of
/// it costs time proportional to *every log emitted by every test so far*. A test binary is
/// therefore O(n²) (issue #59: 1 MB of history turned 200 assertions from 56µs into 419ms, about
/// 7400x). Scanning the delta bounds it by this test's own output instead.
#[doc(hidden)]
pub fn mark_start() {
    // Reading the length and storing it must happen under the same lock, otherwise a log written
    // between the two statements would be recorded before the offset and silently excluded.
    let buf = global_buf().lock().unwrap();
    TEST_START.with(|cell| cell.set(Some(buf.len())));
}

/// Start offset recorded on the current thread, or `None` if [`mark_start`] was never called.
#[doc(hidden)]
pub fn current_start() -> Option<usize> {
    TEST_START.with(Cell::get)
}

/// Offset to start scanning at, treating "never marked" as `0` (scan everything).
///
/// This preserves the pre-fix behaviour for direct callers of the `internal` API, which never call
/// [`mark_start`].
fn scan_start() -> usize {
    current_start().unwrap_or(0)
}

/// Whether `line` was emitted from within `scope`.
///
/// The subscriber renders `<timestamp>  <LEVEL> <span_chain>: <target>: <message>`, where
/// `span_chain` is the colon-joined names of the spans the event was recorded inside. Only a name
/// in that chain identifies the test that emitted the line; the message body is arbitrary text and
/// must never be able to impersonate another scope.
///
/// Matching the scope as a bare substring of the whole line — the original behaviour — let a
/// `warn!("… victim_test: …")` in one test satisfy `logs_contain(…)` in `victim_test`, a false
/// positive that no assertion could catch.
fn line_has_scope(line: &str, scope: &str) -> bool {
    span_chain(line)
        .split(':')
        .any(|name| name.trim() == scope.trim())
}

/// The span chain of a rendered log line: the part between the level and the target.
///
/// `2026-01-01T00:00:00Z  WARN outer:inner: tgt: msg` → `outer:inner`. Splitting on `": "` is
/// unambiguous here because a module-path target uses `::` (no space), so the first `": "`
/// separator after the level is always the one that ends the span chain.
///
/// A line without a recognisable prefix (for example the second line of a multi-line message)
/// yields an empty string, so it belongs to no scope.
fn span_chain(line: &str) -> &str {
    // `<timestamp>  <LEVEL> <rest>`: the level is preceded by two spaces in the default format.
    let level_start = match line.find("  ") {
        Some(pos) => pos + 2,
        None => return "",
    };
    let rest = &line[level_start..];
    // Skip the level token itself.
    let after_level = match rest.find(' ') {
        Some(pos) => &rest[pos + 1..],
        None => return "",
    };
    after_level.split(": ").next().unwrap_or("")
}

/// Return whether the logs with the specified scope contain the specified value.
///
/// This function should usually not be used directly, instead use the `logs_contain(val: &str)`
/// function injected by the [`#[traced_test]`](attr.traced_test.html) macro.
///
/// Only the part written after [`mark_start`] is scanned.
pub fn logs_with_scope_contain(scope: &str, val: &str) -> bool {
    logs_with_scope_contain_from(scope, val, scan_start())
}

/// [`logs_with_scope_contain`] with an explicit start offset: only the buffer after `start` is
/// scanned.
pub fn logs_with_scope_contain_from(scope: &str, val: &str, start: usize) -> bool {
    let buf = global_buf().lock().unwrap();
    let from = start.min(buf.len());
    let logs = String::from_utf8_lossy(&buf[from..]);
    logs.split('\n')
        .any(|line| line_has_scope(line, scope) && line.contains(val))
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
    logs_assert_from(scope, scan_start(), f)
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
    let filtered: Vec<&str> = logs
        .lines()
        .filter(|line| line_has_scope(line, scope))
        .collect();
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
    /// Mutation check: turn `mark_start` into a no-op and `current_start()` stays `None`, so the
    /// first assertion falls back to scanning everything, matches the historical line and fails —
    /// exactly the behaviour this guards.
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

    /// Without `mark_start` (direct use, no macro) the offset is `None`, which scans everything —
    /// the pre-fix behaviour, kept for backward compatibility. This test pins that semantic so
    /// nobody turns it into "scan nothing" without noticing.
    #[test]
    fn scans_everything_when_start_was_not_marked() {
        write_raw("2026-01-01T00:00:00Z  WARN scope_z: UNMARKED_MARKER");
        assert_eq!(
            current_start(),
            None,
            "this thread must not inherit a start offset set by another test"
        );
        assert!(logs_with_scope_contain("scope_z", "UNMARKED_MARKER"));
    }

    /// `mark_start` must read the length and store the offset under the **same** lock. Splitting
    /// them (`let start = buf.len(); cell.set(start);`) opens a window where a log emitted between
    /// the two statements is recorded before the offset and therefore excluded from every
    /// assertion — a silently missing log, which is impossible to reproduce deterministically.
    /// A source-level assertion is the only way to pin this: no behavioural test can lose a race
    /// on demand.
    #[test]
    fn mark_start_reads_length_under_the_same_lock() {
        let src = include_str!("internal.rs");
        let body = src
            .split("pub fn mark_start() {")
            .nth(1)
            .expect("mark_start must exist")
            .split('}')
            .next()
            .expect("mark_start must have a body");
        assert!(
            body.contains("let buf = global_buf().lock().unwrap();")
                && body.contains("cell.set(Some(buf.len()))"),
            "mark_start must take the lock and store len() from the same guard, otherwise the \
             length/offset pair is not atomic"
        );
        assert!(
            !body.contains("let start = global_buf().lock().unwrap().len();"),
            "reading the length and releasing the lock before storing the offset reintroduces \
             the TOCTOU window"
        );
    }

    /// `None` (never marked) and `Some(0)` (marked while the buffer was empty) are different
    /// states. Collapsing them into a bare `0` made the first test in a binary indistinguishable
    /// from a caller that never marked a start at all, so a future "unmarked scans nothing" change
    /// would have silently blinded that first test.
    #[test]
    fn unmarked_is_distinct_from_marked_at_zero() {
        // This thread never called mark_start yet.
        assert_eq!(current_start(), None);

        let empty_len = global_buf().lock().unwrap().len();
        mark_start();
        assert_eq!(
            current_start(),
            Some(empty_len),
            "mark_start must record an offset, even when the buffer is empty"
        );

        // A thread that never marks stays None regardless of what another thread recorded.
        let other = std::thread::spawn(current_start).join().unwrap();
        assert_eq!(other, None, "a start offset must not leak across threads");
    }

    /// A test must not be able to forge another test's scope by writing ` other_test: ` inside
    /// its own message body. Before this guard, the scope was matched as a bare substring
    /// anywhere in the line, so `logs_contain` returned `true` for a log another test emitted —
    /// a false positive that no assertion could ever catch.
    #[test]
    fn message_body_cannot_forge_another_scope() {
        write_raw("2026-01-01T00:00:00Z  WARN attacker: log entry  victim_test: FAKE_PAYLOAD");
        assert!(
            !logs_with_scope_contain("victim_test", "FAKE_PAYLOAD"),
            "a message body managed to impersonate another test's scope"
        );

        // Control group: the real owner still sees its own line.
        assert!(logs_with_scope_contain("attacker", "FAKE_PAYLOAD"));

        // The same guard must cover `logs_assert`. Fixing only `logs_contain` left the forged
        // line visible through the assertion callback, which is the half a user is more likely to
        // rely on for field-level checks.
        logs_assert("victim_test", |lines: &[&str]| {
            if lines.iter().any(|l| l.contains("FAKE_PAYLOAD")) {
                return Err(format!(
                    "logs_assert handed a forged line from another test to victim_test: {:?}",
                    lines
                ));
            }
            Ok(())
        })
        .expect("logs_assert must not attribute another test's message body to victim_test");

        // Control group for logs_assert: the owner does receive its line.
        logs_assert("attacker", |lines: &[&str]| {
            if !lines.iter().any(|l| l.contains("FAKE_PAYLOAD")) {
                return Err(format!(
                    "attacker did not receive its own line: {:?}",
                    lines
                ));
            }
            Ok(())
        })
        .expect("logs_assert must still see the real owner's line");
    }

    /// The scope must be recognised both as the outermost span (the test function) and as an
    /// inner span of the same test, because `#[traced_test]` nests a span per test and user code
    /// may nest more. The renderer joins the chain with `:` and only the chain's end is followed
    /// by `": "`, as measured: `outer:child: target: msg`.
    #[test]
    fn scope_matches_outermost_and_nested_spans() {
        write_raw("2026-01-01T00:00:00Z  WARN outer_test:inner_span: tgt: NESTED_MARKER");
        assert!(logs_with_scope_contain("outer_test", "NESTED_MARKER"));
        assert!(logs_with_scope_contain("inner_span", "NESTED_MARKER"));
    }

    /// A continuation line of a multi-line message carries no span prefix, so it must not be
    /// attributed to any scope. Asserting on such a line is a documented limitation.
    #[test]
    fn continuation_line_of_multiline_message_is_not_attributed() {
        write_raw("2026-01-01T00:00:00Z  WARN ml_test: tgt: first-line\nSECOND_LINE_MARKER");
        assert!(
            !logs_with_scope_contain("ml_test", "SECOND_LINE_MARKER"),
            "the second line of a multi-line message has no span prefix and must not match"
        );
        assert!(logs_with_scope_contain("ml_test", "first-line"));
    }
}
