//! Run, debug and test actions of Java files.
//!
//! The host collects the gutter actions of each open `.java` document through
//! editor actions (host method `editor/registerActions`), and the backend
//! starts the chosen target through the host's `run/start` method with the
//! `java` tool the manifest requires. The Java rules (which declarations are
//! runnable, how a test launch is planned, which runner arguments a framework
//! needs) live in [`lithe_java_domain`]; this module only connects them to
//! the host.
//!
//! # Flow
//!
//! 1. After `initialize`, and on each `didChangeContexts`, the
//!    [`RunSession`] lists the workspace contexts and registers the collection
//!    function [`COLLECT_FUNCTION_ID`] for `.java` files in each of them.
//! 2. The host calls [`COLLECT_FUNCTION_ID`] with the document; the backend
//!    asks JDT LS for the main methods and test items of the file and answers
//!    one `Run` action per target, with a `Debug` alternative.
//! 3. A click calls [`RUN_ACTION_FUNCTION_ID`] with the action's params. For
//!    a main class the backend builds the workspace and resolves the classpath
//!    through JDT LS; for a test it plans the launch and asks JDT LS for the
//!    runner arguments. It then calls `run/start`, so the host's Run window
//!    owns the process. `Rerun` comes back through [`RERUN_FUNCTION_ID`] with
//!    the same params.
//! 4. Tests run in the host's native test window. Its runner binds one
//!    local report socket to a supervised launch, then returns the framework
//!    events to Core. Only the host's merged outcomes drive gutter icons.
//!
//! # Not yet covered
//!
//! - Long or non-ASCII Windows classpaths use a host-owned manifest JAR. Long module
//!   paths and other oversized arguments still need separate planning.
pub(crate) mod application;
mod test_events;
mod test_feedback;
mod test_runner;

pub use test_feedback::test_finished_function;
pub use test_runner::test_runner_function;
pub const TEST_RUNNER_FUNCTION_ID: &str = "java.testRunner";
pub const TEST_FINISHED_FUNCTION_ID: &str = "java.testFinished";

use crate::launch::{self, TEST_RUNNER};
use crate::settings_session::{SettingsSession, EXECUTE_COMMAND, REQUEST_METHOD, SERVER_ID};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use lithe_java_domain::debug::{java_test_process_launch, JavaTestProcessLaunch};
use lithe_java_domain::execution::{
    plan_manifest_classpath_launch, ClasspathJarPlan, ClasspathJarRequest, ClasspathStyle,
};
use lithe_java_domain::lsp::languages::java_main_methods::{
    java_main_methods_command, normalize_java_main_methods,
};
use lithe_java_domain::lsp::languages::java_tests::{
    java_test_items_command, normalize_java_test_items, JavaTestItem as CollectedTestItem,
};
use lithe_java_domain::lsp::languages::jdt_build::{
    java_build_failure, java_build_outcome, JavaBuildOutcome,
};
use lithe_java_domain::lsp::languages::{
    java_run_markers, JavaRunMarker, JavaRunMarkerKind, JavaRunMarkerStatus, JavaRunMarkersRequest,
    MainMethodInput, RangeInput, TestItemInput,
};
use lithe_java_domain::testing::jdt_test_items::{self, JavaTestItem, LAUNCH_ARGUMENTS_COMMAND};
use lithe_plugin_sdk::{
    sdk_codes, BackendHandle, Context, FunctionError, Host, PluginError, SdkError, Subscription,
    Value, WorkspaceContext,
};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Cursor, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Function the host calls to collect the actions of one `.java` document.
pub const COLLECT_FUNCTION_ID: &str = "java.collectActions";

/// Function the host calls when the user clicks an action or an alternative.
pub const RUN_ACTION_FUNCTION_ID: &str = "java.runAction";

/// Function the host calls to rerun a finished run; its params are the data
/// the start passed as `rerun.data`, which are the action's params.
pub const RERUN_FUNCTION_ID: &str = "java.rerun";

/// Registration ID of the editor actions binding, the same in each context.
pub const ACTIONS_BINDING_ID: &str = "javaRunActions";

/// Host notification that reports a finished run: `{runID, exitCode?, signal?}`.
pub const RUN_DID_EXIT_NOTIFICATION: &str = "lithe/host/run/didExit";

/// Host notification that forwards a notification of a language server the
/// manifest lists under `forwardNotifications`:
/// `{context, serverID, generation, method, params?}`.
pub const LANGUAGE_SERVER_NOTIFICATION: &str = "lithe/host/languageServer/didReceiveNotification";

/// JDT LS notification that reports its service state.
const LANGUAGE_STATUS_METHOD: &str = "language/status";

/// `language/status` type that says the server answers workspace commands.
const SERVICE_READY_TYPE: &str = "ServiceReady";

/// Host method that starts a run owned by the host.
const RUN_START_METHOD: &str = "lithe/host/run/start";

/// Host method that lists the workspace contexts.
const LIST_CONTEXTS_METHOD: &str = "lithe/host/workspace/listContexts";

/// The tool definition of the manifest the run starts; `requiresTools` lists it.
const RUN_TOOL: &str = "java";

/// Debug configuration type of the manifest's `java` debug adapter.
const DEBUG_CONFIGURATION_TYPE: &str = "java";

/// JDT LS command that builds the workspace before a launch.
const BUILD_WORKSPACE_COMMAND: &str = "vscode.java.buildWorkspace";

/// JDT LS command that answers `[modulePaths, classPaths]` of a main class.
const RESOLVE_CLASSPATH_COMMAND: &str = "vscode.java.resolveClasspath";

/// Timeout of the JDT LS requests a launch makes; a workspace build may take
/// a while on a first run.
const LAUNCH_REQUEST_TIMEOUT_MILLISECONDS: u64 = 120_000;

/// Timeout of each JDT LS request collection makes; main-method and test
/// discovery run sequentially inside the host's eight-second budget.
const COLLECT_REQUEST_TIMEOUT_MILLISECONDS: u64 = 3_500;

/// Most actions one answer carries; the contract refuses more.
const MAX_ACTIONS: usize = 1000;

/// How long the result listener waits for the test runner to connect before
/// it gives up on its own; the normal end is the `run/didExit` notification.
const RESULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(600);

/// How often the result listener checks the stop flag while waiting.
const RESULT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Plugin error code of a call whose params do not have the documented shape.
pub const RUN_INVALID_PARAMS: &str = "run.invalid_params";

/// Plugin error code of a call without a workspace context.
pub const RUN_CONTEXT_MISSING: &str = "run.context_missing";

/// Plugin error code of a launch whose workspace has no local folder, so the
/// process has no working directory.
pub const RUN_WORKSPACE_UNAVAILABLE: &str = "run.workspace_unavailable";

/// Plugin error code of a launch whose JDT LS request failed or answered an
/// unexpected shape.
pub const RUN_LANGUAGE_SERVER_FAILED: &str = "run.language_server_failed";

/// Plugin error code of a launch whose workspace build reported compilation errors.
pub const RUN_BUILD_COMPILATION_ERRORS: &str = "run.build_compilation_errors";

/// Plugin error code of a launch whose workspace build could not complete due
/// to a builder or language-server failure.
pub const RUN_BUILD_FAILED: &str = "run.build_failed";

/// Plugin error code of a test launch whose file has no matching test.
pub const RUN_NO_TESTS: &str = "run.no_tests";
/// The selected test runner did not produce a complete usable report.
pub const RUN_TEST_REPORT: &str = "run.test_report_failed";

/// Plugin error code of a launch that could not open a loopback port.
pub const RUN_PORT_UNAVAILABLE: &str = "run.port_unavailable";

/// Plugin error code of a launch the host refused to start.
pub const RUN_HOST_REJECTED: &str = "run.host_rejected";

/// Preparing the host-owned manifest JAR failed before a process was started.
pub const RUN_CLASSPATH_FAILED: &str = "run.classpath_failed";

/// Every plugin error code the run functions answer with.
pub const RUN_ERROR_CODES: &[&str] = &[
    RUN_INVALID_PARAMS,
    RUN_CONTEXT_MISSING,
    RUN_WORKSPACE_UNAVAILABLE,
    RUN_LANGUAGE_SERVER_FAILED,
    RUN_BUILD_COMPILATION_ERRORS,
    RUN_BUILD_FAILED,
    RUN_NO_TESTS,
    RUN_TEST_REPORT,
    RUN_PORT_UNAVAILABLE,
    RUN_HOST_REJECTED,
    RUN_CLASSPATH_FAILED,
];

/// Category reported when registering the actions binding in a context failed.
pub const RUN_ACTIONS_REGISTRATION_FAILED: &str = "run.actions_registration_failed";

/// Category reported when the contexts could not be listed, so no binding was
/// registered or refreshed.
pub const RUN_CONTEXTS_UNAVAILABLE: &str = "run.contexts_unavailable";

/// Reports one degraded category with a count; the backend builds it around
/// its diagnostics channel.
pub type Report = Arc<dyn Fn(&str, u64) + Send + Sync>;

/// Every category this module reports.
pub const RUN_CATEGORIES: &[&str] = &[
    RUN_ACTIONS_REGISTRATION_FAILED,
    RUN_CONTEXTS_UNAVAILABLE,
    RUN_ACTIONS_QUERY_DEFERRED,
    RUN_ACTIONS_QUERY_EXHAUSTED,
    RUN_ACTIONS_PROGRESS_LIMIT,
];

