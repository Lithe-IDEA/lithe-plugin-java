//! Bridge the native Tests window to the same JDT launcher as Debug.
use super::{
    execute_command, failure, file_uri, invalid_target, java_test_items_command, jdt_test_items,
    language_server_failed, launch_test_items, lock, start_process,
    test_events::{Case, Events},
    test_process, workspace_context, workspace_root, Context, FunctionError, JavaTestItem,
    RunSession, Target, TargetKind, Value, LAUNCH_REQUEST_TIMEOUT_MILLISECONDS,
    RESULT_CONNECTION_TIMEOUT, RESULT_POLL_INTERVAL, RUN_NO_TESTS, RUN_TEST_REPORT,
};
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    io::{ErrorKind, Read},
    net::TcpListener,
    thread,
    time::Instant,
};

/// A short, bounded replay buffer closes the launch-reply/didExit race.
/// IDs come only from the host and are unique for this session.
#[derive(Default)]
pub(super) struct Exits(VecDeque<(String, Option<i32>)>);
impl Exits {
    pub fn record(&mut self, id: &str, code: Option<i32>) {
        if self.0.len() == 64 {
            self.0.pop_front();
        }
        self.0.push_back((id.to_string(), code));
    }
    fn take(&mut self, id: &str) -> Option<Option<i32>> {
        let index = self.0.iter().position(|(key, _)| key == id)?;
        self.0.remove(index).map(|(_, code)| code)
    }
}

fn no_report() -> FunctionError {
    failure(
        RUN_TEST_REPORT,
        "The test process ended without a complete report.",
    )
}

fn not_found() -> FunctionError {
    failure(
        RUN_NO_TESTS,
        "Select one test that is still present in this file.",
    )
}

fn normalized(suite: &str) -> String {
    suite.replace('$', ".")
}

fn unique<'a>(
    mut matches: impl Iterator<Item = &'a JavaTestItem>,
) -> Result<&'a JavaTestItem, FunctionError> {
    let first = matches.next().ok_or_else(not_found)?;
    if matches.next().is_some() {
        return Err(not_found());
    }
    Ok(first)
}

/// A test-row click may narrow the original launch, never expand it.
/// Discovery handles and the debug plan come from the current JDT session.
fn select<'a>(
    items: &'a [JavaTestItem],
    target: &mut Target,
    params: &Value,
) -> Result<&'a JavaTestItem, FunctionError> {
    let id = target
        .test_identifier
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or_else(not_found)?;
    let original = unique(
        jdt_test_items::flatten(items)
            .into_iter()
            .filter(|item| item.id == id || item.full_name == id),
    )?;
    let filter = |name: &str| match params.get(name) {
        Some(value) => value
            .as_str()
            .filter(|s| !s.is_empty())
            .map(Some)
            .ok_or_else(not_found),
        None => Ok(None),
    };
    let suite = filter("suite")?;
    let case = filter("case")?;
    let mut selected = original;
    if let Some(suite) = suite {
        let suite = normalized(suite);
        let original_id = jdt_test_items::report_identity(original).ok_or_else(not_found)?;
        let desired = case.or(original_id.name.as_deref());
        selected = unique(
            jdt_test_items::flatten(std::slice::from_ref(original))
                .into_iter()
                .filter(|item| {
                    jdt_test_items::report_identity(item).is_some_and(|row| {
                        normalized(&row.suite) == suite && row.name.as_deref() == desired
                    })
                }),
        )?;
        let name = suite.rsplit('.').next().unwrap_or(&suite);
        target.label = desired.map_or_else(|| name.to_owned(), |method| format!("{name}.{method}"));
    } else if case.is_some() {
        return Err(not_found());
    }
    target.test_identifier = Some(selected.id.clone());
    Ok(selected)
}

