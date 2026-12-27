//! Decode the protocol the selected test runtime actually emits. One
//! parameterized invocation remains one report row. Core merges identical
//! rows and computes the final verdict for the Tests window.
use super::{failure, FunctionError, Value, RUN_TEST_REPORT};
use std::collections::HashMap;

const MAX_LINE_BYTES: usize = 256 * 1024;
const MAX_STREAM_BYTES: usize = 32 * 1024 * 1024;
const MAX_CASES: usize = 10_000;
const MAX_TRACE_BYTES: usize = 32 * 1024;
const MAX_TOTAL_TRACE_BYTES: usize = 512 * 1024;

fn invalid() -> FunctionError {
    failure(
        RUN_TEST_REPORT,
        "The test runner returned an incomplete or unsupported report.",
    )
}

fn limit() -> FunctionError {
    failure(
        RUN_TEST_REPORT,
        "The test report is too large. Run a smaller selection.",
    )
}

#[derive(Debug)]
pub(super) struct Case {
    pub suite: String,
    pub name: String,
    pub status: &'static str,
    pub message: String,
    pub duration: Option<u64>,
}

impl Case {
    fn new(suite: &str, name: &str, status: &'static str) -> Result<Self, FunctionError> {
        if [suite, name]
            .iter()
            .any(|s| s.is_empty() || s.len() > 4096 || s.chars().any(char::is_control))
        {
            return Err(invalid());
        }
        Ok(Self {
            suite: suite.to_owned(),
            name: name.to_owned(),
            status,
            message: String::new(),
            duration: None,
        })
    }

    /// Only the known source file of a matching JDT method can receive a
    /// line override from a stack trace. Never follow a path from the wire.
    pub fn failure_line(&self, path: &str) -> Option<usize> {
        let file = path.rsplit('/').next()?;
        let prefix = format!("{}.{}({file}:", self.suite, self.name);
        self.message.lines().find_map(|s| {
            let location = s.trim().strip_prefix("at ")?;
            let location = location.rsplit('/').next()?;
            let line = location
                .strip_prefix(&prefix)?
                .strip_suffix(')')?
                .parse::<usize>()
                .ok()?;
            (1..=i32::MAX as usize).contains(&line).then_some(line)
        })
    }
}

#[derive(Default)]
pub(super) struct Events {
    bytes: usize,
    line: Vec<u8>,
    rows: Vec<Case>,
    junit: bool,
    complete: bool,
    open: HashMap<String, usize>,
    tracing: bool,
    trace_row: Option<usize>,
    trace_bytes: usize,
    // TestNG may run several rows with the same name. A terminal event
    // carries its own name and duration, so no ordering assumption is needed.
    pending_ng: HashMap<String, usize>,
}

