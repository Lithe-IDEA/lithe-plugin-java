//! A Project view holds the server's opaque handles only for this instance.
//! The host sees stable row IDs and the original JDT URI of each class.
//! JDT alone chooses roots, source attachments and the decompiler.
use lithe_java_domain::lsp::languages::jdt::JdtJavaRuntime;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

mod session;
pub use session::{LibraryViews, FUNCTION};
#[cfg(test)]
mod tests;

const GROUP: usize = 128;

struct Tree {
    roots: Vec<Row>,
    zh: bool,
}

struct Row {
    id: String,
    label: String,
    icon: &'static str,
    source: Source,
    expanded: bool,
    children: Vec<Row>,
    limited: bool,
}

enum Source {
    Query(Vec<String>),
    Group,
    Class(String),
    Notice,
}

fn local(zh: bool, en: &'static str, cn: &'static str) -> &'static str {
    if zh {
        cn
    } else {
        en
    }
}

fn valid(s: &str) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control)
}

fn row_id(parent: &str, key: &str) -> String {
    let mut h = Sha256::new();
    h.update(parent);
    h.update([0]);
    h.update(key);
    format!("lib{}", lithe_java_domain::hex(h.finalize()))[..35].to_owned()
}

impl Row {
    fn new(id: String, label: &str, icon: &'static str, source: Source) -> Self {
        Self {
            id,
            label: label.chars().take(220).collect(),
            icon,
            source,
            expanded: false,
            children: Vec::new(),
            limited: false,
        }
    }
    fn group(id: String, label: &str, children: Vec<Row>) -> Self {
        Self {
            children,
            ..Self::new(id, label, "library", Source::Group)
        }
    }
    fn notice(parent: &str, label: &str) -> Self {
        Self::new(row_id(parent, "notice"), label, "library", Source::Notice)
    }
    fn render(&self, zh: bool) -> Value {
        let mut out = json!({"id":self.id,"label":self.label,"icon":self.icon});
        match &self.source {
            Source::Class(uri) => out["contentURI"] = json!(uri),
            Source::Notice => {}
            _ => {
                out["hasChildren"] = json!(true);
                if self.expanded {
                    out["expanded"] = json!(true);
                    out["children"] = if self.limited {
                        let notice = Self::notice(
                            &self.id,
                            local(
                                zh,
                                "Collapse another branch, then reopen this one",
                                "请收起其他分支，然后重新展开此项",
                            ),
                        );
                        json!([notice.render(zh)])
                    } else {
                        Value::Array(self.children.iter().map(|c| c.render(zh)).collect())
                    };
                }
            }
        }
        out
    }
    fn find<'a>(rows: &'a mut [Row], id: &str) -> Option<&'a mut Row> {
        for row in rows {
            if row.id == id {
                return Some(row);
            }
            if row.expanded && !row.limited {
                if let Some(found) = Self::find(&mut row.children, id) {
                    return Some(found);
                }
            }
        }
        None
    }
    fn collapse(&mut self) {
        self.expanded = false;
        self.limited = false;
        if matches!(self.source, Source::Query(_)) {
            self.children.clear();
        } else {
            self.children.iter_mut().for_each(Self::collapse);
        }
    }
    fn count(&self, items: &mut usize, bytes: &mut usize) {
        *items += 1;
        *bytes += 160 + 2 * self.label.len();
        if let Source::Class(uri) = &self.source {
            *bytes += 2 * uri.len();
        }
        if self.limited {
            *items += 1;
            *bytes += 320;
        } else if self.expanded {
            for row in &self.children {
                row.count(items, bytes);
            }
        }
    }
}

