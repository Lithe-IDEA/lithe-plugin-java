//! Cache only the canonical verdicts confirmed by the host. Results from
//! closed workspaces, other files and canceled sessions never color a gutter.
use super::{
    failure, lock, workspace_context, Context, FunctionError, RunSession, Value, WorkspaceContext,
    RUN_TEST_REPORT,
};
use lithe_java_domain::lsp::languages::TestCaseInput;
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_RECENT: usize = 2048;
#[derive(Default)]
pub(super) struct Feedback(HashMap<String, Workspace>);

#[derive(Default)]
struct Workspace {
    generation: u64,
    pending: Option<(String, String)>,
    recent: VecDeque<(String, TestCaseInput)>,
}

impl Feedback {
    pub fn retain(&mut self, active: &HashSet<String>) {
        self.0.retain(|key, _| active.contains(key));
    }

    pub fn begin(&mut self, reference: &WorkspaceContext, id: &str, path: &str) {
        let state = self.0.entry(reference.context_id().to_owned()).or_default();
        if state.generation > reference.generation() {
            return;
        }
        if state.generation != reference.generation() {
            *state = Workspace {
                generation: reference.generation(),
                ..Default::default()
            };
        }
        state.pending = Some((id.to_owned(), path.to_owned()));
    }

    fn pending(&self, reference: &WorkspaceContext, id: &str) -> Option<String> {
        let state = self.0.get(reference.context_id())?;
        let (key, path) = state.pending.as_ref()?;
        (key == id && state.generation == reference.generation()).then(|| path.clone())
    }

    fn finish(&mut self, reference: &WorkspaceContext, id: &str, rows: Vec<TestCaseInput>) -> bool {
        let Some(path) = self.pending(reference, id) else {
            return false;
        };
        let Some(state) = self.0.get_mut(reference.context_id()) else {
            return false;
        };
        state.pending = None;
        let updated = rows
            .iter()
            .map(|row| (&row.class_name, &row.method))
            .collect::<HashSet<_>>();
        state.recent.retain(|(file, row)| {
            file != &path || !updated.contains(&(&row.class_name, &row.method))
        });
        for row in rows {
            if state.recent.len() == MAX_RECENT {
                state.recent.pop_front();
            }
            state.recent.push_back((path.clone(), row));
        }
        true
    }

    pub fn cases(&self, reference: &WorkspaceContext, path: &str) -> Vec<TestCaseInput> {
        let Some(state) = self
            .0
            .get(reference.context_id())
            .filter(|s| s.generation == reference.generation())
        else {
            return vec![];
        };
        state
            .recent
            .iter()
            .filter(|(file, _)| file == path)
            .map(|(_, row)| TestCaseInput {
                class_name: row.class_name.clone(),
                method: row.method.clone(),
                status: row.status.clone(),
            })
            .collect()
    }
}

fn invalid_page() -> FunctionError {
    failure(
        RUN_TEST_REPORT,
        "The host returned an invalid test results page.",
    )
}

pub fn test_finished_function(
    session: &RunSession,
    params: Value,
    context: &Context,
) -> Result<Value, FunctionError> {
    let reference = workspace_context(context)?;
    let id = params["runID"].as_str().ok_or_else(invalid_page)?;
    let total = params["total"]
        .as_u64()
        .filter(|n| *n <= 10_000)
        .ok_or_else(invalid_page)? as usize;
    let empty = json!({"documents":[]});
    let Some(path) = lock(&session.test_feedback).pending(reference, id) else {
        return Ok(empty);
    };
    let mut rows = Vec::with_capacity(total);
    while rows.len() < total {
        context.check_cancelled()?;
        let result = context.host().request(
            "lithe/host/tests/results",
            json!({"context":reference.to_value(),"runID":id,"offset":rows.len()}),
        )?;
        let tests = result["tests"]
            .as_array()
            .filter(|tests| !tests.is_empty() && tests.len() <= total - rows.len())
            .ok_or_else(invalid_page)?;
        for test in tests {
            rows.push(serde_json::from_value(test.clone()).map_err(|_| invalid_page())?);
        }
        if rows.len() < total && result["nextOffset"].as_u64() != Some(rows.len() as u64) {
            return Err(invalid_page());
        }
    }
    if !lock(&session.test_feedback).finish(reference, id, rows) || total == 0 {
        return Ok(empty);
    }
    let list = context.host().documents().list(reference)?;
    let documents = list["documents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["path"] == path)
        .filter_map(|row| row["documentID"].as_str())
        .take(128)
        .collect::<Vec<_>>();
    Ok(json!({"documents":documents}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_finished_method_in_the_same_file_and_live_context_changes() {
        let mut feedback = Feedback::default();
        let reference = WorkspaceContext::new("project", 1).unwrap();
        let reopened = WorkspaceContext::new("project", 2).unwrap();
        let path = "module1/PriceTest.java";
        let status = |name: &str, value: &str| TestCaseInput {
            class_name: "a.PriceTest".into(),
            method: name.into(),
            status: value.into(),
        };
        feedback.begin(&reference, "1", path);
        assert!(feedback.finish(
            &reference,
            "1",
            vec![status("total", "failed"), status("ignored", "skipped")]
        ));
        feedback.begin(&reference, "2", path);
        assert!(!feedback.finish(&reference, "1", vec![status("ignored", "passed")]));
        assert!(!feedback.finish(&reopened, "2", vec![status("ignored", "passed")]));
        assert!(feedback.finish(&reference, "2", vec![status("total", "passed")]));
        let results = feedback.cases(&reference, path);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].status, "skipped");
        assert_eq!(results[1].status, "passed");
        assert!(feedback
            .cases(&reference, "module2/PriceTest.java")
            .is_empty());
        assert!(feedback.cases(&reopened, path).is_empty());
        feedback.begin(&reopened, "3", path);
        feedback.begin(&reference, "old", path);
        assert!(feedback.finish(&reopened, "3", vec![status("total", "failed")]));
        assert!(feedback.cases(&reference, path).is_empty());
        feedback.retain(&HashSet::new());
        assert!(feedback.cases(&reopened, path).is_empty());
    }
}