/// A cold JDT query is deferred until an upstream work-completion event.
pub const RUN_ACTIONS_QUERY_DEFERRED: &str = "run.actions_query_deferred";
/// Automatic action refreshes reached their per-cycle budget.
pub const RUN_ACTIONS_QUERY_EXHAUSTED: &str = "run.actions_query_exhausted";
/// Upstream progress exceeded the bounded per-workspace job set.
pub const RUN_ACTIONS_PROGRESS_LIMIT: &str = "run.actions_progress_limit";

/// Per-backend action registrations, test feedback, and recent process exits.
pub struct RunSession {
    settings: Arc<SettingsSession>,
    handle: BackendHandle,
    action_labels: Mutex<ActionLabels>,
    registrations: Mutex<HashMap<String, Registration>>,
    exits: Mutex<test_runner::Exits>,
    test_feedback: Mutex<test_feedback::Feedback>,
    /// One bounded recovery record per active workspace, never per document.
    action_queries: Mutex<HashMap<String, ActionQueryState>>,
}

const MAX_ACTION_QUERY_REFRESHES: u8 = 3;
const MAX_ACTION_PROGRESS_JOBS: usize = 128;
/// Remember recent terminal job IDs because SDK notification workers may run
/// out of wire order. This per-server history has the same bound as live jobs.
const MAX_COMPLETED_ACTION_PROGRESS_JOBS: usize = 128;

#[derive(Default)]
struct ActionQueryRetry {
    completed_work: u64,
    /// No more than three automatic refreshes in one deferred query cycle.
    retries: u8,
    pending: bool,
    degraded: bool,
    exhausted_reported: bool,
    active_work: HashSet<String>,
    completed_jobs: VecDeque<String>,
    progress_limit: bool,
}

impl ActionQueryRetry {
    // A completed JDT job may race the timeout response. In that order the
    // caller retries immediately; otherwise the next completion owns it.
    fn defer(&mut self, started: u64) -> (bool, bool) {
        let first = !self.degraded;
        self.degraded = true;
        let immediate = self.retries < MAX_ACTION_QUERY_REFRESHES
            && !self.progress_limit
            && self.active_work.is_empty()
            && self.completed_work != started;
        self.pending = self.retries < MAX_ACTION_QUERY_REFRESHES && !immediate;
        if immediate {
            self.retries += 1;
        }
        (first, immediate)
    }

    fn progress(&mut self, id: &str, complete: bool) -> bool {
        // Completion is terminal for a JDT job ID. A delayed worker must not
        // resurrect it, nor may a duplicate end consume another retry budget.
        if self.completed_jobs.iter().any(|completed| completed == id) {
            return false;
        }
        if complete {
            self.active_work.remove(id);
            if self.completed_jobs.len() == MAX_COMPLETED_ACTION_PROGRESS_JOBS {
                self.completed_jobs.pop_front();
            }
            self.completed_jobs.push_back(id.to_owned());
            if self.active_work.is_empty() && !self.progress_limit {
                return self.work_completed();
            }
        } else if self.active_work.contains(id) || self.active_work.len() < MAX_ACTION_PROGRESS_JOBS
        {
            self.active_work.insert(id.to_owned());
        } else {
            // An untracked job must not make recovery run too early.
            self.progress_limit = true;
        }
        false
    }

    fn work_completed(&mut self) -> bool {
        self.completed_work = self.completed_work.wrapping_add(1);
        let retry = std::mem::take(&mut self.pending);
        if retry {
            self.retries += 1;
        }
        retry
    }

    fn exhaustion(&mut self) -> bool {
        self.retries == MAX_ACTION_QUERY_REFRESHES
            && !std::mem::replace(&mut self.exhausted_reported, true)
    }

    fn succeeded(&mut self) -> bool {
        self.exhausted_reported = false;
        self.progress_limit = false;
        self.pending = false;
        self.retries = 0;
        std::mem::take(&mut self.degraded)
    }
}

struct ActionQueryState {
    context_generation: u64,
    server_generation: u64,
    retry: ActionQueryRetry,
}

#[derive(Clone, Copy)]
struct ActionQueryTicket {
    server_generation: u64,
    completed_work: u64,
}

/// The actions binding registered in one context generation.
struct Registration {
    generation: u64,
    subscription: Subscription,
}

/// What the host sends for an action click or a rerun, as the action's
/// `invoke.params` put it there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    debug: bool,
    kind: TargetKind,
    /// Workspace-relative path of the document.
    path: String,
    main_class: Option<String>,
    project_name: Option<String>,
    test_identifier: Option<String>,
    label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    Main,
    Test,
}

impl Target {
    // The host repeats the exact original action in the console. Only the
    // toolbar may switch modes, using the other action supplied here.
    fn rerun(&self) -> Value {
        let mut other = self.clone();
        other.debug = !self.debug;
        json!({
            "function": RERUN_FUNCTION_ID,
            "data": self.to_value(),
            "alternateData": other.to_value(),
        })
    }

    fn to_value(&self) -> Value {
        json!({
            "mode": if self.debug { "debug" } else { "run" },
            "kind": match self.kind { TargetKind::Main => "main", TargetKind::Test => "test" },
            "path": self.path,
            "mainClass": self.main_class,
            "projectName": self.project_name,
            "testIdentifier": self.test_identifier,
            "label": self.label,
        })
    }

    fn from_value(value: &Value) -> Result<Self, FunctionError> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        let debug = match text("mode").as_deref() {
            Some("run") => false,
            Some("debug") => true,
            _ => return Err(failure(RUN_INVALID_PARAMS, "The action names no mode.")),
        };
        let kind = match text("kind").as_deref() {
            Some("main") => TargetKind::Main,
            Some("test") => TargetKind::Test,
            _ => return Err(failure(RUN_INVALID_PARAMS, "The action names no kind.")),
        };
        let path = text("path")
            .filter(|path| safe_document_path(path))
            .ok_or_else(|| failure(RUN_INVALID_PARAMS, "The action names no document path."))?;
        let label = text("label")
            .filter(|label| !label.is_empty())
            .ok_or_else(|| failure(RUN_INVALID_PARAMS, "The action names no label."))?;
        Ok(Self {
            debug,
            kind,
            path,
            main_class: text("mainClass"),
            project_name: text("projectName"),
            test_identifier: text("testIdentifier"),
            label,
        })
    }
}

fn safe_document_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn invalid_target() -> FunctionError {
    FunctionError::internal("java.run.invalidTarget")
}

impl RunSession {
    pub fn new(handle: BackendHandle, settings: Arc<SettingsSession>) -> Self {
        Self {
            handle,
            settings,
            action_labels: Mutex::new(ActionLabels::for_locale(None)),
            registrations: Mutex::new(HashMap::new()),
            exits: Mutex::default(),
            test_feedback: Mutex::default(),
            action_queries: Mutex::new(HashMap::new()),
        }
    }

    /// Lists the contexts and brings the actions bindings in line with them:
    /// a new context or generation gets a binding, a vanished one loses it.
    ///
    /// Answers the number of contexts whose registration failed. An error is
    /// the failed listing itself, before any binding was touched.
    pub fn sync_contexts(&self) -> Result<u64, SdkError> {
        let host = self.handle.host();
        // Serialize the read with the binding updates: a ready callback can
        // overlap a later workspace or language-server notification.
        let mut registrations = lock(&self.registrations);
        let listed = host.request(LIST_CONTEXTS_METHOD, json!({}))?;
        let contexts = listed
            .get("contexts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut seen = HashSet::new();
        let mut failures = 0;
        for context in &contexts {
            let Ok(reference) = WorkspaceContext::from_value(context) else {
                continue;
            };
            if !self.settings.server_is_running(&reference) {
                continue;
            }
            seen.insert(reference.context_id().to_owned());
            if let Some(existing) = registrations.get(reference.context_id()) {
                if existing.generation == reference.generation() {
                    continue;
                }
                if let Some(stale) = registrations.remove(reference.context_id()) {
                    // The old generation is gone with its binding; a refused
                    // dispose changes nothing.
                    let _ = stale.subscription.dispose();
                }
            }
            let params = json!({
                "id": ACTIONS_BINDING_ID,
                "function": COLLECT_FUNCTION_ID,
                "selector": {"fileExtensions": ["java"], "fileNames": []},
            });
            match host.editor().register_actions(&reference, params) {
                Ok(subscription) => {
                    registrations.insert(
                        reference.context_id().to_owned(),
                        Registration {
                            generation: reference.generation(),
                            subscription,
                        },
                    );
                }
                Err(_) => failures += 1,
            }
        }
        let gone: Vec<String> = registrations
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            if let Some(stale) = registrations.remove(&id) {
                let _ = stale.subscription.dispose();
            }
        }
        lock(&self.action_queries).retain(|id, _| seen.contains(id));
        lock(&self.test_feedback).retain(&seen);
        Ok(failures)
    }

    fn query_started(&self, reference: &WorkspaceContext) -> Option<ActionQueryTicket> {
        let server_generation = self.settings.running_server_generation(reference)?;
        let mut states = lock(&self.action_queries);
        let state = states
            .entry(reference.context_id().to_owned())
            .or_insert_with(|| ActionQueryState {
                context_generation: reference.generation(),
                server_generation,
                retry: ActionQueryRetry::default(),
            });
        if state.context_generation != reference.generation()
            || state.server_generation != server_generation
        {
            *state = ActionQueryState {
                context_generation: reference.generation(),
                server_generation,
                retry: ActionQueryRetry::default(),
            };
        }
        Some(ActionQueryTicket {
            server_generation,
            completed_work: state.retry.completed_work,
        })
    }

