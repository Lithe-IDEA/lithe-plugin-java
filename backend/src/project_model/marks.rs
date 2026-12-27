//! Workspace decoration comes from the model we already read. A mark is a
//! temporary presentation hint, never an extra classpath entry or exclusion.
use super::{strings, Explicit, ModelKind, ProjectModel};
use lithe_plugin_sdk::Context;
use serde_json::{json, Value};
use std::path::Path;

const MAX_MARKS: usize = 500;
const CONVENTIONS: [(&str, &str); 4] = [
    ("src/main/java", "sources"),
    ("src/main/resources", "resources"),
    ("src/test/java", "tests"),
    ("src/test/resources", "testResources"),
];

pub(super) fn conventional_folder(path: &Path) -> bool {
    CONVENTIONS.iter().any(|(suffix, _)| path.ends_with(suffix))
}

fn valid(path: &str) -> bool {
    path.len() <= 1024
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
}

impl ProjectModel {
    pub(super) fn mark_layout(&mut self, root: &Path, found: &super::scan::Scan) {
        if !self.enabled {
            return;
        }
        for path in &found.source_folders {
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            if let Some((_, role)) = CONVENTIONS
                .iter()
                .find(|(suffix, _)| relative.ends_with(suffix))
            {
                if let Some(name) = super::relative_inside(root, path) {
                    self.directory_roles.insert(name, role);
                }
            }
        }
        if self.kind == ModelKind::Plain && found.plain_src && self.directory_roles.is_empty() {
            self.directory_roles.insert("src".into(), "sources");
        }
        // An IDEA descriptor may assign a different purpose to a conventional path.
        for module in &self.idea_module_details {
            for (paths, role) in [
                (&module.sources, "sources"),
                (&module.test_sources, "tests"),
                (&module.resources, "resources"),
                (&module.test_resources, "testResources"),
            ] {
                for path in paths {
                    self.directory_roles.insert(path.clone(), role);
                }
            }
        }
    }

    pub(crate) fn mark_explicit(&mut self, explicit: &Explicit) {
        for path in strings(explicit.source_paths.as_ref()) {
            self.directory_roles.insert(path, "sources");
        }
        for (key, role) in [
            ("test", "tests"),
            ("resource", "resources"),
            ("test-resource", "testResources"),
        ] {
            for path in explicit.source_roles.get(key).into_iter().flatten() {
                self.directory_roles.insert(path.clone(), role);
            }
        }
        for path in explicit.source_roles.get("excluded").into_iter().flatten() {
            self.directory_roles.remove(path);
        }
    }

    fn directory_marks(&self) -> Value {
        Value::Array(
            self.directory_roles
                .iter()
                .filter(|(path, _)| valid(path))
                .take(MAX_MARKS)
                .map(|(path, role)| json!({"path":path,"role":role}))
                .collect(),
        )
    }

    pub(crate) fn publish_directory_marks(&self, context: &Context) {
        let Some(workspace) = context.workspace_context() else {
            return;
        };
        // Empty lists clear an earlier set, e.g. after auto-detection was disabled.
        let marks = self.directory_marks();
        if context
            .host()
            .workspace()
            .set_directory_marks(workspace, json!({"marks":marks}))
            .is_err()
        {
            let _ = context.diagnostics().degraded(
                context.function_id(),
                "java.directory_marks.unavailable",
                Some(1),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        detect,
        tests::{environment, Tree},
        ModelOptions,
    };
    use serde_json::json;

    #[test]
    fn directory_marks_plain_workspace_and_saved_overrides() {
        let tree = Tree::new(&[("src/org/example/App.java", "")]);
        let mut model = detect(&tree.root, &ModelOptions::default(), &environment(&tree));
        assert_eq!(
            model.directory_marks(),
            json!([{"path":"src","role":"sources"}])
        );
        let explicit = super::Explicit::from_document(&json!({
            "java.project.sourcePaths":["source","tests","gone","../outside","C:/outside",".","/tmp","bad//path"],
            "java.lithe.testSourceFolders":["tests"],
            "java.lithe.resourceFolders":["assets"],
            "java.lithe.excludedSourceFolders":["gone","src"]
        }));
        model.mark_explicit(&explicit);
        assert_eq!(
            model.directory_marks(),
            json!([
                {"path":"assets","role":"resources"},
                {"path":"source","role":"sources"},
                {"path":"tests","role":"tests"}
            ])
        );
    }

    #[test]
    fn directory_marks_distinguish_source_sets_and_respect_detection() {
        let tree = Tree::new(&[
            ("settings.gradle.kts", ""),
            ("service/src/main/java/dev/App.java", ""),
            ("service/src/main/resources/application.properties", ""),
            ("service/src/test/java/dev/AppTest.java", ""),
            ("service/src/test/resources/data.sql", ""),
            ("build/tmp/src/test/java/dev/App.java", ""),
            ("unrelated/java/README", ""),
        ]);
        let mut options = ModelOptions::default();
        let model = detect(&tree.root, &options, &environment(&tree));
        assert_eq!(
            model.directory_marks(),
            json!([
                {"path":"service/src/main/java","role":"sources"},
                {"path":"service/src/main/resources","role":"resources"},
                {"path":"service/src/test/java","role":"tests"},
                {"path":"service/src/test/resources","role":"testResources"}
            ])
        );
        options.detection = false;
        assert_eq!(
            detect(&tree.root, &options, &environment(&tree)).directory_marks(),
            json!([])
        );
    }

    #[test]
    fn directory_marks_honor_module_roots_and_ignore_outside_paths() {
        let tree = Tree::new(&[
            (
                ".idea/modules.xml",
                r#"<project><component name="ProjectModuleManager"><modules><module filepath="$PROJECT_DIR$/demo.iml"/></modules></component></project>"#,
            ),
            (
                "demo.iml",
                r#"<module><component name="NewModuleRootManager"><content url="file://$MODULE_DIR$">
            <sourceFolder url="file://$MODULE_DIR$/sources" isTestSource="false"/>
            <sourceFolder url="file://$MODULE_DIR$/specs" isTestSource="true"/>
            <sourceFolder url="file://$MODULE_DIR$/data" type="java-test-resource"/>
            <sourceFolder url="file://$MODULE_DIR$/../outside" isTestSource="true"/>
            </content></component></module>"#,
            ),
            ("sources/App.java", ""),
            ("specs/AppTest.java", ""),
            ("data/test.sql", ""),
        ]);
        let model = detect(&tree.root, &ModelOptions::default(), &environment(&tree));
        assert_eq!(
            model.directory_marks(),
            json!([
                {"path":"data","role":"testResources"},
                {"path":"sources","role":"sources"},
                {"path":"specs","role":"tests"}
            ])
        );
    }
}