/// Prefer the resolved artifact identity, retaining a classifier when present.
/// A project-local JAR with no repository coordinates keeps its file name.
fn library_label(path: &str, name: &str) -> String {
    let path = path.replace('\\', "/");
    let coordinate = if let Some((_, tail)) = path.rsplit_once("/modules-2/files-2.1/") {
        match tail.split('/').collect::<Vec<_>>().as_slice() {
            [group, artifact, version, _, file] if *file == name => {
                Some(("Gradle", *group, *artifact, *version))
            }
            _ => None,
        }
    } else if let Some((_, tail)) = path.rsplit_once("/.m2/repository/") {
        match tail.rsplitn(4, '/').collect::<Vec<_>>().as_slice() {
            [file, version, artifact, group] if *file == name => {
                Some(("Maven", *group, *artifact, *version))
            }
            _ => None,
        }
    } else {
        None
    };
    if let Some((tool, group, artifact, version)) = coordinate {
        let classifier = name
            .strip_suffix(".jar")
            .and_then(|stem| stem.strip_prefix(&format!("{artifact}-{version}-")))
            .map(|classifier| format!(":{classifier}"))
            .unwrap_or_default();
        let label = format!(
            "{tool}: {}:{artifact}:{version}{classifier}",
            group.replace('/', ".")
        );
        if valid(&label) {
            return label;
        }
    }
    name.to_owned()
}

fn runtime(path: &str, runtimes: &[JdtJavaRuntime]) -> (String, String) {
    let archive = Path::new(path);
    let home = archive.parent().and_then(Path::parent).unwrap_or(archive);
    let home = if home.ends_with("jre") {
        home.parent().unwrap_or(home)
    } else {
        home
    };
    let label = runtimes
        .iter()
        .find(|r| home == Path::new(&r.path))
        .map(|r| {
            let release = r
                .name
                .trim_start_matches("JavaSE-")
                .trim_start_matches("1.");
            format!("JDK {release}")
        })
        .unwrap_or_else(|| {
            let name = home
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| valid(n) && *n != "Home");
            name.map(|s| format!("JDK {s}"))
                .unwrap_or_else(|| "JDK".into())
        });
    (home.to_string_lossy().into_owned(), label)
}

fn entries(value: &Value) -> impl Iterator<Item = &Value> {
    value["entries"]
        .as_array()
        .filter(|_| value["version"] == 1)
        .into_iter()
        .flatten()
        .take(8192)
}

fn grouped(mut rows: Vec<Row>, parent: &str, zh: bool, reply: &Value) -> Vec<Row> {
    rows.sort_by(|a, b| a.label.cmp(&b.label).then(a.id.cmp(&b.id)));
    if rows.len() > 2 * GROUP {
        let mut groups = Vec::new();
        let mut items = rows.into_iter().peekable();
        while items.peek().is_some() {
            let chunk: Vec<_> = items.by_ref().take(GROUP).collect();
            let first = &chunk[0];
            let last = &chunk[chunk.len() - 1];
            let id = row_id(parent, &format!("range-{}", first.id));
            let label = format!("{} … {}", first.label, last.label);
            groups.push(Row::group(id, &label, chunk));
        }
        rows = groups;
    }
    if reply["truncated"] == true {
        rows.push(Row::notice(
            parent,
            local(
                zh,
                "Only the first 8192 entries are available",
                "仅显示前 8192 项",
            ),
        ));
    } else if rows.is_empty() {
        rows.push(Row::notice(
            parent,
            local(zh, "No classes found", "未找到类"),
        ));
    }
    rows
}

fn children(reply: Value, args: &[String], id: &str, zh: bool) -> Vec<Row> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for entry in entries(&reply) {
        if args.len() == 1 {
            let Some(pkg) = entry.as_str() else { continue };
            if (!pkg.is_empty() && !valid(pkg)) || !seen.insert(pkg) {
                continue;
            }
            let label = if pkg.is_empty() {
                local(zh, "<default package>", "<默认包>")
            } else {
                pkg
            };
            rows.push(Row::new(
                row_id(id, pkg),
                label,
                "package",
                Source::Query(vec![args[0].clone(), pkg.into()]),
            ));
        } else {
            let (Some(name), Some(uri)) = (entry["name"].as_str(), entry["uri"].as_str()) else {
                continue;
            };
            if !valid(name)
                || uri.len() > 2048
                || !uri.starts_with("jdt://contents/")
                || uri
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
                || !seen.insert(uri)
            {
                continue;
            }
            rows.push(Row::new(
                row_id(id, uri),
                name,
                "class",
                Source::Class(uri.into()),
            ));
        }
    }
    grouped(rows, id, zh, &reply)
}

