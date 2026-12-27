use super::*;
use serde_json::json;

fn roots() -> Value {
    json!({"version":1,"entries":[
        {"id":"r1","name":"java.sql","path":"/opt/jdk/lib/jrt-fs.jar","runtime":true},
        {"id":"r2","name":"java.base","path":"/opt/jdk/lib/jrt-fs.jar","runtime":true},
        {"id":"m","name":"util-1.jar","path":"/home/u/.m2/repository/dev/company/util/1/util-1.jar","runtime":false},
        {"id":"g","name":"lib-2.jar","path":"C:\\data\\caches\\modules-2\\files-2.1\\dev.company\\lib\\2\\hash\\lib-2.jar","runtime":false},
        {"id":"custom","name":"legacy.jar","path":"/home/u/libs/legacy.jar","runtime":false}
    ]})
}

fn rows(tree: &Tree) -> Value {
    tree.render()["view"][0]["items"].take()
}

fn toggle(tree: &mut Tree, row: &Value, open: bool, expected: &[&str], entries: Value) {
    let mut invoked = false;
    tree.toggle(row["id"].as_str().unwrap(), open, |args| {
        assert_eq!(args, expected);
        invoked = true;
        Some(json!({"version":1,"entries":entries}))
    });
    assert_eq!(invoked, !expected.is_empty());
}

#[test]
fn the_current_model_decides_which_runtime_packages_and_classes_to_open() {
    let mut tree = Tree::new(
        roots(),
        &[JdtJavaRuntime {
            name: "JavaSE-17".into(),
            path: "/opt/jdk".into(),
            is_default: true,
        }],
        false,
    );
    let initial = rows(&tree);
    assert_eq!(initial.as_array().unwrap().len(), 4);
    assert_eq!(initial[0]["label"], "JDK 17");
    let labels = initial
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    for label in [
        "legacy.jar",
        "Maven: dev.company:util:1",
        "Gradle: dev.company:lib:2",
    ] {
        assert!(labels.contains(&label));
    }
    assert!(!initial.to_string().contains("/home/u"));
    toggle(&mut tree, &initial[0], true, &[], Value::Null);
    let module = rows(&tree)[0]["children"][0].clone();
    assert_eq!(module["label"], "java.base");
    toggle(
        &mut tree,
        &module,
        true,
        &["r2"],
        json!(["java.util", "java.lang", "java.util", "bad\npkg"]),
    );
    let packages = rows(&tree)[0]["children"][0]["children"].clone();
    assert_eq!(packages.as_array().unwrap().len(), 2);
    assert_eq!(packages[1]["label"], "java.util");
    let uri = "jdt://contents/java.base/java.util/ArrayList.java?=demo%5C/lib%3Cjava.util";
    toggle(
        &mut tree,
        &packages[1],
        true,
        &["r2", "java.util"],
        json!([
            {"name":"ArrayList","uri":uri},{"name":"File","uri":"file:///etc"},
            {"name":"Other","uri":"jdt://contents/invalid name"},
            {"name":"Large","uri":format!("jdt://contents/{}","x".repeat(2040))}
        ]),
    );
    let classes = rows(&tree)[0]["children"][0]["children"][1]["children"].clone();
    assert_eq!(classes.as_array().unwrap().len(), 1);
    assert_eq!(classes[0]["contentURI"], uri);
    assert_eq!(classes[0]["icon"], "class");
    toggle(&mut tree, &module, false, &[], Value::Null);
    assert_eq!(rows(&tree)[0]["children"][0], module);
    toggle(&mut tree, &initial[0], false, &[], Value::Null);
    assert_eq!(rows(&tree), initial);
}

#[test]
fn large_libraries_can_show_the_last_package_without_exceeding_the_project_view() {
    let mut tree = Tree::new(roots(), &[], true);
    let lib = rows(&tree)[1].clone();
    toggle(
        &mut tree,
        &lib,
        true,
        &["g"],
        json!((0..6000)
            .map(|i| format!("lib.p{i:04}"))
            .collect::<Vec<_>>()),
    );
    let groups = rows(&tree)[1]["children"].clone();
    let groups = groups.as_array().unwrap();
    assert!(groups.len() < 100);
    let last = groups.last().unwrap();
    toggle(&mut tree, last, true, &[], Value::Null);
    assert!(rows(&tree).to_string().contains("\"label\":\"lib.p5999\""));
    for group in groups.iter().rev().skip(1) {
        toggle(&mut tree, group, true, &[], Value::Null);
    }
    assert!(rows(&tree).to_string().matches("\"id\":").count() <= 2000);
    assert!(tree.render().to_string().len() < 3 * 1024 * 1024);
}

#[test]
fn foreign_or_hidden_items_cannot_trigger_a_query() {
    let mut tree = Tree::new(roots(), &[], false);
    let before = rows(&tree);
    for key in ["", "r1", "../../other", "java.base"] {
        tree.toggle(key, true, |_| panic!("queried unknown item"));
    }
    assert_eq!(rows(&tree), before);
}