pub fn test_runner_function(
    session: &RunSession,
    params: Value,
    context: &Context,
) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let reference = workspace_context(context)?;
    let host = context.host();
    let id = params["runID"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(invalid_target)?;
    let mut target = Target::from_value(&params["data"])?;
    if target.kind != TargetKind::Test {
        return Err(invalid_target());
    }
    let root = workspace_root(host, reference)?;
    let file = root.join(&target.path);
    let real = dunce::canonicalize(&file).map_err(|_| invalid_target())?;
    if !real.is_file()
        || !real.starts_with(dunce::canonicalize(&root).map_err(|_| invalid_target())?)
    {
        return Err(invalid_target());
    }
    let found = execute_command(
        host,
        reference,
        java_test_items_command(&file_uri(&file)?),
        LAUNCH_REQUEST_TIMEOUT_MILLISECONDS,
    )
    .map_err(language_server_failed)?;
    let items = launch_test_items(&found)?;
    let selected = select(&items, &mut target, &params)?;
    context.check_cancelled()?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|_| no_report())?;
    listener.set_nonblocking(true).map_err(|_| no_report())?;
    let port = listener.local_addr().map_err(|_| no_report())?.port();
    let process = test_process(host, reference, &root, &target, &items, port)?;
    let child = start_process(&target, process, &root, context, Some(id))?;
    let (cases, code) = read_report(session, context, listener, &child)?;
    let result = report(&target.path, selected, cases, code)?;
    lock(&session.test_feedback).begin(reference, id, &target.path);
    Ok(result)
}

fn read_report(
    session: &RunSession,
    context: &Context,
    listener: TcpListener,
    id: &str,
) -> Result<(Vec<Case>, i32), FunctionError> {
    let started = Instant::now();
    let expired = || lock(&session.exits).0.iter().any(|(key, _)| key == id);
    let mut stream = loop {
        context.check_cancelled()?;
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if expired() {
                    // The final connection may have entered the backlog after accept().
                    break listener.accept().map_err(|_| no_report())?.0;
                }
                if started.elapsed() > RESULT_CONNECTION_TIMEOUT {
                    return Err(no_report());
                }
                thread::sleep(RESULT_POLL_INTERVAL);
            }
            Err(_) => return Err(no_report()),
        }
    };
    drop(listener);
    stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(RESULT_POLL_INTERVAL)))
        .map_err(|_| no_report())?;
    let mut events = Events::default();
    let mut buf = [0; 8192];
    loop {
        context.check_cancelled()?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => events.push(&buf[..n])?,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if expired() {
                    return Err(no_report());
                }
            }
            Err(_) => return Err(no_report()),
        }
    }
    let cases = events.finish()?;
    let finished = Instant::now();
    loop {
        context.check_cancelled()?;
        if let Some(exit) = lock(&session.exits).take(id) {
            return Ok((cases, exit.ok_or_else(no_report)?));
        }
        if finished.elapsed() > RESULT_CONNECTION_TIMEOUT {
            return Err(no_report());
        }
        thread::sleep(RESULT_POLL_INTERVAL);
    }
}

