//! JDT's Gradle importer can place the output of a named application on
//! the module path while reporting all dependency JARs as classpath entries.
use std::io::{Read, Seek};
use std::path::Path;

/// Reconstruct the dependency module path only for a named launch whose
/// language server assigned no JARs to it. Preserve the order in both paths.
pub fn complete_module_path(main: &str, modules: &mut Vec<String>, classes: &mut Vec<String>) {
    infer_paths(main, modules, classes, |entry| {
        let path = Path::new(entry);
        path.is_absolute()
            && is_jar(entry)
            && path.is_file()
            && std::fs::File::open(path)
                .map(std::io::BufReader::new)
                .is_ok_and(is_named_module)
    });
}

fn infer_paths(
    main: &str,
    modules: &mut Vec<String>,
    classes: &mut Vec<String>,
    named: impl Fn(&str) -> bool,
) {
    if !main.contains('/') || modules.iter().any(|s| is_jar(s)) {
        return;
    }
    classes.retain(|entry| {
        if named(entry) {
            modules.push(entry.clone());
            false
        } else {
            true
        }
    });
}

fn is_jar(s: &str) -> bool {
    Path::new(s)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
}

// Match explicit and automatic module declarations without extracting JARs.
// An unreadable archive stays on the classpath for the JVM to diagnose.
fn is_named_module(reader: impl Read + Seek) -> bool {
    let Ok(mut jar) = zip::ZipArchive::new(reader) else {
        return false;
    };
    if jar.index_for_name("module-info.class").is_some() {
        return true;
    }
    let mut manifest = String::new();
    {
        let Ok(file) = jar.by_name("META-INF/MANIFEST.MF") else {
            return false;
        };
        if file.take(64 * 1024).read_to_string(&mut manifest).is_err() {
            return false;
        }
    }
    let mut multi_release = false;
    for line in manifest.lines().take_while(|line| !line.is_empty()) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.eq_ignore_ascii_case("Automatic-Module-Name") && !value.trim().is_empty() {
            return true;
        }
        if key.eq_ignore_ascii_case("Multi-Release") {
            multi_release = value.trim().eq_ignore_ascii_case("true");
        }
    }
    multi_release
        && jar.file_names().any(|name| {
            name.strip_prefix("META-INF/versions/")
                .and_then(|n| n.strip_suffix("/module-info.class"))
                .and_then(|n| n.parse::<u16>().ok())
                .is_some_and(|v| v >= 9)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn module(names: &[&str], manifest: &str) -> bool {
        let mut jar = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        for path in names {
            jar.start_file(*path, options).unwrap();
        }
        jar.start_file("META-INF/MANIFEST.MF", options).unwrap();
        jar.write_all(manifest.as_bytes()).unwrap();
        let bytes = jar.finish().unwrap();
        is_named_module(bytes)
    }

    #[test]
    fn recognizes_root_multi_release_and_automatic_modules() {
        assert!(module(&["module-info.class"], ""));
        assert!(module(
            &[],
            "Manifest-Version: 1.0\r\nautomatic-module-name: my.ui\r\n"
        ));
        let mr = ["META-INF/versions/9/module-info.class"];
        assert!(module(&mr, "Multi-Release: true\n"));
        assert!(!module(&mr, "Multi-Release: false\n"));
        assert!(!module(
            &["META-INF/versions/a/module-info.class"],
            "Multi-Release: true\n"
        ));
        assert!(!module(
            &["ordinary/Thing.class"],
            "Manifest-Version: 1.0\n\nName: file\nAutomatic-Module-Name: ignored\n"
        ));
        assert!(!is_named_module(Cursor::new(b"not a jar")));
    }

    #[test]
    fn supplements_only_named_launches_missing_dependency_jars() {
        let mut modules = vec!["bin/main".to_string()];
        let original = vec![
            "ui.jar".to_string(),
            "legacy.jar".to_string(),
            "helper.jar".to_string(),
        ];
        let mut classes = original.clone();
        infer_paths("org.demo/main.App", &mut modules, &mut classes, |s| {
            s != "legacy.jar"
        });
        assert_eq!(modules, ["bin/main", "ui.jar", "helper.jar"]);
        assert_eq!(classes, ["legacy.jar"]);
        infer_paths("org.demo/main.App", &mut modules, &mut classes, |_| {
            panic!("resolved by JDT")
        });
        let mut classes = original.clone();
        let mut modules = vec![];
        infer_paths("main.App", &mut modules, &mut classes, |_| {
            panic!("not a module")
        });
        assert_eq!(classes, original);
        assert!(modules.is_empty());
    }
}