impl Events {
    pub fn push(&mut self, data: &[u8]) -> Result<(), FunctionError> {
        self.bytes += data.len();
        if self.bytes > MAX_STREAM_BYTES {
            return Err(limit());
        }
        for part in data.split_inclusive(|b| *b == b'\n') {
            if self.line.len() + part.len() > MAX_LINE_BYTES {
                return Err(limit());
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.flush()?
            }
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), FunctionError> {
        let mut bytes = std::mem::take(&mut self.line);
        let line = std::str::from_utf8(&bytes)
            .map_err(|_| invalid())?
            .trim_end_matches(['\n', '\r']);
        if self.tracing {
            if line.trim_end() == "%TRACEE" {
                self.tracing = false
            } else if let Some(index) = self.trace_row {
                self.trace(index, line)
            }
        } else if let Some(payload) = line
            .strip_prefix("@@<TestRunner-")
            .and_then(|s| s.strip_suffix("-TestRunner>"))
        {
            if self.junit {
                return Err(invalid());
            }
            let event = serde_json::from_str(payload).map_err(|_| invalid())?;
            self.testng(&event)?;
        } else if line.starts_with('%') {
            self.junit = true;
            self.junit_event(line)?;
        }
        bytes.clear();
        self.line = bytes;
        Ok(())
    }

    fn trace(&mut self, row: usize, text: &str) {
        let message = &mut self.rows[row].message;
        let remaining =
            (MAX_TRACE_BYTES - message.len()).min(MAX_TOTAL_TRACE_BYTES - self.trace_bytes);
        if remaining <= 1 {
            return;
        }
        let before = message.len();
        if !message.is_empty() {
            message.push('\n')
        }
        let cut = text.floor_char_boundary((remaining - 1).min(text.len()));
        message.push_str(&text[..cut].replace('\0', "?"));
        self.trace_bytes += message.len() - before;
    }

    fn add(&mut self, case: Case) -> Result<usize, FunctionError> {
        let index = self.rows.len();
        if index >= MAX_CASES {
            return Err(limit());
        }
        self.rows.push(case);
        Ok(index)
    }

    fn junit_event(&mut self, line: &str) -> Result<(), FunctionError> {
        if line.starts_with("%RUNTIME") {
            self.complete = true;
            return Ok(());
        }
        if line.starts_with("%TRACES") {
            self.tracing = true;
            return Ok(());
        }
        let Some((code, body)) = line.split_at_checked(8) else {
            return Ok(());
        };
        let code = code.trim_end();
        if !matches!(code, "%TESTS" | "%TESTE" | "%ERROR" | "%FAILED") {
            return Ok(());
        }
        let (id, label) = body.split_once(',').ok_or_else(invalid)?;
        if self.complete || id.len() > 64 || id.is_empty() {
            return Err(invalid());
        }
        if code == "%TESTE" {
            self.open.remove(id).ok_or_else(invalid)?;
            return Ok(());
        }
        let skip = label.starts_with("@Ignore:") || label.starts_with("@AssumptionFailure:");
        let status = match code {
            _ if skip => "skipped",
            "%FAILED" => "failed",
            "%ERROR" => "error",
            _ => "passed",
        };
        if code != "%TESTS" {
            if let Some(&row) = self.open.get(id) {
                self.rows[row].status = status;
                self.trace_row = Some(row);
                return Ok(());
            }
        }
        let label = label
            .strip_prefix("@Ignore:")
            .or_else(|| label.strip_prefix("@AssumptionFailure:"))
            .unwrap_or(label)
            .trim();
        // JUnit can fail a class container before any method starts.
        let (name, suite) = label
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once('('))
            .unwrap_or(("initializationError", label));
        let row = self.add(Case::new(suite, name, status)?)?;
        if code == "%TESTS" {
            if self.open.insert(id.to_owned(), row).is_some() {
                return Err(invalid());
            }
        } else {
            self.trace_row = Some(row);
        }
        Ok(())
    }

