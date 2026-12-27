//! Saved Application configurations use the same JDT build, resolved classpath,
//! encoding options and debugger as a gutter launch. A picker result is a hint:
//! resolve the selection again before each run, even if the editor is closed.
use super::*;
use lithe_java_domain::lsp::languages::java_entrypoints::{
    normalize_java_entrypoints, JavaEntrypoint, JAVA_RESOLVE_MAIN_CLASS_COMMAND,
};

pub const TARGETS: &str = "java.mainClasses";
pub const PLAN: &str = "java.planApplication";

fn workspace(context: &Context) -> Result<(PathBuf, Vec<JavaEntrypoint>), FunctionError> {
    context.check_cancelled()?;
    let reference = workspace_context(context)?;
    let host = context.host();
    let folder = workspace_root(host, reference)?;
    let root = dunce::canonicalize(&folder).map_err(|_| invalid_target())?;
    let uri = file_uri(&folder)?;
    // JDT stores invisible projects in its data directory. A scope URI filters
    // by Eclipse project location, losing every main in a plain src/ tree.
    // Scope by the actual source path below, accepting both spellings of root.
    let result = execute_command(
        host,
        reference,
        json!({"command": JAVA_RESOLVE_MAIN_CLASS_COMMAND, "arguments": []}),
        LAUNCH_REQUEST_TIMEOUT_MILLISECONDS,
    )
    .map_err(language_server_failed)?;
    context.check_cancelled()?;
    let candidates = normalize_java_entrypoints(&uri, root.to_str(), &result).ok_or_else(|| {
        failure(
            RUN_LANGUAGE_SERVER_FAILED,
            "The Java server returned invalid main classes.",
        )
    })?;
    let mut entries = candidates.entries;
    entries.retain(|entry| {
        safe_document_path(&entry.source_path)
            && !entry.main_class.starts_with('-')
            && !entry.main_class.chars().any(char::is_control)
    });
    entries.sort_by(|a, b| {
        a.main_class
            .cmp(&b.main_class)
            .then_with(|| a.project_name.cmp(&b.project_name))
    });
    Ok((root, entries))
}

// JDT suffixes the workspace name with a location hash for invisible
// projects. Never store that machine-specific key in a user's configuration.
fn module_name<'a>(root: &Path, entry: &'a JavaEntrypoint) -> &'a str {
    let name = entry.project_name.as_deref().unwrap_or_default();
    if let Some((base, suffix)) = name.rsplit_once('_') {
        if root.file_name().and_then(|value| value.to_str()) == Some(base)
            && (1..=8).contains(&suffix.len())
            && suffix.bytes().all(|ch| ch.is_ascii_hexdigit())
        {
            return base;
        }
    }
    name
}

pub fn targets(_: Value, context: &Context) -> Result<Value, FunctionError> {
    let (root, entries) = workspace(context)?;
    let choices = entries
        .iter()
        .map(|entry| {
            let module = module_name(&root, entry);
            let detail = if module.is_empty() {
                entry.source_path.clone()
            } else {
                format!("{module} · {}", entry.source_path)
            };
            json!({
                "title": entry.main_class,
                "detail": detail,
                "values": {"mainClass": entry.main_class, "module": module}
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"targets":choices}))
}

fn choose<'a>(
    root: &Path,
    entries: &'a [JavaEntrypoint],
    values: &Value,
) -> Result<&'a JavaEntrypoint, FunctionError> {
    let main = values["mainClass"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(invalid_target)?;
    let module = values["module"].as_str().map(str::trim).unwrap_or_default();
    let mut matches = entries.iter().filter(|entry| {
        entry.main_class == main && (module.is_empty() || module_name(root, entry) == module)
    });
    let selected = matches.next().ok_or_else(|| {
        failure(
            RUN_INVALID_PARAMS,
            "Main class not found. Choose a main class from the current project.",
        )
    })?;
    if matches.next().is_some() {
        return Err(failure(
            RUN_INVALID_PARAMS,
            "Several modules declare this main class. Select the module to run.",
        ));
    }
    Ok(selected)
}

pub fn plan(params: Value, context: &Context) -> Result<Value, FunctionError> {
    let debug_port = match params.get("debugPort") {
        Some(port) => Some(
            port.as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .filter(|v| *v != 0)
                .ok_or_else(invalid_target)?,
        ),
        None => None,
    };
    let values = &params["values"];
    let mut vm_options = match values.get("vmOptions") {
        Some(args) => {
            serde_json::from_value::<Vec<String>>(args.clone()).map_err(|_| invalid_target())?
        }
        None => Vec::new(),
    };
    let (root, entries) = workspace(context)?;
    let entry = choose(&root, &entries, values)?;
    let file = dunce::canonicalize(root.join(&entry.source_path)).map_err(|_| invalid_target())?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(invalid_target());
    }
    let target = Target {
        kind: TargetKind::Main,
        debug: debug_port.is_some(),
        path: entry.source_path.clone(),
        main_class: Some(entry.main_class.clone()),
        project_name: entry.project_name.clone(),
        label: entry.main_class.clone(),
        test_identifier: None,
    };
    let mut process = main_process(context.host(), workspace_context(context)?, &root, &target)?;
    context.check_cancelled()?;
    vm_options.append(&mut process.arguments);
    process.arguments = vm_options;
    let (arguments, files) = prepared_arguments(&mut process, &root, debug_port)?;
    let mut result = json!({"arguments":arguments});
    if !files.is_empty() {
        result["temporaryFiles"] = Value::Array(files);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_module_names_ignore_the_jdt_workspace_location_hash() {
        let entry = JavaEntrypoint {
            source_path: "src/App.java".into(),
            main_class: "App".into(),
            project_name: Some("my_project_7f237bbc".into()),
        };
        let root = Path::new("my_project");
        assert_eq!(module_name(root, &entry), "my_project");
        assert_eq!(
            module_name(Path::new("parent"), &entry),
            "my_project_7f237bbc"
        );
        let selected = choose(
            root,
            std::slice::from_ref(&entry),
            &json!({"mainClass":"App", "module":"my_project"}),
        )
        .unwrap();
        assert_eq!(
            selected.project_name.as_deref(),
            Some("my_project_7f237bbc")
        );
    }

    #[test]
    fn a_main_class_shared_between_modules_needs_an_exact_choice() {
        let entries = ["api", "web"].map(|module| JavaEntrypoint {
            source_path: format!("{module}/App.java"),
            main_class: "demo.App".into(),
            project_name: Some(module.into()),
        });
        for values in [
            json!({"mainClass":"demo.App"}),
            json!({"mainClass":"demo.App","module":"old"}),
            json!({"mainClass":"Missing","module":"api"}),
        ] {
            assert!(choose(Path::new("sample"), &entries, &values).is_err());
        }
        assert_eq!(
            choose(
                Path::new("sample"),
                &entries,
                &json!({"mainClass":"demo.App","module":"web"})
            )
            .unwrap()
            .source_path,
            "web/App.java"
        );
        assert_eq!(
            choose(
                Path::new("sample"),
                &entries[..1],
                &json!({"mainClass":"demo.App"})
            )
            .unwrap()
            .source_path,
            "api/App.java"
        );
    }
}
