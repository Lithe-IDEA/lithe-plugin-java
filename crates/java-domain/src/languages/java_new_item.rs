//! Java declarations and package paths proposed by the project tree's New menu.

use regex::Regex;
use std::sync::LazyLock;

/// Why a declaration cannot be generated, kept separate from localized UI text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceItemProblem {
    /// The selected folder cannot be mapped to a legal package.
    Folder,
    /// A component of the typed name is not a Java identifier.
    Name,
    /// The requested variant does not belong to this provider.
    Variant,
}

fn identifier(word: &str) -> bool {
    // JLS 3.8. Invisible identifier-ignorable characters are deliberately not
    // generated in file names. Contextual keywords can be package components.
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[\p{L}\p{Nl}\p{Sc}\p{Pc}][\p{L}\p{Nl}\p{Sc}\p{Pc}\p{Mn}\p{Mc}\p{Nd}]*\z")
            .expect("a constant regular expression")
    });
    NAME.is_match(word)
        && !matches!(
            word,
            "abstract"
                | "assert"
                | "boolean"
                | "break"
                | "byte"
                | "case"
                | "catch"
                | "char"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "double"
                | "else"
                | "enum"
                | "extends"
                | "final"
                | "finally"
                | "float"
                | "for"
                | "goto"
                | "if"
                | "implements"
                | "import"
                | "instanceof"
                | "int"
                | "interface"
                | "long"
                | "native"
                | "new"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "short"
                | "static"
                | "strictfp"
                | "super"
                | "switch"
                | "synchronized"
                | "this"
                | "throw"
                | "throws"
                | "transient"
                | "try"
                | "void"
                | "volatile"
                | "while"
                | "_"
                | "true"
                | "false"
                | "null"
        )
}

fn package_at<'a>(directory: &'a str, root: Option<&'a str>) -> Vec<&'a str> {
    let pieces: Vec<_> = directory
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    // Explicit source marks and the module model take precedence over folder
    // conventions. A folder outside all known roots denotes the default package.
    if let Some(root) = root {
        let prefix: Vec<_> = root
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        if let Some(rest) = pieces.strip_prefix(prefix.as_slice()) {
            return rest.to_vec();
        }
    }
    if let Some(index) = pieces
        .windows(3)
        .rposition(|parts| parts[0] == "src" && parts[2] == "java")
    {
        return pieces[index + 3..].to_vec();
    }
    if let Some(index) = pieces.iter().position(|part| *part == "src") {
        return pieces[index + 1..].to_vec();
    }
    Vec::new()
}

/// Produce one path relative to the chosen directory. Only files have text.
/// Qualified names extend the current package and create just their new suffix.
pub fn source_item(
    directory: &str,
    root: Option<&str>,
    name: &str,
    variant: &str,
) -> Result<(String, Option<String>), SourceItemProblem> {
    use SourceItemProblem::{Folder, Name, Variant};
    let mut names: Vec<_> = name.split('.').collect();
    if name.len() > 1024 || names.len() > 32 || !names.iter().copied().all(identifier) {
        return Err(Name);
    }
    let mut prefix = package_at(directory, root);
    if !prefix.iter().copied().all(identifier) {
        return Err(Folder);
    }
    let path = names.join("/");
    if variant == "package" {
        return Ok((path, None));
    }
    let ty = names.pop().ok_or(Name)?;
    if matches!(ty, "permits" | "record" | "sealed" | "var" | "yield") || name.ends_with(".java") {
        return Err(Name);
    }
    prefix.extend(names);
    let mut content = if prefix.is_empty() {
        String::new()
    } else {
        format!("package {};\n\n", prefix.join("."))
    };
    let declaration = match variant {
        "class" | "main" => format!("class {ty}"),
        "interface" => format!("interface {ty}"),
        "record" => format!("record {ty}()"),
        "enum" => format!("enum {ty}"),
        "annotation" => format!("@interface {ty}"),
        "exception" => format!("class {ty} extends Exception"),
        _ => return Err(Variant),
    };
    content.push_str(&format!("public {declaration} {{\n"));
    if variant == "main" {
        content.push_str("    public static void main(String[] args) {\n        System.out.println(\"Hello, World!\");\n    }\n");
    }
    content.push_str("}\n");
    Ok((format!("{path}.java"), Some(content)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualified_type_under_main_and_test_sources() {
        let (path, text) = source_item(
            "orders/src/main/java/net/example",
            None,
            "api.Order",
            "record",
        )
        .unwrap();
        assert_eq!(path, "api/Order.java");
        assert_eq!(
            text.as_deref(),
            Some("package net.example.api;\n\npublic record Order() {\n}\n")
        );
        let (_, text) =
            source_item("demo/src/test/java/example", None, "MySuite", "class").unwrap();
        assert!(text.unwrap().starts_with("package example;\n"));
    }

    #[test]
    fn source_root_and_nested_packages_use_folder_boundaries() {
        let (path, text) = source_item(
            "demo/code/common",
            Some("demo/code"),
            "工具.订单",
            "interface",
        )
        .unwrap();
        assert_eq!(path, "工具/订单.java");
        assert_eq!(
            text.unwrap(),
            "package common.工具;\n\npublic interface 订单 {\n}\n"
        );
        let (path, text) = source_item("src", None, "org.acme", "package").unwrap();
        assert_eq!(path, "org/acme");
        assert_eq!(text, None);
        assert!(source_item("src", None, "Main", "main")
            .unwrap()
            .1
            .unwrap()
            .starts_with("public class Main {\n    public static void main(String[] args)"));
        assert!(source_item("src/main/java", None, "Sample", "annotation")
            .unwrap()
            .1
            .unwrap()
            .starts_with("public @interface Sample"));
        assert!(source_item("", None, "Failure", "exception")
            .unwrap()
            .1
            .unwrap()
            .contains("extends Exception"));
        assert!(source_item("src", None, "Size", "enum")
            .unwrap()
            .1
            .unwrap()
            .starts_with("public enum Size"));
    }

    #[test]
    fn refuses_invalid_names_and_unknown_variants() {
        for value in [
            "",
            "a..B",
            "class",
            "_",
            "true",
            "a.enum.B",
            "a.4B",
            "record",
            "a/b",
            "a\\B",
            "../../Secret",
            "a. Model",
            "Order\n",
            "A.java",
        ] {
            assert!(
                source_item("src", None, value, "class").is_err(),
                "{value:?}"
            );
        }
        assert!(source_item("src", None, "Foo", "unknown").is_err());
        assert!(source_item("src/my-orders", None, "Foo", "class").is_err());
        assert!(source_item("src", None, "record.Order", "class").is_ok());
    }
}