    fn testng(&mut self, event: &Value) -> Result<(), FunctionError> {
        let attributes = &event["attributes"];
        let text = |key: &str| attributes[key].as_str().unwrap_or_default();
        let name = text("name");
        let status = match event["name"].as_str() {
            Some("testStarted") => {
                if self.pending_ng.len() >= MAX_CASES || name.len() > 4096 {
                    return Err(limit());
                }
                *self.pending_ng.entry(name.to_owned()).or_default() += 1;
                return Ok(());
            }
            Some("testFailed") if text("trace").starts_with("org.testng.SkipException:") => {
                "skipped"
            }
            Some("testFailed") => "failed",
            Some("testIgnored" | "testSkipped") => "skipped",
            Some("testFinished") => "passed",
            _ => return Ok(()),
        };
        if let Some(count) = self.pending_ng.get_mut(name) {
            *count -= 1;
            if *count == 0 {
                self.pending_ng.remove(name);
            }
        }
        let (suite, case) = name.split_once('#').ok_or_else(invalid)?;
        let mut row = Case::new(suite, case.split('(').next().unwrap_or_default(), status)?;
        row.duration = text("duration").parse().ok();
        let index = self.add(row)?;
        let trace = text("trace");
        self.trace(
            index,
            if trace.is_empty() {
                text("message")
            } else {
                trace
            },
        );
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<Case>, FunctionError> {
        if !self.line.is_empty() {
            self.flush()?
        }
        if self.rows.is_empty()
            || self.tracing
            || (self.junit && !self.complete)
            || !self.open.is_empty()
            || !self.pending_ng.is_empty()
        {
            return Err(invalid());
        }
        Ok(self.rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junit_tracks_invocations_failures_and_assumptions_by_id() {
        let data = "%TESTC  2 v2\n%TESTS  2,adds(shop.PriceTest)\n%TESTE  2,adds(shop.PriceTest)\n%TESTS  3,adds(shop.PriceTest)\n%FAILED 3,adds(shop.PriceTest)\n%TRACES \nExpected 21\n\tat shop.PriceTest.adds(PriceTest.java:15)\n%TRACEE \n%TESTE  3,adds(shop.PriceTest)\n%TESTS  4,@Ignore: disabled(shop.PriceTest)\n%TESTE  4,@Ignore: disabled(shop.PriceTest)\n%TESTS  5,offline(shop.PriceTest)\n%FAILED 5,@AssumptionFailure: offline(shop.PriceTest)\n%TESTE  5,offline(shop.PriceTest)\n%RUNTIME4\n";
        let mut events = Events::default();
        for chunk in data.as_bytes().chunks(11) {
            events.push(chunk).unwrap();
        }
        let cases = events.finish().unwrap();
        assert_eq!(
            cases.iter().map(|c| c.status).collect::<Vec<_>>(),
            ["passed", "failed", "skipped", "skipped"]
        );
        assert_eq!(cases[0].name, "adds");
        assert_eq!(cases[0].suite, "shop.PriceTest");
        assert_eq!(cases[1].failure_line("src/shop/PriceTest.java"), Some(15));
        assert_eq!(cases[1].failure_line("src/shop/Other.java"), None);
        assert!(cases[1].message.contains("Expected 21"));
        assert!(cases[0].message.is_empty());
    }

    #[test]
    fn testng_uses_terminal_messages_and_preserves_real_durations() {
        let data = r#"@@<TestRunner-{"name":"testStarted","attributes":{"name":"pkg.Cart#open()"}}-TestRunner>

@@<TestRunner-{"name":"testFailed","attributes":{"name":"pkg.Cart#open()","trace":"org.testng.SkipException: offline\n","duration":"27"}}-TestRunner>
@@<TestRunner-{"name":"testStarted","attributes":{"name":"pkg.Cart#count()"}}-TestRunner>
@@<TestRunner-{"name":"testFinished","attributes":{"name":"pkg.Cart#count()","duration":"0"}}-TestRunner>
@@<TestRunner-{"name":"testFailed","attributes":{"name":"pkg.Cart#price()","trace":"java.lang.AssertionError: 期望 1","duration":"14"}}-TestRunner>"#;
        let mut events = Events::default();
        for chunk in data.as_bytes().chunks(1) {
            events.push(chunk).unwrap();
        }
        let cases = events.finish().unwrap();
        assert_eq!(cases.len(), 3);
        assert_eq!(cases[0].status, "skipped");
        assert_eq!(cases[1].duration, Some(0));
        assert_eq!(cases[1].status, "passed");
        assert_eq!(cases[2].status, "failed");
        assert_eq!(cases[2].message, "java.lang.AssertionError: 期望 1");
    }

    #[test]
    fn a_dropped_connection_never_reports_unfinished_tests_as_passed() {
        for data in [
            "",
            "%TESTS  3,open(pkg.Cart)\n",
            "%TESTS  3,open(pkg.Cart)\n%TESTE  3,open(pkg.Cart)\n",
            "%TESTS  3,open(pkg.Cart)\n%RUNTIME8\n",
            "@@<TestRunner-{\"name\":\"testStarted\",\"attributes\":{\"name\":\"pkg.Cart#open()\"}}-TestRunner>\n",
        ] {
            let mut events=Events::default();
            events.push(data.as_bytes()).unwrap();
            assert!(events.finish().is_err(),"partial stream accepted {data:?}");
        }
        assert!(Events::default()
            .push(&vec![b'x'; MAX_LINE_BYTES + 1])
            .is_err());
    }
}