    fn query_finished(
        &self,
        reference: &WorkspaceContext,
        ticket: Option<ActionQueryTicket>,
        deferred: bool,
    ) {
        let Some(ticket) = ticket else {
            return;
        };
        if !self
            .settings
            .accepts_server_notification(reference, ticket.server_generation)
        {
            return;
        }
        let (degraded, recovered, refresh, exhausted) = {
            let mut states = lock(&self.action_queries);
            let Some(state) = states.get_mut(reference.context_id()) else {
                return;
            };
            if state.context_generation != reference.generation()
                || state.server_generation != ticket.server_generation
            {
                return;
            }
            if deferred {
                let (first, refresh) = state.retry.defer(ticket.completed_work);
                (first, false, refresh, !refresh && state.retry.exhaustion())
            } else {
                (false, state.retry.succeeded(), false, false)
            }
        };
        // Categories and operation are compile-time constants accepted by the
        // SDK. Recovery is reported once after a complete successful query.
        if degraded {
            let _ = self.handle.diagnostics().degraded(
                COLLECT_FUNCTION_ID,
                RUN_ACTIONS_QUERY_DEFERRED,
                Some(1),
            );
        }
        if exhausted {
            let _ = self.handle.diagnostics().degraded(
                COLLECT_FUNCTION_ID,
                RUN_ACTIONS_QUERY_EXHAUSTED,
                Some(u64::from(MAX_ACTION_QUERY_REFRESHES)),
            );
        }
        if recovered {
            let _ = self.handle.diagnostics().recovered(
                COLLECT_FUNCTION_ID,
                RUN_ACTIONS_QUERY_DEFERRED,
                Some(1),
            );
        }
        if refresh {
            self.refresh_actions(reference.context_id(), &|code, count| {
                let _ = self
                    .handle
                    .diagnostics()
                    .degraded(COLLECT_FUNCTION_ID, code, Some(count));
            });
        }
    }

    fn refresh_actions(&self, context_id: &str, report: &dyn Fn(&str, u64)) {
        if let Some(stale) = lock(&self.registrations).remove(context_id) {
            // log-exempt: expected absence: a removed context already disposed its binding.
            let _ = stale.subscription.dispose();
        }
        self.sync_contexts_reporting(report);
    }

    /// Runs [`Self::sync_contexts`] and reports its failures as `degraded`
    /// facts of the notification operation.
    pub fn sync_contexts_reporting(&self, report: &dyn Fn(&str, u64)) -> bool {
        match self.sync_contexts() {
            Ok(0) => true,
            Ok(failures) => {
                report(RUN_ACTIONS_REGISTRATION_FAILED, failures);
                true
            }
            Err(_) => {
                report(RUN_CONTEXTS_UNAVAILABLE, 1);
                false
            }
        }
    }

    /// Records the UI language before the SDK starts registering actions.
    pub fn set_locale(&self, locale: Option<&str>) {
        *lock(&self.action_labels) = ActionLabels::for_locale(locale);
    }

    /// Refreshes open-document actions after readiness or a JDT project-model
    /// change. Progressive imports can finish additional modules after
    /// ServiceReady, so readiness alone is not the last collection boundary.
    pub fn did_receive_notification(&self, params: &Value, report: &dyn Fn(&str, u64)) {
        let model_changed = action_refresh_context(params);
        let progress = action_progress_notification(params);
        if model_changed.is_none() && progress.is_none() {
            return;
        }
        if params.get("serverID").and_then(Value::as_str) != Some(SERVER_ID) {
            return;
        }
        let Ok(reference) = WorkspaceContext::from_value(&params["context"]) else {
            return;
        };
        let Some(generation) = params.get("generation").and_then(Value::as_u64) else {
            return;
        };
        if !self
            .settings
            .accepts_server_notification(&reference, generation)
        {
            return;
        }
        let (retry, limited) = if let Some((id, complete)) = progress {
            self.query_started(&reference);
            let mut states = lock(&self.action_queries);
            states
                .get_mut(reference.context_id())
                .filter(|state| {
                    state.context_generation == reference.generation()
                        && state.server_generation == generation
                })
                .map_or((false, false), |state| {
                    let was_limited = state.retry.progress_limit;
                    let retry = state.retry.progress(id, complete);
                    (retry, !was_limited && state.retry.progress_limit)
                })
        } else {
            (false, false)
        };
        if limited {
            report(RUN_ACTIONS_PROGRESS_LIMIT, 1);
        }
        if model_changed.is_some() || retry {
            self.refresh_actions(reference.context_id(), report);
        }
    }

    /// The process may exit before the host's launch reply is received.
    pub fn run_did_exit(&self, params: &Value) {
        if let Some(id) = params.get("runID").and_then(Value::as_str) {
            let code = params
                .get("exitCode")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok());
            lock(&self.exits).record(id, code);
        }
    }
}

/// Builds the actions of one `.java` document for the host.
///
/// Answers no actions when the language server is not running or busy: the
/// gutter is empty until it is, and the host collects again on the next edit.
pub fn collect_actions_function(
    session: &RunSession,
    params: Value,
    context: &Context,
) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let reference = workspace_context(context)?;
    let path = params
        .pointer("/document/path")
        .and_then(Value::as_str)
        .filter(|path| safe_document_path(path))
        .ok_or_else(|| failure(RUN_INVALID_PARAMS, "The document has no path."))?;
    let root = workspace_root(context.host(), reference)?;
    let uri = file_uri(&root.join(path))?;
    let host = context.host();
    let ticket = session.query_started(reference);
    let main_outcome = execute_command(
        host,
        reference,
        java_main_methods_command(&uri),
        COLLECT_REQUEST_TIMEOUT_MILLISECONDS,
    );
    context.check_cancelled()?;
    let test_outcome = execute_command(
        host,
        reference,
        java_test_items_command(&uri),
        COLLECT_REQUEST_TIMEOUT_MILLISECONDS,
    );
    let (main_methods, test_items, deferred) =
        combine_collection_outcomes(main_outcome, test_outcome)?;
    session.query_finished(reference, ticket, deferred);
    let methods = normalize_java_main_methods(&main_methods)
        .map(|methods| methods.methods)
        .unwrap_or_default();
    let items = normalize_java_test_items(&test_items)
        .map(|items| items.items)
        .unwrap_or_default();
    let request = JavaRunMarkersRequest {
        main_methods: methods
            .iter()
            .map(|method| MainMethodInput {
                main_class: method.main_class.clone(),
                project_name: method.project_name.clone(),
                range: RangeInput {
                    start_line: method.range.start_line,
                    end_line: Some(method.range.end_line),
                },
            })
            .collect(),
        test_items: items.iter().map(test_item_input).collect(),
        test_cases: lock(&session.test_feedback).cases(reference, path),
    };
    let markers = java_run_markers(request)
        .map_err(|error| failure(RUN_INVALID_PARAMS, error.message))?
        .markers;
    let labels = *lock(&session.action_labels);
    let actions: Vec<Value> = markers
        .iter()
        .take(MAX_ACTIONS)
        .enumerate()
        .map(|(index, marker)| action(index, marker, path, !methods.is_empty(), labels))
        .collect();
    Ok(json!({"actions": actions}))
}

fn test_item_input(item: &CollectedTestItem) -> TestItemInput {
    TestItemInput {
        id: item.id.clone(),
        label: item.label.clone(),
        full_name: item.full_name.clone(),
        test_level: item.test_level,
        range: item.range.as_ref().map(|range| RangeInput {
            start_line: range.start_line,
            end_line: Some(range.end_line),
        }),
        children: item.children.iter().map(test_item_input).collect(),
    }
}

// Only the menu verbs are localized. Reruns and test selection use the
// original marker label and identifiers regardless of the UI language.
#[derive(Clone, Copy)]
struct ActionLabels {
    run: &'static str,
    debug: &'static str,
}

impl ActionLabels {
    fn for_locale(locale: Option<&str>) -> Self {
        let language = locale.unwrap_or_default().trim().split(['-', '_']).next();
        if language.is_some_and(|tag| tag.eq_ignore_ascii_case("zh")) {
            Self {
                run: "运行",
                debug: "调试",
            }
        } else {
            Self {
                run: "Run",
                debug: "Debug",
            }
        }
    }
}

/// One gutter action: `Run` with a `Debug` alternative, on the first column
/// of the declaration line (one-based, half-open).
fn action(
    index: usize,
    marker: &JavaRunMarker,
    path: &str,
    has_main: bool,
    labels: ActionLabels,
) -> Value {
    let line = marker.line + 1;
    let (kind, icon) = match marker.kind {
        JavaRunMarkerKind::Main => (TargetKind::Main, "run"),
        // The toolbar selects the first Run-lane action in source order. A
        // mixed main/test class must keep main as its current-file entry.
        JavaRunMarkerKind::TestClass => {
            (TargetKind::Test, if has_main { "test" } else { "run-all" })
        }
        JavaRunMarkerKind::TestMethod => (TargetKind::Test, "test"),
    };
    let icon = match marker.status {
        JavaRunMarkerStatus::Passed => "test-passed",
        JavaRunMarkerStatus::Failed => "test-failed",
        JavaRunMarkerStatus::Skipped => "test-skipped",
        JavaRunMarkerStatus::None => icon,
    };
    let target = |debug: bool| Target {
        debug,
        kind,
        path: path.to_owned(),
        main_class: marker.main_class.clone(),
        project_name: marker.project_name.clone(),
        test_identifier: marker.test_identifier(true),
        label: marker.label.clone(),
    };
    json!({
        "id": format!("a{index}"),
        "range": {
            "start": {"line": line, "column": 1},
            "end": {"line": line, "column": 1},
        },
        "title": format!("{} '{}'", labels.run, marker.label),
        "icon": icon,
        "invoke": {"functionID": RUN_ACTION_FUNCTION_ID, "params": target(false).to_value()},
        "alternatives": [{
            "id": "debug",
            "title": format!("{} '{}'", labels.debug, marker.label),
            "icon": "debug",
            "invoke": {"functionID": RUN_ACTION_FUNCTION_ID, "params": target(true).to_value()},
        }],
    })
}

