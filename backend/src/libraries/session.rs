use super::Tree;
use crate::{
    project_settings::command_with_timeout, run::action_refresh_context,
    settings_session::SettingsSession,
};
use lithe_plugin_sdk::{BackendHandle, Context, FunctionError, PluginError, WorkspaceContext};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub const FUNCTION: &str = "java.libraries";
const WINDOW: &str = "io.github.lithe-idea.java-support.libraries";
const COMMAND: &str = "lithe.java.projectModel.libraries";
// Leave room for host dispatch and view validation within API-13's two seconds.
const QUERY_TIMEOUT_MS: u64 = 1400;

type Key = (WorkspaceContext, String);
type Instances = HashMap<Key, Arc<Mutex<Tree>>>;

pub struct LibraryViews {
    handle: BackendHandle,
    settings: Arc<SettingsSession>,
    instances: Mutex<Instances>,
}

fn invalid() -> FunctionError {
    PluginError::new(
        "java.libraries.invalid_context",
        "An open library view and a current workspace are required",
    )
    .into()
}

impl LibraryViews {
    pub fn new(handle: BackendHandle, settings: Arc<SettingsSession>) -> Self {
        Self {
            handle,
            settings,
            instances: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Instances> {
        self.instances
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn handle(
        self: &Arc<Self>,
        params: Value,
        context: &Context,
    ) -> Result<Value, FunctionError> {
        if params["surface"]["toolWindowID"] != WINDOW {
            return Err(invalid());
        }
        let event = params["event"].as_str().ok_or_else(invalid)?;
        let workspace = context.workspace_context().ok_or_else(invalid)?;
        let instance = params["instance"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .ok_or_else(invalid)?;
        let key = (workspace.clone(), instance.to_owned());
        let reload = event == "activate" && params["item"] == "reload";
        match event {
            "close" => {
                self.lock().remove(&key);
                return Ok(json!({}));
            }
            "open" | "refresh" | "expand" => {}
            _ if reload => {}
            _ => return Ok(json!({})),
        }
        let zh = params["language"]
            .as_str()
            .is_some_and(|v| v.starts_with("zh"));
        context.check_cancelled()?;
        // One lock per view. A slow language server must never block other workspaces,
        // close events or the host's service-ready notification.
        let state = {
            let mut states = self.lock();
            if event == "open" {
                states.retain(|(ctx, _), _| {
                    ctx.context_id() != workspace.context_id() || ctx == workspace
                });
                if states.len() >= 64 && !states.contains_key(&key) {
                    return Err(invalid());
                }
                states.insert(
                    key.clone(),
                    Arc::new(Mutex::new(Tree::new(Value::Null, &[], zh))),
                );
            }
            states.get(&key).cloned().ok_or_else(invalid)?
        };
        let mut tree = state.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = self.settings.running_server_generation(workspace);
        let query = |args: &[String]| {
            let server = generation?;
            let result =
                command_with_timeout(context, COMMAND, json!(args), QUERY_TIMEOUT_MS).ok()?;
            (self.settings.running_server_generation(workspace) == Some(server)).then_some(result)
        };
        if event == "expand" {
            let id = params["item"].as_str().ok_or_else(invalid)?;
            let open = params["value"].as_bool().ok_or_else(invalid)?;
            tree.toggle(id, open, query);
        } else {
            let reply = query(&[]);
            let runtimes = self.settings.java_runtimes(workspace.context_id());
            if reply.is_some() || event == "open" || reload {
                let mut current = Tree::new(reply.unwrap_or_default(), &runtimes, zh);
                // ServiceReady and classpath updates may arrive together. Keep open
                // branches whose actual JDT roots have not changed.
                if event == "refresh" {
                    current.retain_expanded(&mut tree);
                }
                *tree = current;
            }
        }
        context.check_cancelled()?;
        let result = tree.render();
        let waiting = tree.roots.first().is_some_and(|r| r.id == "reload");
        drop(tree);
        if event == "open" && waiting {
            self.retry_initial_import(key, &state)?;
        }
        Ok(result)
    }

    /// JDT may report ServiceReady while its Gradle import is still publishing
    /// roots. Only an initially empty view requests follow-up refreshes. The
    /// weak reference stops retries on close or replacement, even on reopen.
    fn retry_initial_import(
        self: &Arc<Self>,
        key: Key,
        tree: &Arc<Mutex<Tree>>,
    ) -> Result<(), FunctionError> {
        let weak = Arc::downgrade(tree);
        let views = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("java-library-import".into())
            .spawn(move || {
                for ms in [300, 750, 1500, 3000, 6000, 10000, 15000] {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    let (Some(views), Some(state)) = (views.upgrade(), weak.upgrade()) else {
                        return;
                    };
                    if !views
                        .lock()
                        .get(&key)
                        .is_some_and(|current| Arc::ptr_eq(current, &state))
                    {
                        return;
                    }
                    if !state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .roots
                        .first()
                        .is_some_and(|r| r.id == "reload")
                    {
                        return;
                    }
                    if views
                        .handle
                        .host()
                        .views()
                        .refresh(&key.0, json!({"instance":key.1}))
                        .is_err()
                    {
                        // log-exempt: expected disposal: the host may have already hidden this instance.
                        return;
                    }
                }
            })
            .map_err(|_| {
                PluginError::new(
                    "java.libraries.refresh_failed",
                    "Could not observe the Java project import",
                )
            })?;
        Ok(())
    }

    /// Startup can finish before JDT has imported a build. Ask the host to
    /// refresh just this workspace's visible instances when its model changes.
    pub fn model_changed(&self, params: &Value, report: &dyn Fn(&str, u64)) {
        if action_refresh_context(params).is_none() {
            return;
        }
        let (Ok(ctx), Some(generation)) = (
            WorkspaceContext::from_value(&params["context"]),
            params["generation"].as_u64(),
        ) else {
            return;
        };
        if !self.settings.accepts_server_notification(&ctx, generation) {
            return;
        }
        let ids: Vec<_> = self
            .lock()
            .keys()
            .filter(|(c, _)| *c == ctx)
            .map(|(_, instance)| instance.clone())
            .collect();
        let mut failed = 0;
        for instance in ids {
            if self
                .handle
                .host()
                .views()
                .refresh(&ctx, json!({"instance":instance}))
                .is_err()
                && self.lock().contains_key(&(ctx.clone(), instance))
            {
                failed += 1;
            }
        }
        if failed > 0 {
            report("java.libraries.refresh_failed", failed);
        }
    }
}
