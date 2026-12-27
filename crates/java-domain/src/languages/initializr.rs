//! Interpret Initializr v2 metadata locally. Only names, IDs, descriptions and
//! version constraints are projected into the host's generic option lists.
//! Service links and generation instructions never enter the form.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Bound, RangeBounds};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Qualifier {
    Milestone(u32),
    Candidate(u32),
    BuildSnapshot,
    Snapshot,
    Final,
}

type Release = (u32, u32, u32, Qualifier);

fn number(text: &str) -> Option<u32> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())?
}

fn release(name: &str) -> Option<Release> {
    let mut parts = name.trim().splitn(3, '.');
    let major = number(parts.next()?)?;
    let minor = number(parts.next()?)?;
    let patch = parts.next()?;
    let (patch, suffix) = patch.split_once(['-', '.']).unwrap_or((patch, "RELEASE"));
    let qualifier = match suffix {
        "RELEASE" => Qualifier::Final,
        "SNAPSHOT" => Qualifier::Snapshot,
        "BUILD-SNAPSHOT" => Qualifier::BuildSnapshot,
        other if other.starts_with('M') => Qualifier::Milestone(number(&other[1..])?),
        other => Qualifier::Candidate(number(other.strip_prefix("RC")?)?),
    };
    Some((major, minor, number(patch)?, qualifier))
}

fn range(raw: &str) -> Option<(Bound<Release>, Bound<Release>)> {
    let raw = raw.trim();
    let Some((low, high)) = raw.split_once(',') else {
        return Some((Bound::Included(release(raw)?), Bound::Unbounded));
    };
    let lower = if let Some(value) = low.strip_prefix('[') {
        Bound::Included(release(value)?)
    } else {
        Bound::Excluded(release(low.strip_prefix('(')?)?)
    };
    let upper = if let Some(value) = high.strip_suffix(']') {
        Bound::Included(release(value)?)
    } else {
        Bound::Excluded(release(high.strip_suffix(')')?)?)
    };
    Some((lower, upper))
}

fn label(value: &Value) -> Option<String> {
    let text = value
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

/// Decode the selected server's dependency groups, preserving server order
/// and skipping features which no advertised release supports. Invalid input
/// falls back to the plugin's packaged form rather than guessing a range.
pub fn initializr_choices(metadata: &Value) -> Option<Value> {
    let boot = &metadata["bootVersion"];
    let default = boot["default"].as_str()?;
    let versions = boot["values"].as_array()?;
    if versions.is_empty() || versions.len() > 16 {
        return None;
    }
    let mut selectors = Vec::new();
    let mut releases = Vec::new();
    for item in versions {
        let id = item["id"].as_str()?;
        releases.push((id, release(id)?));
        selectors.push(json!({"value":id,"title":label(&item["name"])?}));
    }
    if !releases.iter().any(|(id, _)| *id == default) {
        return None;
    }

    let mut items = Vec::new();
    let mut ids = BTreeSet::new();
    let mut available = BTreeMap::new();
    for group in metadata["dependencies"]["values"].as_array()? {
        let title = label(&group["name"])?;
        for entry in group["values"].as_array()? {
            let id = entry["id"].as_str()?;
            if !ids.insert(id) || ids.len() > 512 {
                return None;
            }
            if let Some(constraint) = entry.get("versionRange") {
                let bounds = range(constraint.as_str()?)?;
                let allowed: Vec<_> = releases
                    .iter()
                    .filter(|(_, version)| bounds.contains(version))
                    .map(|(v, _)| *v)
                    .collect();
                if allowed.is_empty() {
                    continue;
                }
                if allowed.len() < releases.len() {
                    available.insert(id, allowed);
                }
            }
            let mut option = json!({"value":id,"title":label(&entry["name"])?,"group":title});
            if let Some(description) = label(&entry["description"]) {
                option["description"] = Value::String(description);
            }
            items.push(option);
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(json!({"default":default,"selectors":selectors,"items":items,"availableFor":available}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn metadata() -> Value {
        json!({
            "bootVersion":{"default":"4.0.0","values":[
               {"id":"4.1.0-M2","name":"4.1.0 (M2)"},
               {"id":"4.0.0","name":"4.0.0"},
               {"id":"3.5.2","name":"3.5.2"}
            ]},
            "dependencies":{"values":[{"name":"Web", "values":[
               {"id":"http","name":"HTTP","description":"A\nserver", "_links":{"guide":{"href":"ignore"}}},
               {"id":"legacy","name":"Legacy","versionRange":"[3.5.0,4.0.0)"},
               {"id":"new","name":"New","versionRange":"4.0.0"},
               {"id":"old","name":"Old","versionRange":"[1.0.0,2.0.0)"},
               {"id":"preview","name":"Preview","versionRange":"(4.0.0,4.1.0-M2]"}
            ]}]}
        })
    }

    #[test]
    fn reflects_the_servers_default_names_groups_and_version_constraints() {
        let choices = initializr_choices(&metadata()).unwrap();
        assert_eq!(choices["default"], "4.0.0");
        assert_eq!(
            choices["selectors"][0],
            json!({"value":"4.1.0-M2","title":"4.1.0 (M2)"})
        );
        assert_eq!(
            choices["items"][0],
            json!({"value":"http","title":"HTTP","description":"A server","group":"Web"})
        );
        assert_eq!(choices["items"].as_array().unwrap().len(), 4);
        assert_eq!(
            choices["availableFor"],
            json!({"legacy":["3.5.2"],"new":["4.1.0-M2","4.0.0"],"preview":["4.1.0-M2"]})
        );
    }

    #[test]
    fn metadata_does_not_expand_unsupported_or_malformed_ranges() {
        for broken in ["[4,5)", "invalid", "(4.0.0,4.1.0-RC1", "4.0.0-U1"] {
            let mut meta = metadata();
            meta["dependencies"]["values"][0]["values"][1]["versionRange"] = json!(broken);
            assert!(initializr_choices(&meta).is_none(), "{broken}");
        }
        let mut meta = metadata();
        meta["bootVersion"]["default"] = json!("unlisted");
        assert!(initializr_choices(&meta).is_none());
        assert!(initializr_choices(&Value::Null).is_none());
    }

    #[test]
    fn compares_numbered_milestones_and_releases_as_numbers() {
        let parse = |s| release(s).unwrap();
        assert!(parse("3.10.0") > parse("3.9.0"));
        assert!(parse("3.0.0-M10") > parse("3.0.0-M2"));
        assert!(parse("3.0.0-RC1") > parse("3.0.0-M10"));
        assert!(parse("3.0.0-SNAPSHOT") < parse("3.0.0"));
        assert_eq!(parse("2.0.0.RELEASE"), parse("2.0.0"));
    }
}