/// Runs a click on an action: the host passes the action's params as `data`.
pub fn run_action_function(
    session: &RunSession,
    params: Value,
    context: &Context,
) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let data = params
        .get("data")
        .filter(|data| data.is_object())
        .ok_or_else(|| failure(RUN_INVALID_PARAMS, "The click carries no action data."))?;
    let target = Target::from_value(data)?;
    let reference = workspace_context(context)?;
    let host = context.host();
    let snapshot = host
        .documents()
        .get_snapshot(reference, json!({"documentID": params["documentID"]}))?;
    if snapshot["document"]["path"] != target.path
        || snapshot["document"]["version"] != params["expectedVersion"]
    {
        return Err(invalid_target());
    }
    require_action(&collect_actions_function(session, snapshot, context)?, data)?;
    host.request(
        "lithe/host/documents/save",
        json!({"context": reference.to_value(),
        "documentID": params["documentID"], "expectedVersion": params["expectedVersion"]}),
    )?;
    start(&target, context)
}

// The target must still be one of the current actions offered by JDT. Neither
// an old title selection nor an editor click can supply new launch arguments.
fn require_action(actions: &Value, data: &Value) -> Result<(), FunctionError> {
    let valid = actions["actions"].as_array().is_some_and(|actions| {
        actions.iter().any(|action| {
            action["invoke"]["params"] == *data
                || action["alternatives"].as_array().is_some_and(|choices| {
                    choices
                        .iter()
                        .any(|choice| choice["invoke"]["params"] == *data)
                })
        })
    });
    if !valid {
        return Err(invalid_target());
    }
    Ok(())
}

/// Revalidates a previous target. An open editor retains its normal version
/// check and save path. For a closed editor, query the same language server
/// against the file on disk without opening or saving an unrelated document.
pub fn rerun_function(
    session: &RunSession,
    params: Value,
    context: &Context,
) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let target = Target::from_value(&params)?;
    let reference = workspace_context(context)?;
    let documents = context.host().documents().list(reference)?;
    let open = documents["documents"]
        .as_array()
        .ok_or_else(invalid_target)?;
    if let Some(document) = open.iter().find(|document| document["path"] == target.path) {
        return run_action_function(
            session,
            json!({
                "documentID": document["documentID"],
                "expectedVersion": document["version"], "data": params
            }),
            context,
        );
    }
    let root = dunce::canonicalize(workspace_root(context.host(), reference)?)
        .map_err(|_| invalid_target())?;
    let file = dunce::canonicalize(root.join(&target.path)).map_err(|_| invalid_target())?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(invalid_target());
    }
    let actions =
        collect_actions_function(session, json!({"document":{"path":target.path}}), context)?;
    require_action(&actions, &params)?;
    start(&target, context)
}

/// Prepares the process of a target and asks the host to start it.
fn start(target: &Target, context: &Context) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let reference = workspace_context(context)?;
    let host = context.host();
    if target.kind == TargetKind::Test {
        host.request(
            "lithe/host/tests/start",
            json!({
                "context":reference.to_value(),
                "runner":TEST_RUNNER_FUNCTION_ID,
                "onFinish":TEST_FINISHED_FUNCTION_ID,
                "filters":["suite","case"],
                "data":target.to_value()
            }),
        )?;
    } else {
        let root = workspace_root(host, reference)?;
        let process = main_process(host, reference, &root, target)?;
        start_process(target, process, &root, context, None)?;
    }
    Ok(Value::Null)
}

fn start_process(
    target: &Target,
    mut process: Process,
    root: &Path,
    context: &Context,
    test_run_id: Option<&str>,
) -> Result<String, FunctionError> {
    context.check_cancelled()?;
    let reference = workspace_context(context)?;
    let host = context.host();
    let debug_port = if target.debug {
        Some(free_port()?)
    } else {
        None
    };
    let (arguments, temporary_files) = prepared_arguments(&mut process, root, debug_port)?;
    let mut params = json!({
        "context": reference.to_value(),
        "label": target.label,
        "process": {
            "executable": {"kind": "tool", "tool": RUN_TOOL},
            "arguments": arguments,
            "workingDirectory": process.working_directory,
            "environment": {},
        },
        "rerun": target.rerun(),
    });
    if !temporary_files.is_empty() {
        params["temporaryFiles"] = Value::Array(temporary_files);
    }
    if let Some(port) = debug_port {
        params["debug"] = json!({
            "configurationType": DEBUG_CONFIGURATION_TYPE,
            "target": {"kind": "connection", "port": port},
        });
    }
    if let Some(id) = test_run_id {
        params["testRunID"] = json!(id);
    }
    let started = host.request(RUN_START_METHOD, params).map_err(|error| {
        map_sdk_error(
            error.code(),
            error.rpc_code(),
            error.message(),
            RUN_HOST_REJECTED,
        )
    })?;
    started
        .get("runID")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| failure(RUN_HOST_REJECTED, "The host returned no run ID."))
}

// Refuse launching stale bytecode when JDT reports compiler errors, a builder
// failure, or an interrupted build.
fn require_successful_build(build: &Value) -> Result<(), FunctionError> {
    let outcome = java_build_outcome(Some(build));
    match outcome {
        JavaBuildOutcome::Succeeded => Ok(()),
        JavaBuildOutcome::Cancelled => Err(FunctionError::Cancelled),
        JavaBuildOutcome::CompilationErrors => {
            let message = java_build_failure(outcome)
                .map(|(_, message)| message)
                .unwrap_or("The Java project build reported compilation errors.");
            Err(failure(RUN_BUILD_COMPILATION_ERRORS, message))
        }
        JavaBuildOutcome::Failed => {
            let message = java_build_failure(outcome)
                .map(|(_, message)| message)
                .unwrap_or("The Java language service could not complete the project build.");
            Err(failure(RUN_BUILD_FAILED, message))
        }
        JavaBuildOutcome::Unrecognized => {
            let message = java_build_failure(outcome)
                .map(|(_, message)| message)
                .unwrap_or("The Java language service returned an unknown project build status.");
            Err(failure(RUN_LANGUAGE_SERVER_FAILED, message))
        }
    }
}

/// The `java` arguments and working directory of one launch.
struct Process {
    arguments: Vec<String>,
    /// Workspace-relative; `.` is the first folder itself.
    working_directory: String,
}

/// Adapts Java arguments to the host's temporary-file contract.
fn prepared_arguments(
    process: &mut Process,
    root: &Path,
    debug_port: Option<u16>,
) -> Result<(Vec<String>, Vec<Value>), FunctionError> {
    process.arguments = with_utf8_encoding(std::mem::take(&mut process.arguments));
    if let Some(port) = debug_port {
        // The agent goes first so it applies before any other VM argument;
        // Spring DevTools restarts would detach the debugger, so they are off.
        let mut arguments = vec![
            format!(
                "-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=localhost:{port}"
            ),
            "-Dspring.devtools.restart.enabled=false".to_owned(),
        ];
        arguments.append(&mut process.arguments);
        process.arguments = arguments;
    }
    run_arguments(process, root, cfg!(windows))
}

fn run_arguments(
    process: &Process,
    root: &Path,
    windows: bool,
) -> Result<(Vec<String>, Vec<Value>), FunctionError> {
    if !windows {
        return Ok((process.arguments.clone(), Vec::new()));
    }
    let working_directory = root.join(&process.working_directory);
    let plan = plan_manifest_classpath_launch(
        ClasspathJarRequest {
            executable: "java.exe",
            arguments: &process.arguments,
            working_directory: &working_directory.to_string_lossy(),
            classpath_jar_path: Path::new("${temporaryFile:classpath.jar}"),
            limit: None,
            java_feature_version: None,
            style: ClasspathStyle::Windows,
        },
        |path| Path::new(path).is_dir(),
    );
    let ClasspathJarPlan::ClasspathJar {
        arguments,
        manifest,
    } = plan
    else {
        return Ok((process.arguments.clone(), Vec::new()));
    };
    let bytes = manifest_jar(&manifest)
        .map_err(|error| failure(RUN_CLASSPATH_FAILED, error.to_string()))?;
    Ok((
        arguments,
        vec![json!({"name": "classpath.jar", "base64": BASE64.encode(bytes)})],
    ))
}

/// The host writes these bytes under its scratch directory and removes them
/// with the run, including failure and cancellation. No plugin file is changed.
fn manifest_jar(manifest: &str) -> Result<Vec<u8>, zip::result::ZipError> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    archive.start_file(
        "META-INF/MANIFEST.MF",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )?;
    archive.write_all(manifest.as_bytes())?;
    Ok(archive.finish()?.into_inner())
}

/// Builds the project before resolving main-class or test runner classpaths.
fn build_workspace(
    host: &Host,
    reference: &WorkspaceContext,
    file_path: &Path,
    project_name: Option<&str>,
    main_class: Option<&str>,
) -> Result<(), FunctionError> {
    let mut build_request = json!({
        "filePath": file_path.to_string_lossy(),
        "isFullBuild": false,
    });
    if let Some(main_class) = main_class.filter(|class| !class.is_empty()) {
        build_request["mainClass"] = json!(main_class);
    }
    if let Some(project) = project_name.filter(|project| !project.is_empty()) {
        build_request["projectName"] = json!(project);
    }
    let build = execute_command(
        host,
        reference,
        json!({"command": BUILD_WORKSPACE_COMMAND, "arguments": [build_request.to_string()]}),
        LAUNCH_REQUEST_TIMEOUT_MILLISECONDS,
    )
    .map_err(language_server_failed)?;
    require_successful_build(&build)
}

