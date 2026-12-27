//! Plan a source file or package for the selected project directory.
//! The host owns creation, collisions, refresh and opening the editor.

use crate::{module_structure, project_model, project_settings, settings_session::SettingsSession};
use lithe_java_domain::languages::{source_item, SourceItemProblem};
use lithe_plugin_sdk::{Context, FunctionError, PluginError, Value};
use serde_json::json;
use std::path::Path;

pub(crate) const FUNCTION: &str = "java.newItem";
const TYPE: &str = "io.github.lithe-idea.java-support.type";
const PACKAGE: &str = "io.github.lithe-idea.java-support.package";

fn invalid() -> FunctionError {
    PluginError::new(
        "java.newItem.invalidRequest",
        "Expected a project directory, a name and a declared source template.",
    )
    .into()
}

/// Pick the nearest actual source root, including a nested module's Eclipse
/// classpath. Only descriptor files inside the active project are considered.
fn closest_root(root: &Path, directory: &str, paths: &[Value]) -> Option<String> {
    let dir = root.join(directory);
    let mut roots: Vec<_> = paths
        .iter()
        .filter_map(Value::as_str)
        .map(|p| root.join(p))
        .collect();
    for folder in dir.ancestors().take(32).take_while(|p| p.starts_with(root)) {
        let descriptor = folder.join(".classpath");
        if !descriptor.is_file() {
            continue;
        }
        let Ok(real) = dunce::canonicalize(&descriptor) else {
            continue;
        };
        if !real.starts_with(root) {
            continue;
        }
        if let Some(parsed) =
            project_model::read_bounded(&real).and_then(|b| module_structure::read(false, &b).ok())
        {
            for entry in parsed.roots {
                if let Some(path) = entry["value"].as_str() {
                    roots.push(folder.join(path));
                }
            }
        }
        break;
    }
    roots
        .into_iter()
        .filter(|p| dir.starts_with(p))
        .filter_map(|p| project_model::relative_inside(root, &p))
        .max_by_key(String::len)
}

pub(crate) fn propose(
    session: &SettingsSession,
    params: Value,
    ctx: &Context,
) -> Result<Value, FunctionError> {
    ctx.check_cancelled()?;
    let workspace = ctx.workspace_context().ok_or_else(invalid)?;
    let dir = params["directory"].as_str().ok_or_else(invalid)?;
    let name = params["name"].as_str().ok_or_else(invalid)?;
    if ctx.caller().is_some()
        || Path::new(dir).is_absolute()
        || dir.contains('\\')
        || (!dir.is_empty()
            && dir
                .split('/')
                .any(|s| s == "." || s == ".." || s.is_empty()))
    {
        return Err(invalid());
    }
    let variant = match params["actionID"].as_str() {
        Some(PACKAGE) => "package",
        Some(TYPE) => params["variantID"]
            .as_str()
            .filter(|v| *v != "package")
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let zh = params["language"]
        .as_str()
        .is_some_and(|s| s.starts_with("zh"));
    let explicit = params["sourceRoot"].as_str();
    let inferred = if explicit.is_some() {
        None
    } else {
        let root = project_settings::root(ctx)?;
        let options = session.model_options(workspace.context_id());
        let (settings, _) = project_settings::native_settings(&root, &options)?;
        let paths = settings["project"]["sourcePaths"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        closest_root(&root, dir, paths)
    };
    ctx.check_cancelled()?;
    match source_item(dir, explicit.or(inferred.as_deref()), name, variant) {
        Ok((path, Some(text))) => Ok(json!({"path":path,"text":text})),
        Ok((path, None)) => Ok(json!({"path":path})),
        Err(SourceItemProblem::Variant) => Err(invalid()),
        Err(problem) => {
            let message=match (problem,zh) {
                (SourceItemProblem::Folder,true)=>"当前目录无法组成 Java 包名。请选择源码目录或将所在目录标记为源根。",
                (SourceItemProblem::Folder,false)=>"This folder is not a Java package. Select a source folder or mark the source root.",
                (_,true)=>"请输入有效的 Java 名称，可用点分隔包名。类名无需 .java 后缀。",
                (_,false)=>"Use a valid Java name, optionally qualified with a package. Omit the .java suffix.",
            };
            Ok(json!({"error":message}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_classpath_overrides_the_workspace_root() {
        let base = std::env::temp_dir().join(format!("lithe-new-item-test-{}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let _cleanup = Cleanup(base.clone());
        let root = dunce::canonicalize(&base).unwrap();
        std::fs::create_dir_all(root.join("sub/sources/org")).unwrap();
        std::fs::write(
            root.join("sub/.classpath"),
            r#"<classpath><classpathentry kind="src" path="sources"/></classpath>"#,
        )
        .unwrap();
        assert_eq!(
            closest_root(&root, "sub/sources/org", &[json!("sub")]).as_deref(),
            Some("sub/sources")
        );
        assert_eq!(
            closest_root(&root, "sub/sources2/org", &[json!("sub")]).as_deref(),
            Some("sub")
        );
    }
}