/// Only a discovered method can supply a source link. Neither file names
/// nor paths from process output are used as navigation targets.
fn report(
    path: &str,
    selected: &JavaTestItem,
    cases: Vec<Case>,
    code: i32,
) -> Result<Value, FunctionError> {
    let mut locations = HashMap::new();
    for item in jdt_test_items::flatten(std::slice::from_ref(selected)) {
        let Some(label) = jdt_test_items::report_identity(item) else {
            continue;
        };
        let Some(name) = label.name else { continue };
        let line = item
            .range
            .as_ref()
            .and_then(|range| usize::try_from(range.start_line).ok())
            .filter(|line| *line < i32::MAX as usize)
            .map(|line| line + 1);
        locations
            .entry((normalized(&label.suite), name))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(line));
    }
    let mut rows = Vec::with_capacity(cases.len());
    let mut bytes = 0;
    for case in cases {
        let mut row = json!({"suite":case.suite,"case":case.name,"status":case.status});
        if let Some(Some(line)) = locations.get(&(normalized(&case.suite), case.name.clone())) {
            row["path"] = json!(path);
            if let Some(n) = case.failure_line(path).or(*line) {
                row["line"] = json!(n)
            }
        }
        if !case.message.is_empty() {
            row["message"] = json!(case.message)
        }
        if let Some(time) = case.duration {
            row["durationMillis"] = json!(time)
        }
        bytes += serde_json::to_vec(&row).map_err(|_| no_report())?.len() + 1;
        if bytes > 990 * 1024 {
            return Err(failure(
                RUN_TEST_REPORT,
                "The test report is too large. Run a smaller selection.",
            ));
        }
        rows.push(row);
    }
    Ok(
        json!({"exitCode":code,"testResults":{"format":"litheTestResults","version":0,"tests":rows}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn selection() -> (Vec<JavaTestItem>, Target) {
        let items=serde_json::from_value(json!([{
            "id":"m@a.PriceTest","label":"PriceTest","fullName":"a.PriceTest","projectName":"m","testKind":1,"testLevel":5,
            "children":[
                {"id":"m@a.PriceTest#total()","label":"total","fullName":"a.PriceTest#total()","projectName":"m","testKind":1,"testLevel":6,
                "range":{"startLine":8,"endLine":10,"startUtf16Column":2,"endUtf16Column":4}},
                {"id":"m@a.PriceTest#other()","label":"other","fullName":"a.PriceTest#other()","projectName":"m","testKind":1,"testLevel":6}
            ]
        }])).unwrap();
        let target=Target::from_value(&json!({"kind":"test","mode":"debug","path":"a/PriceTest.java","label":"PriceTest","testIdentifier":"m@a.PriceTest"})).unwrap();
        (items, target)
    }

    #[test]
    fn row_rerun_uses_current_jdt_identity_and_stays_within_the_original_selection() {
        let (mut items, mut target) = selection();
        let suite = json!({"suite":"a.PriceTest"});
        let method = json!({"suite":"a.PriceTest","case":"total"});
        let original = target.clone();
        assert_eq!(
            select(&items, &mut target, &method).unwrap().id,
            "m@a.PriceTest#total()"
        );
        assert_eq!(target.label, "PriceTest.total");
        assert!(target.debug);
        assert_eq!(
            select(&items, &mut target, &suite).unwrap().id,
            "m@a.PriceTest#total()"
        );
        for invalid in [
            json!({"suite":"a.PriceTest","case":"other"}),
            json!({"suite":"b.PriceTest"}),
            json!({"case":"other"}),
            json!({"suite":false}),
        ] {
            assert!(select(&items, &mut target, &invalid).is_err());
        }
        let mut overloaded = items[0].children[0].clone();
        overloaded.full_name = "a.PriceTest#total(int)".into();
        overloaded.id = "m@a.PriceTest#total(int)".into();
        items[0].children.push(overloaded);
        assert!(select(&items, &mut original.clone(), &method).is_err());
        assert!(select(&items, &mut target, &method).is_ok());
        items[0].children.remove(0);
        assert!(select(&items, &mut target, &method).is_err());
    }

    #[test]
    fn source_links_are_relative_discovered_and_at_the_failing_assertion() {
        let (items, target) = selection();
        let case = |suite: &str, message: &str| Case {
            suite: suite.to_string(),
            name: "total".into(),
            status: "failed",
            message: message.into(),
            duration: Some(12),
        };
        let result=report(&target.path,&items[0],vec![
            case("a.PriceTest","missing source"),
            case("a.PriceTest","at a.PriceTest.total(../Else.java:17)\n at a.PriceTest.total(PriceTest.java:10)"),
            case("b.PriceTest","at b.PriceTest.total(PriceTest.java:11)")
        ],1).unwrap();
        let tests = &result["testResults"]["tests"];
        assert_eq!(tests[0]["line"], 9);
        assert_eq!(tests[1]["line"], 10);
        assert_eq!(tests[1]["durationMillis"], 12);
        assert_eq!(tests[1]["path"], "a/PriceTest.java");
        assert!(tests[2].get("path").is_none());
        assert!(tests[2].get("line").is_none());
        assert_eq!(result["exitCode"], 1);
    }

    #[test]
    fn exits_are_bounded_once_only_and_keep_signal_exits_distinct() {
        let mut exits = Exits::default();
        for i in 0..100 {
            exits.record(&i.to_string(), Some(i))
        }
        exits.record("stopped", None);
        assert_eq!(exits.take("0"), None);
        assert_eq!(exits.take("stopped"), Some(None));
        assert_eq!(exits.take("99"), Some(Some(99)));
        assert_eq!(exits.take("99"), None);
    }
}