/// Builds the workspace and resolves the classpath of a main class.
fn main_process(
    host: &Host,
    reference: &WorkspaceContext,
    root: &Path,
    target: &Target,
) -> Result<Process, FunctionError> {
    let main_class = target
        .main_class
        .as_deref()
        .filter(|class| !class.is_empty())
        .ok_or_else(|| failure(RUN_INVALID_PARAMS, "The action names no main class."))?;
    let file_path = root.join(&target.path);
    build_workspace(
        host,
        reference,
        &file_path,
        target.project_name.as_deref(),
        Some(main_class),
    )?;
    let classpath = execute_command(
        host,
        reference,
        json!({
            "command": RESOLVE_CLASSPATH_COMMAND,
            "arguments": [main_class, target.project_name.clone().unwrap_or_default()],
        }),
        LAUNCH_REQUEST_TIMEOUT_MILLISECONDS,
    )
    .map_err(language_server_failed)?;
    let paths = |index: usize| -> Vec<String> {
        classpath
            .get(index)
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut module_paths = paths(0);
    let mut class_paths = paths(1);
    lithe_java_domain::execution::complete_module_path(
        main_class,
        &mut module_paths,
        &mut class_paths,
    );
    if module_paths.is_empty() && class_paths.is_empty() {
        return Err(failure(
            RUN_LANGUAGE_SERVER_FAILED,
            "The classpath of the main class could not be resolved.",
        ));
    }
    let mut arguments = Vec::new();
    if !module_paths.is_empty() {
        arguments.push("--module-path".to_owned());
        // The Windows Java launcher can replace non-ANSI characters with
        // question marks. Resolve project outputs from the launch directory.
        if cfg!(windows) {
            for entry in &mut module_paths {
                if let Ok(relative) = Path::new(entry).strip_prefix(root) {
                    *entry = if relative.as_os_str().is_empty() {
                        ".".to_owned()
                    } else {
                        relative.to_string_lossy().into_owned()
                    };
                }
            }
        }
        arguments.push(module_paths.join(PATH_SEPARATOR));
    }
    if !class_paths.is_empty() {
        arguments.push("-cp".to_owned());
        arguments.push(class_paths.join(PATH_SEPARATOR));
    }
    // JDT reports a JPMS entry as module/binary.name. Without --module
    // the VM treats the slash as a package separator and fails to load it.
    if main_class.contains('/') {
        arguments.push("--module".to_owned());
    }
    arguments.push(main_class.to_owned());
    Ok(Process {
        arguments,
        working_directory: ".".to_owned(),
    })
}

/// Run only the verified JDT selection with the currently open report port.
fn test_process(
    host: &Host,
    reference: &WorkspaceContext,
    root: &Path,
    target: &Target,
    items: &[JavaTestItem],
    port: u16,
) -> Result<Process, FunctionError> {
    let file_path = root.join(&target.path);
    let file_name = file_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let plan =
        jdt_test_items::plan_debug_launch(items, &file_name, target.test_identifier.as_deref())
            .map_err(|error| failure(RUN_NO_TESTS, error.message))?;
    build_workspace(
        host,
        reference,
        &file_path,
        Some(plan.project_name.as_str()),
        None,
    )?;
    let launch = execute_command(
        host,
        reference,
        json!({"command": LAUNCH_ARGUMENTS_COMMAND, "arguments": [plan.launch_arguments_request()]}),
        LAUNCH_REQUEST_TIMEOUT_MILLISECONDS,
    )
    .map_err(language_server_failed)?;
    let launch = jdt_test_items::parse_launch_arguments(&launch)
        .map_err(|error| failure(RUN_LANGUAGE_SERVER_FAILED, error.message))?;
    let testng_runner = testng_runner_path();
    let debug_target = jdt_test_items::debug_launch_target(
        &file_path.to_string_lossy(),
        &file_name,
        plan,
        launch,
        testng_runner.as_deref(),
    )
    .map_err(|error| failure(RUN_LANGUAGE_SERVER_FAILED, error.message))?;
    let working_directory = relative_working_directory(root, &debug_target.working_directory)?;
    let launch = java_test_process_launch(debug_target.launch_request(port))
        .map_err(|error| failure(RUN_INVALID_PARAMS, error.message))?;
    let arguments = process_launch_arguments(&launch);
    Ok(Process {
        arguments,
        working_directory,
    })
}

/// JDT's wire ranges and string-valued levels must pass through the same
/// normalizer as gutter discovery before the typed launch planner reads them.
fn launch_test_items(found: &Value) -> Result<Vec<JavaTestItem>, FunctionError> {
    let normalized = normalize_java_test_items(found).ok_or_else(|| {
        failure(
            RUN_LANGUAGE_SERVER_FAILED,
            "The test items answered an unexpected shape.",
        )
    })?;
    serde_json::from_value(serde_json::to_value(normalized.items).map_err(|_| {
        failure(
            RUN_LANGUAGE_SERVER_FAILED,
            "The test items could not be normalized.",
        )
    })?)
    .map_err(|_| {
        failure(
            RUN_LANGUAGE_SERVER_FAILED,
            "The test items could not be normalized.",
        )
    })
}

/// Turns the typed launch parameters the domain produces into `java`
/// arguments: VM arguments, module path, classpath, main class, program
/// arguments.
fn process_launch_arguments(launch: &JavaTestProcessLaunch) -> Vec<String> {
    let mut arguments = launch.vm_arguments.clone();
    if !launch.module_paths.is_empty() {
        arguments.push("--module-path".to_owned());
        arguments.push(launch.module_paths.join(PATH_SEPARATOR));
    }
    if !launch.class_paths.is_empty() {
        arguments.push("-cp".to_owned());
        arguments.push(launch.class_paths.join(PATH_SEPARATOR));
    }
    arguments.push(launch.main_class.clone());
    arguments.extend(launch.program_arguments.iter().cloned());
    arguments
}

/// The TestNG runner shipped in the package, when it is there.
fn testng_runner_path() -> Option<String> {
    let path = launch::package_root().ok()?.join(TEST_RUNNER);
    path.is_file().then(|| path.to_string_lossy().into_owned())
}

/// Maps the absolute working directory JDT LS answers to the
/// workspace-relative form `run/start` accepts. Resolve both paths before
/// comparing them, including Windows drive casing, verbatim paths and links.
fn relative_working_directory(
    root: &Path,
    working_directory: &str,
) -> Result<String, FunctionError> {
    let root = dunce::canonicalize(root).map_err(|_| invalid_target())?;
    let directory = dunce::canonicalize(working_directory).map_err(|_| invalid_target())?;
    if !directory.is_dir() {
        return Err(invalid_target());
    }
    let relative = directory.strip_prefix(root).map_err(|_| invalid_target())?;
    if relative.as_os_str().is_empty() {
        return Ok(".".to_owned());
    }
    let relative = relative
        .to_str()
        .ok_or_else(invalid_target)?
        .replace('\\', "/");
    if !safe_document_path(&relative) {
        return Err(invalid_target());
    }
    Ok(relative)
}

/// Runs one JDT LS command through the host and answers its `result`.
fn execute_command(
    host: &Host,
    reference: &WorkspaceContext,
    command: Value,
    timeout_milliseconds: u64,
) -> Result<Value, SdkError> {
    let answer = host.request(
        REQUEST_METHOD,
        json!({
            "context": reference.to_value(),
            "serverID": SERVER_ID,
            "method": EXECUTE_COMMAND,
            "params": command,
            "timeoutMilliseconds": timeout_milliseconds,
        }),
    )?;
    Ok(answer.get("value").cloned().unwrap_or(Value::Null))
}

/// A host failure collection should answer with no actions rather than fail:
/// the server is not running yet, is busy, or the request timed out.
fn is_transient_code(code: &str) -> bool {
    matches!(
        code,
        "plugin.host.languageServerUnavailable"
            | "plugin.host.busy"
            | "plugin.host.timeout"
            | "plugin.host.cancelled"
            | "plugin.host.languageServerError"
    )
}

/// Combines independent `resolveMainMethod` and `findTestTypesAndMethods`
/// outcomes so a transient warm-up error on one query does not suppress markers
/// already discovered by the other.
fn combine_collection_outcomes(
    main_outcome: Result<Value, SdkError>,
    test_outcome: Result<Value, SdkError>,
) -> Result<(Value, Value, bool), FunctionError> {
    combine_collection_outcomes_with(
        main_outcome,
        test_outcome,
        SdkError::code,
        language_server_failed,
    )
}

fn combine_collection_outcomes_with<E>(
    main_outcome: Result<Value, E>,
    test_outcome: Result<Value, E>,
    code_of: impl Fn(&E) -> &str,
    map_error: impl FnOnce(E) -> FunctionError,
) -> Result<(Value, Value, bool), FunctionError> {
    let mut deferred = false;
    let mut first_error = None;
    let mut main_ok = false;
    let mut test_ok = false;
    let main_value = match main_outcome {
        Ok(value) => {
            main_ok = true;
            value
        }
        Err(error) if is_transient_code(code_of(&error)) => {
            deferred = true;
            Value::Null
        }
        Err(error) => {
            first_error.get_or_insert(error);
            Value::Null
        }
    };
    let test_value = match test_outcome {
        Ok(value) => {
            test_ok = true;
            value
        }
        Err(error) if is_transient_code(code_of(&error)) => {
            deferred = true;
            Value::Null
        }
        Err(error) => {
            first_error.get_or_insert(error);
            Value::Null
        }
    };
    if !main_ok && !test_ok {
        if let Some(error) = first_error {
            return Err(map_error(error));
        }
    }
    Ok((main_value, test_value, deferred))
}

fn is_cancelled_sdk_error(code: &str, rpc_code: Option<i64>) -> bool {
    matches!(code, sdk_codes::CALL_CANCELLED | "plugin.host.cancelled") || rpc_code == Some(-32800)
}

fn map_sdk_error(
    code: &str,
    rpc_code: Option<i64>,
    message: &str,
    plugin_code: &'static str,
) -> FunctionError {
    if is_cancelled_sdk_error(code, rpc_code) {
        return FunctionError::Cancelled;
    }
    failure(plugin_code, message.to_owned())
}

fn language_server_failed(error: SdkError) -> FunctionError {
    map_sdk_error(
        error.code(),
        error.rpc_code(),
        error.message(),
        RUN_LANGUAGE_SERVER_FAILED,
    )
}

fn workspace_context(context: &Context) -> Result<&WorkspaceContext, FunctionError> {
    context
        .workspace_context()
        .ok_or_else(|| failure(RUN_CONTEXT_MISSING, "The call names no workspace."))
}

/// The local path of the workspace's first folder.
fn workspace_root(host: &Host, reference: &WorkspaceContext) -> Result<PathBuf, FunctionError> {
    let context = host.workspace().get_context(reference)?;
    if context["authority"]["kind"] != "local"
        || context["folders"]
            .as_array()
            .is_none_or(|folders| folders.len() != 1)
    {
        return Err(invalid_target());
    }
    context
        .pointer("/folders/0/path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            failure(
                RUN_WORKSPACE_UNAVAILABLE,
                "The workspace has no local folder.",
            )
        })
}