impl Tree {
    fn new(reply: Value, runtimes: &[JdtJavaRuntime], zh: bool) -> Self {
        let mut libraries = Vec::new();
        let mut jdks = BTreeMap::<String, (String, Vec<Row>)>::new();
        let mut seen = HashSet::new();
        for entry in entries(&reply) {
            let (Some(id), Some(name), Some(path)) = (
                entry["id"].as_str(),
                entry["name"].as_str(),
                entry["path"].as_str(),
            ) else {
                continue;
            };
            if id.is_empty() || !valid(name) || !seen.insert(id) {
                continue;
            }
            let source = Source::Query(vec![id.into()]);
            if entry["runtime"] == true {
                let (home, label) = runtime(path, runtimes);
                jdks.entry(home)
                    .or_insert_with(|| (label, vec![]))
                    .1
                    .push(Row::new(row_id("module", id), name, "archive", source));
            } else {
                libraries.push(Row::new(
                    row_id("library", id),
                    &library_label(path, name),
                    "archive",
                    source,
                ));
            }
        }
        let mut roots = Vec::new();
        for (home, (label, modules)) in jdks {
            let id = row_id("runtime", &home);
            let modules = grouped(modules, &id, zh, &Value::Null);
            roots.push(Row::group(id, &label, modules));
        }
        if !libraries.is_empty() || reply["truncated"] == true {
            roots.extend(grouped(libraries, "libraries", zh, &reply));
        }
        if roots.is_empty() {
            let mut row = Row::notice(
                "root",
                local(
                    zh,
                    "Waiting for Java project import. Double-click to refresh.",
                    "正在等待导入 Java 项目，双击刷新",
                ),
            );
            row.icon = "refresh";
            row.id = "reload".into();
            roots.push(row);
        }
        Self { roots, zh }
    }

    fn toggle(&mut self, id: &str, open: bool, query: impl FnOnce(&[String]) -> Option<Value>) {
        let Some(row) = Row::find(&mut self.roots, id) else {
            return;
        };
        if !open {
            row.collapse();
            return;
        }
        if row.expanded {
            return;
        }
        match &row.source {
            Source::Query(args) => {
                row.children = match query(args) {
                    Some(reply) => children(reply, args, &row.id, self.zh),
                    None => vec![Row::notice(
                        id,
                        local(
                            self.zh,
                            "Unable to load. Collapse and reopen to retry.",
                            "加载失败，请收起再展开以重试",
                        ),
                    )],
                };
            }
            Source::Group => {}
            _ => return,
        }
        row.expanded = true;
        let (mut count, mut bytes) = (0, 0);
        for root in &self.roots {
            root.count(&mut count, &mut bytes);
        }
        if count > 1800 || bytes > 2700 * 1024 {
            if let Some(row) = Row::find(&mut self.roots, id) {
                row.collapse();
                row.expanded = true;
                row.limited = true;
            }
        }
    }

    fn retain_expanded(&mut self, previous: &mut Tree) {
        fn restore(current: &mut [Row], previous: &mut [Row]) {
            for fresh in current {
                let Some(old) = previous
                    .iter_mut()
                    .find(|row| row.id == fresh.id && row.expanded && !row.limited)
                else {
                    continue;
                };
                fresh.expanded = true;
                match &fresh.source {
                    Source::Query(_) => fresh.children = std::mem::take(&mut old.children),
                    Source::Group => restore(&mut fresh.children, &mut old.children),
                    _ => {}
                }
            }
        }
        restore(&mut self.roots, &mut previous.roots);
    }

    fn render(&self) -> Value {
        let items: Vec<_> = self.roots.iter().map(|item| item.render(self.zh)).collect();
        json!({"view":[{"type":"tree","id":"libraries","items":items}]})
    }
}