/// A free loopback port for the debug agent; the port is released before
/// the JVM binds it, which is the usual race every debugger accepts.
fn free_port() -> Result<u16, FunctionError> {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| failure(RUN_PORT_UNAVAILABLE, error.to_string()))
}

/// `file:` URI of an absolute path, percent-encoding what RFC 3986 reserves.
pub(crate) fn file_uri(path: &Path) -> Result<String, PluginError> {
    // The URL crate owns drive letters, UNC, verbatim prefixes and escaping.
    // Reject paths it cannot represent instead of silently changing characters.
    url::Url::from_file_path(path)
        .map(String::from)
        .map_err(|()| {
            PluginError::new(
                RUN_INVALID_PARAMS,
                "The file path must be an absolute native path.",
            )
        })
}

/// Path separator of the `-cp` and `--module-path` values.
const PATH_SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

fn failure(code: &'static str, message: impl Into<String>) -> FunctionError {
    PluginError::new(code, message).into()
}

/// The context of a JDT readiness or project/classpath change. Other semantic
/// notifications do not invalidate run markers. Accept both upstream enum
/// names and their published numeric values without inspecting project data.
fn action_progress_notification(params: &Value) -> Option<(&str, bool)> {
    if params.get("method").and_then(Value::as_str) != Some("language/progressReport") {
        return None;
    }
    let id = params
        .pointer("/params/id")?
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)?;
    Some((id, params.pointer("/params/complete")?.as_bool()?))
}

pub(crate) fn action_refresh_context(params: &Value) -> Option<String> {
    if params.get("serverID").and_then(Value::as_str) != Some(SERVER_ID) {
        return None;
    }
    let refresh = match params.get("method").and_then(Value::as_str) {
        Some(LANGUAGE_STATUS_METHOD) => {
            params.pointer("/params/type").and_then(Value::as_str) == Some(SERVICE_READY_TYPE)
        }
        Some("language/eventNotification") => {
            let event = &params["params"]["eventType"];
            matches!(
                event.as_str(),
                Some("ClasspathUpdated" | "ProjectsImported" | "ProjectsDeleted")
            ) || matches!(event.as_u64(), Some(100 | 200 | 210))
        }
        _ => false,
    };
    if !refresh {
        return None;
    }
    WorkspaceContext::from_value(&params["context"])
        .ok()
        .map(|reference| reference.context_id().to_owned())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The text encodings every launch fixes to UTF-8, as IntelliJ IDEA does.
///
/// Before Java 18 the JVM reads files with the platform charset, which on a
/// Chinese Windows is GBK: a Spring application then fails to parse its UTF-8
/// YAML (`MalformedInputException`) although it starts from IDEA. The host's
/// Run window decodes the process output as UTF-8, so the console streams are
/// fixed as well. A property the launch already sets is left alone.
const UTF8_ENCODING_PROPERTIES: [&str; 3] = [
    "file.encoding",
    "sun.stdout.encoding",
    "sun.stderr.encoding",
];

/// Puts the UTF-8 encoding properties ahead of the launch's own arguments,
/// skipping any the arguments already define.
fn with_utf8_encoding(arguments: Vec<String>) -> Vec<String> {
    let mut prepared: Vec<String> = UTF8_ENCODING_PROPERTIES
        .iter()
        .filter(|property| {
            let prefix = format!("-D{property}=");
            !arguments
                .iter()
                .any(|argument| argument.starts_with(&prefix))
        })
        .map(|property| format!("-D{property}=UTF-8"))
        .collect();
    prepared.extend(arguments);
    prepared
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithe_java_domain::lsp::languages::JavaRunMarkerStatus;

    #[test]
    fn launches_read_and_print_text_as_utf8_before_the_main_class() {
        let arguments = with_utf8_encoding(vec![
            "--module-path".to_owned(),
            "mods".to_owned(),
            "-cp".to_owned(),
            "classes".to_owned(),
            "example.Main".to_owned(),
        ]);
        assert_eq!(
            arguments,
            [
                "-Dfile.encoding=UTF-8",
                "-Dsun.stdout.encoding=UTF-8",
                "-Dsun.stderr.encoding=UTF-8",
                "--module-path",
                "mods",
                "-cp",
                "classes",
                "example.Main",
            ]
        );
    }

    #[test]
    fn an_encoding_the_launch_already_sets_is_kept() {
        let arguments = with_utf8_encoding(vec![
            "-Dfile.encoding=GBK".to_owned(),
            "-Dsun.stdout.encoding=UTF-8".to_owned(),
            "example.Main".to_owned(),
        ]);
        assert_eq!(
            arguments,
            [
                "-Dsun.stderr.encoding=UTF-8",
                "-Dfile.encoding=GBK",
                "-Dsun.stdout.encoding=UTF-8",
                "example.Main",
            ]
        );
    }

    #[test]
    fn a_deferred_query_retries_at_a_work_boundary_in_either_order() {
        let mut retry = ActionQueryRetry::default();
        assert_eq!(retry.defer(0), (true, false));
        assert!(retry.work_completed());
        assert!(
            !retry.work_completed(),
            "one boundary consumes the pending retry"
        );
        assert!(retry.succeeded(), "report recovery once");
        assert!(!retry.succeeded());

        let start = retry.completed_work;
        assert!(!retry.work_completed());
        assert_eq!(
            retry.defer(start),
            (true, true),
            "completion raced the timeout"
        );
        assert!(!retry.work_completed());
        assert_eq!(retry.defer(retry.completed_work), (false, false));
        assert!(retry.work_completed());
    }

    #[test]
    fn automatic_query_recovery_has_a_budget_and_success_rearms_it() {
        let mut retry = ActionQueryRetry::default();
        for _ in 0..MAX_ACTION_QUERY_REFRESHES {
            assert!(!retry.defer(retry.completed_work).1);
            assert!(retry.work_completed());
        }
        assert!(!retry.defer(retry.completed_work).1);
        assert!(
            !retry.work_completed(),
            "no retry loop if JDT keeps timing out"
        );
        assert!(retry.succeeded());
        assert!(!retry.defer(retry.completed_work).1);
        assert!(retry.work_completed());
    }

    #[test]
    fn indexing_is_not_retried_when_an_unrelated_job_ends() {
        let mut retry = ActionQueryRetry::default();
        assert!(!retry.progress("index", false));
        assert_eq!(retry.defer(0), (true, false));
        assert!(!retry.progress("build", false));
        assert!(!retry.progress("build", true));
        assert!(!retry.defer(0).1, "still busy indexing");
        assert!(retry.progress("index", true));
        assert!(
            !retry.progress("index", true),
            "duplicate completion does not refresh"
        );
    }

    #[test]
    fn completed_progress_cannot_be_resurrected_by_a_late_worker() {
        let mut retry = ActionQueryRetry::default();
        // SDK notification workers can acquire the lock in a different order
        // from the wire: an earlier running update may follow completion.
        assert!(!retry.progress("build", true));
        assert!(!retry.progress("build", false));
        assert!(!retry.progress("index", false));
        assert_eq!(retry.defer(retry.completed_work), (true, false));
        assert!(
            retry.progress("index", true),
            "late build update must not block recovery"
        );
        let completed = retry.completed_work;
        assert!(!retry.progress("index", true));
        assert_eq!(
            retry.completed_work, completed,
            "duplicate completion is not new work"
        );
    }

    #[test]
    fn terminal_progress_history_is_bounded_and_keeps_recent_jobs() {
        let mut retry = ActionQueryRetry::default();
        for id in 0..MAX_COMPLETED_ACTION_PROGRESS_JOBS * 2 {
            retry.progress(&id.to_string(), true);
        }
        assert_eq!(
            retry.completed_jobs.len(),
            MAX_COMPLETED_ACTION_PROGRESS_JOBS
        );
        let recent = (MAX_COMPLETED_ACTION_PROGRESS_JOBS * 2 - 1).to_string();
        let completed = retry.completed_work;
        retry.progress(&recent, false);
        retry.progress(&recent, true);
        assert!(retry.active_work.is_empty());
        assert_eq!(retry.completed_work, completed);
    }

    #[test]
    fn progress_bookkeeping_is_bounded_and_malformed_events_do_not_recover() {
        let mut retry = ActionQueryRetry::default();
        for id in 0..MAX_ACTION_PROGRESS_JOBS + 1 {
            retry.progress(&id.to_string(), false);
        }
        assert_eq!(retry.active_work.len(), MAX_ACTION_PROGRESS_JOBS);
        assert!(retry.progress_limit);
        for value in [
            json!({"method":"$/progress","params":{"value":{"kind":"end"}}}),
            json!({"method":"language/progressReport","params":{"complete":true}}),
        ] {
            assert!(action_progress_notification(&value).is_none());
        }
        assert_eq!(
            action_progress_notification(
                &json!({"method":"language/progressReport","params":{"id":"index","complete":true}})
            ),
            Some(("index", true))
        );
    }

    #[test]
    fn compiler_errors_do_not_launch_previous_bytecode() {
        for succeeded in [json!(1), json!("1"), json!("SUCCEED")] {
            assert!(
                require_successful_build(&succeeded).is_ok(),
                "{succeeded} should succeed"
            );
        }
        for compilation_error in [json!(2), json!("2"), json!("WITH_ERROR"), json!(100)] {
            match require_successful_build(&compilation_error) {
                Err(FunctionError::Plugin(error)) => {
                    assert_eq!(
                        error.code(),
                        RUN_BUILD_COMPILATION_ERRORS,
                        "{compilation_error}"
                    );
                    assert!(error.message().contains("compilation errors"), "{error}");
                }
                other => panic!("{compilation_error} mapped to {other:?}"),
            }
        }
        for failed in [json!(0), json!("0"), json!("FAILED")] {
            match require_successful_build(&failed) {
                Err(FunctionError::Plugin(error)) => {
                    assert_eq!(error.code(), RUN_BUILD_FAILED, "{failed}");
                    assert!(
                        !error.message().to_ascii_lowercase().contains("cancelled"),
                        "builder failure must not claim cancellation: {error}"
                    );
                }
                other => panic!("{failed} mapped to {other:?}"),
            }
        }
        for cancelled in [json!(3), json!("3"), json!("CANCELLED")] {
            assert!(
                matches!(
                    require_successful_build(&cancelled),
                    Err(FunctionError::Cancelled)
                ),
                "{cancelled} should map to FunctionError::Cancelled"
            );
        }
        for unknown in [json!(99), Value::Null, json!("UNEXPECTED")] {
            match require_successful_build(&unknown) {
                Err(FunctionError::Plugin(error)) => {
                    assert_eq!(error.code(), RUN_LANGUAGE_SERVER_FAILED, "{unknown}");
                }
                other => panic!("{unknown} mapped to {other:?}"),
            }
        }
    }

    #[test]
    fn host_cancellation_propagates_as_function_cancelled() {
        assert!(matches!(
            map_sdk_error(
                sdk_codes::CALL_CANCELLED,
                None,
                "cancelled locally",
                RUN_LANGUAGE_SERVER_FAILED,
            ),
            FunctionError::Cancelled
        ));
        assert!(matches!(
            map_sdk_error(
                "plugin.host.cancelled",
                Some(-32800),
                "cancelled by host",
                RUN_LANGUAGE_SERVER_FAILED,
            ),
            FunctionError::Cancelled
        ));
        assert!(matches!(
            map_sdk_error(
                "plugin.host.failed",
                Some(-32800),
                "cancelled rpc code",
                RUN_HOST_REJECTED,
            ),
            FunctionError::Cancelled
        ));
        match map_sdk_error(
            "plugin.host.timeout",
            Some(-32013),
            "timed out",
            RUN_LANGUAGE_SERVER_FAILED,
        ) {
            FunctionError::Plugin(error) => {
                assert_eq!(error.code(), RUN_LANGUAGE_SERVER_FAILED);
                assert_eq!(error.message(), "timed out");
            }
            other => panic!("timeout mapped to {other:?}"),
        }
        match map_sdk_error(
            "plugin.host.failed",
            Some(-32000),
            "refused",
            RUN_HOST_REJECTED,
        ) {
            FunctionError::Plugin(error) => {
                assert_eq!(error.code(), RUN_HOST_REJECTED);
                assert_eq!(error.message(), "refused");
            }
            other => panic!("host rejection mapped to {other:?}"),
        }
    }

    #[test]
    fn test_launch_uses_the_same_jdt_wire_normalization_as_discovery() {
        let raw = json!([{
            "id": "class", "label": "RunSpec", "fullName": "demo.RunSpec",
            "projectName": "RunActions", "testKind": "0", "testLevel": "5",
            "children": [{
                "id": "method", "label": "selected()", "fullName": "demo.RunSpec#selected()",
                "projectName": "RunActions", "testKind": "0", "testLevel": "6",
                "jdtHandler": "=RunActions/src<demo{RunSpec.java[RunSpec~selected",
                "range": {"start": {"line": 6, "character": 4}, "end": {"line": 6, "character": 30}}
            }]
        }]);
        let items = launch_test_items(&raw).unwrap();
        assert_eq!(items[0].children[0].range.as_ref().unwrap().start_line, 6);
        let plan =
            jdt_test_items::plan_debug_launch(&items, "RunSpec.java", Some("method")).unwrap();
        assert_eq!(plan.project_name, "RunActions");
        assert!(launch_test_items(&json!({"broken": true})).is_err());
    }

    #[test]
    fn a_service_ready_status_of_the_java_server_names_its_context() {
        let ready = json!({
            "context": {"contextID": "ctx-1", "generation": 3},
            "serverID": SERVER_ID,
            "generation": 2,
            "method": LANGUAGE_STATUS_METHOD,
            "params": {"type": SERVICE_READY_TYPE, "message": "ServiceReady"},
        });
        assert_eq!(action_refresh_context(&ready).as_deref(), Some("ctx-1"));
        let mut other_server = ready.clone();
        other_server["serverID"] = json!("kotlin");
        let mut other_method = ready.clone();
        other_method["method"] = json!("language/progressReport");
        let mut starting = ready.clone();
        starting["params"]["type"] = json!("Starting");
        let mut no_params = ready.clone();
        no_params.as_object_mut().unwrap().remove("params");
        let mut no_context = ready.clone();
        no_context.as_object_mut().unwrap().remove("context");
        for value in [other_server, other_method, starting, no_params, no_context] {
            assert_eq!(action_refresh_context(&value), None, "{value}");
        }
    }

    #[test]
    fn progressive_import_and_classpath_changes_refresh_actions() {
        for event in [
            json!("ProjectsImported"),
            json!("ClasspathUpdated"),
            json!("ProjectsDeleted"),
            json!(100),
            json!(200),
            json!(210),
        ] {
            let notification = json!({
                "context": {"contextID":"ctx-1", "generation":1},
                "serverID":SERVER_ID, "generation":1,
                "method":"language/eventNotification", "params":{"eventType":event, "data":[]},
            });
            assert_eq!(
                action_refresh_context(&notification).as_deref(),
                Some("ctx-1"),
                "{event}"
            );
        }
    }

    #[test]
    fn a_target_round_trips_through_its_params() {
        let target = Target {
            debug: true,
            kind: TargetKind::Test,
            path: "src/test/java/OrderTest.java".into(),
            main_class: None,
            project_name: Some("shop".into()),
            test_identifier: Some("item-1".into()),
            label: "OrderTest".into(),
        };
        assert_eq!(Target::from_value(&target.to_value()).unwrap(), target);
    }

    #[test]
    fn a_target_without_mode_or_path_is_invalid() {
        for value in [
            json!({"kind": "main", "path": "A.java", "label": "A"}),
            json!({"mode": "run", "kind": "main", "label": "A"}),
            json!({"mode": "step", "kind": "main", "path": "A.java", "label": "A"}),
        ] {
            match Target::from_value(&value) {
                Err(FunctionError::Plugin(error)) => assert_eq!(error.code(), RUN_INVALID_PARAMS),
                other => panic!("{value} was accepted: {other:?}"),
            }
        }
    }

    #[test]
    fn every_marker_becomes_a_run_action_with_a_debug_alternative() {
        let marker = JavaRunMarker {
            line: 4,
            end_line: 9,
            kind: JavaRunMarkerKind::Main,
            label: "App.main()".into(),
            main_class: Some("com.example.App".into()),
            project_name: Some("app".into()),
            test_class: None,
            test_method: None,
            test_item_id: None,
            status: JavaRunMarkerStatus::None,
        };
        let path = "src/main/java/com/example/App.java";
        let project_action =
            |locale| action(0, &marker, path, true, ActionLabels::for_locale(locale));
        let action = project_action(None);
        assert_eq!(action["title"], "Run 'App.main()'");
        assert_eq!(action["alternatives"][0]["title"], "Debug 'App.main()'");
        for locale in ["en-US", "", "de", "zho"] {
            assert_eq!(project_action(Some(locale)), action);
        }
        for locale in ["zh", "zh-Hans", "ZH-cn", "zh_TW"] {
            let localized = project_action(Some(locale));
            assert_eq!(localized["title"], "运行 'App.main()'");
            assert_eq!(localized["alternatives"][0]["title"], "调试 'App.main()'");
            assert_eq!(localized["invoke"], action["invoke"]);
            assert_eq!(
                localized["alternatives"][0]["invoke"],
                action["alternatives"][0]["invoke"]
            );
        }
        assert_eq!(action["id"], "a0");
        assert_eq!(action["range"]["start"]["line"], 5);
        assert_eq!(action["icon"], "run");
        assert_eq!(action["invoke"]["functionID"], RUN_ACTION_FUNCTION_ID);
        assert_eq!(action["invoke"]["params"]["mode"], "run");
        assert_eq!(action["invoke"]["params"]["mainClass"], "com.example.App");
        let normal = Target::from_value(&action["invoke"]["params"]).unwrap();
        let debug = Target::from_value(&action["alternatives"][0]["invoke"]["params"]).unwrap();
        assert_eq!(normal.rerun()["alternateData"], debug.to_value());
        assert_eq!(debug.rerun()["alternateData"], normal.to_value());
        assert_eq!(debug.rerun()["data"], debug.to_value());
        assert_eq!(action["alternatives"][0]["icon"], "debug");
        assert_eq!(
            action["alternatives"][0]["invoke"]["params"]["mode"],
            "debug"
        );
        assert_eq!(
            action["alternatives"][0]["invoke"]["params"]["kind"],
            "main"
        );
    }

    #[test]
    fn test_classes_are_current_file_run_candidates_and_methods_keep_their_selector() {
        let mut marker = JavaRunMarker {
            line: 2,
            end_line: 12,
            kind: JavaRunMarkerKind::TestClass,
            label: "ExampleTest".into(),
            main_class: None,
            project_name: None,
            test_class: Some("example.ExampleTest".into()),
            test_method: None,
            test_item_id: Some("class-item".into()),
            status: JavaRunMarkerStatus::None,
        };
        let labels = ActionLabels::for_locale(Some("zh-Hans"));
        let path = "src/test/java/example/ExampleTest.java";
        let class = action(0, &marker, path, false, labels);
        assert_eq!(class["title"], "运行 'ExampleTest'");
        assert_eq!(class["icon"], "run-all");
        assert_eq!(class["invoke"]["params"]["testIdentifier"], "class-item");
        let mixed = action(0, &marker, path, true, labels);
        assert_eq!(
            mixed["icon"], "test",
            "a class test must not displace main in the toolbar"
        );
        marker.kind = JavaRunMarkerKind::TestMethod;
        marker.label = "ExampleTest.testOne".into();
        marker.test_method = Some("testOne".into());
        marker.test_item_id = Some("method-item".into());
        let method = action(1, &marker, path, false, labels);
        assert_eq!(method["icon"], "test");
        assert_eq!(
            method["alternatives"][0]["title"],
            "调试 'ExampleTest.testOne'"
        );
        assert_eq!(method["invoke"]["params"]["testIdentifier"], "method-item");
    }

    #[test]
    fn process_launch_arguments_keep_domain_vm_and_runner_arguments() {
        use lithe_java_domain::debug::{JavaTestFramework, JavaTestLaunchRequest};

        let launch = java_test_process_launch(JavaTestLaunchRequest {
            name: "UserServiceTest".to_owned(),
            framework: JavaTestFramework::Junit,
            working_directory: "/work".to_owned(),
            main_class: "org.eclipse.jdt.internal.junit.runner.RemoteTestRunner".to_owned(),
            project_name: Some("shop".to_owned()),
            class_paths: vec!["/a.jar".to_owned(), "/classes".to_owned()],
            module_paths: vec!["/mods".to_owned()],
            vm_arguments: vec!["-ea".to_owned(), "-Dmode=test".to_owned()],
            program_arguments: vec![
                "-version".to_owned(),
                "3".to_owned(),
                "-port".to_owned(),
                "-1".to_owned(),
                "-classNames".to_owned(),
                "example.UserServiceTest".to_owned(),
            ],
            result_port: 5000,
            testng_runner_path: None,
            testng_test_names: Vec::new(),
        })
        .expect("test process launch should resolve");
        let arguments = process_launch_arguments(&launch);
        let expected_classpath = format!("/a.jar{PATH_SEPARATOR}/classes");
        assert_eq!(
            arguments,
            vec![
                "-ea",
                "-Dmode=test",
                "--module-path",
                "/mods",
                "-cp",
                expected_classpath.as_str(),
                "org.eclipse.jdt.internal.junit.runner.RemoteTestRunner",
                "-version",
                "3",
                "-port",
                "5000",
                "-classNames",
                "example.UserServiceTest",
            ]
        );
    }

    #[test]
    fn transient_main_method_failure_does_not_suppress_discovered_tests() {
        let test_payload = json!([{"id": "t1"}]);
        let (main, test, deferred) = combine_collection_outcomes_with(
            Err("plugin.host.busy"),
            Ok(test_payload.clone()),
            |code| *code,
            |code| failure(RUN_LANGUAGE_SERVER_FAILED, code),
        )
        .expect("discovered test items should survive transient main failure");
        assert_eq!(main, Value::Null);
        assert_eq!(test, test_payload);
        assert!(deferred);

        let err = combine_collection_outcomes_with(
            Err("plugin.host.invalidParams"),
            Err("plugin.host.busy"),
            |code| *code,
            |code| failure(RUN_LANGUAGE_SERVER_FAILED, code),
        )
        .expect_err("non-transient failure should surface when nothing succeeded");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn working_directories_are_relative_to_the_first_folder() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch =
            Scratch(Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/run-paths"));
        let root = scratch.0.join("shop with spaces 中文");
        let member = root.join("orders/src");
        std::fs::create_dir_all(&member).unwrap();
        assert_eq!(
            relative_working_directory(&root, root.to_str().unwrap()).unwrap(),
            "."
        );
        assert_eq!(
            relative_working_directory(&root, member.to_str().unwrap()).unwrap(),
            "orders/src"
        );
        assert!(relative_working_directory(&root, scratch.0.to_str().unwrap()).is_err());
        #[cfg(windows)]
        {
            let lower = member.to_str().unwrap().replacen('C', "c", 1);
            assert_eq!(
                relative_working_directory(&root, &lower).unwrap(),
                "orders/src"
            );
            let verbatim = std::fs::canonicalize(&member).unwrap();
            assert_eq!(
                relative_working_directory(&root, verbatim.to_str().unwrap()).unwrap(),
                "orders/src"
            );
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn file_uris_percent_encode_reserved_characters() {
        assert_eq!(
            file_uri(Path::new("/Users/me/My Project/src/Main.java")).unwrap(),
            "file:///Users/me/My%20Project/src/Main.java"
        );
    }

    #[test]
    #[cfg(windows)]
    fn windows_file_uris_preserve_drives_unc_and_unicode() {
        for (path, expected) in [
            (
                r"C:\old project\中文\Main.java",
                "file:///C:/old%20project/%E4%B8%AD%E6%96%87/Main.java",
            ),
            (r"\\server\share\Main.java", "file://server/share/Main.java"),
            (
                r"\\?\C:\old project\Main.java",
                "file:///C:/old%20project/Main.java",
            ),
        ] {
            assert_eq!(file_uri(Path::new(path)).unwrap(), expected);
        }
    }

    #[test]
    fn file_uris_reject_relative_paths() {
        assert!(file_uri(Path::new("relative/Main.java")).is_err());
    }

    #[test]
    fn run_codes_are_valid_and_distinct() {
        let mut seen = std::collections::BTreeSet::new();
        for code in RUN_ERROR_CODES.iter().chain(RUN_CATEGORIES) {
            assert!(lithe_plugin_sdk::is_plugin_error_code(code), "{code}");
            assert!(seen.insert(*code), "{code} is listed twice");
        }
    }

    #[test]
    fn oversized_windows_classpath_uses_a_host_owned_binary_file() {
        let classpath = (0..500)
            .map(|i| {
                format!(
                    "C:\\old project\\中文 modules\\dependency-{i:04}\\a-library-version-1.0.0.jar"
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        let process = Process {
            arguments: vec![
                "-Dfixture=true".into(),
                "-cp".into(),
                classpath,
                "demo.Main".into(),
                "hello world".into(),
            ],
            working_directory: ".".into(),
        };
        let (arguments, files) =
            run_arguments(&process, Path::new("C:\\old project"), true).unwrap();
        assert_eq!(arguments[2], "${temporaryFile:classpath.jar}");
        assert_eq!(arguments[3..], ["demo.Main", "hello world"]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["name"], "classpath.jar");
        assert!(files[0]["base64"]
            .as_str()
            .is_some_and(|data| !data.is_empty()));
        let bytes = BASE64.decode(files[0]["base64"].as_str().unwrap()).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(archive.len(), 1);
        let mut manifest = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("META-INF/MANIFEST.MF").unwrap(),
            &mut manifest,
        )
        .unwrap();
        assert!(manifest.is_ascii());
        assert!(
            manifest.starts_with("Manifest-Version: 1.0\r\nClass-Path: file:/C:/old%20project/")
        );
        assert!(manifest.contains("%E4%B8%AD%E6%96%87"));
        assert!(manifest.split("\r\n").all(|line| line.len() <= 72));
        let (posix_arguments, posix_files) =
            run_arguments(&process, Path::new("/work"), false).unwrap();
        assert_eq!(posix_arguments, process.arguments);
        assert!(posix_files.is_empty());
    }
}
