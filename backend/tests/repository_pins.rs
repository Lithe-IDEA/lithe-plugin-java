//! Offline checks of what the repository pins: the plugin SDK the backend
//! links, the plugin manifest and its packaged files, and the third-party
//! inputs the package scripts download.
//!
//! These checks only read files in the repository, so they run on every
//! platform in `cargo test`; the assembled package is checked separately by
//! `scripts/verify-package.sh`.

use lithe_java_backend::jdtls::SERVER_HOME_SETTING;
use lithe_java_backend::launch::{
    EXTENSIONS_DIRECTORY, LAUNCH_FUNCTION_ID, MINIMUM_SERVER_JAVA_VERSION, PACKAGE_LAYOUT,
    SERVER_RUNTIME_TOOL,
};
use lithe_java_backend::managed_runtimes::{JDK_VERSION, RESOLVE_FUNCTION_ID};
use lithe_java_backend::settings_view::SETTINGS_VIEW_FUNCTION_ID;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const PLUGIN_ID: &str = "io.github.lithe-idea.java-support";

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("backend/ has a parent")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    let path = repository_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn read_json(relative: &str) -> Value {
    serde_json::from_str(&read(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("{key} is not a string in {value}"))
}

#[test]
fn cargo_resolves_the_sdk_commit_recorded_in_the_lock() {
    let lock = read_json("sdk.lock.json");
    let repository = text(&lock, "repository");
    let revision = text(&lock, "commit");
    let commit = text(&lock, "commit");
    assert_eq!(commit.len(), 40, "the lock must name a full commit");

    let manifest = read("backend/Cargo.toml");
    let dependency =
        format!(r#"lithe-plugin-sdk = {{ git = "{repository}", rev = "{revision}" }}"#);
    assert!(
        manifest.lines().any(|line| line.trim() == dependency),
        "backend/Cargo.toml must depend on `{dependency}`"
    );

    let cargo_lock = read("Cargo.lock");
    let source = format!(r#"source = "git+{repository}?rev={revision}#{commit}""#);
    let package = cargo_lock
        .split("[[package]]")
        .find(|package| package.contains("name = \"lithe-plugin-sdk\""))
        .expect("Cargo.lock resolves lithe-plugin-sdk");
    assert!(
        package.contains(&source),
        "Cargo.lock must resolve {source}, found:{package}"
    );
    assert!(package.contains(&format!("version = \"{}\"", text(&lock, "version"))));
}

#[test]
fn the_manifest_keeps_the_community_identity_and_launches_the_packaged_backend() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    assert_eq!(text(&manifest, "id"), PLUGIN_ID);
    assert_eq!(manifest["schemaVersion"], 0);
    // Lithe Store lists only unsigned community packages: the vendor is the
    // organization namespace and the package carries no publisher signature,
    // so nothing may require one or ask the host to check it.
    let vendor = &manifest["vendor"];
    assert_eq!(text(vendor, "id"), "io.github.lithe-idea");
    assert_eq!(text(vendor, "displayName"), "Lithe Community");
    assert_eq!(text(vendor, "signatureRequirement"), "none");
    assert!(
        vendor.get("bundledSignatureRequirement").is_none(),
        "a community package has no bundled signature requirement"
    );
    assert!(
        manifest["requires"].get("packageTrust").is_none(),
        "packageTrust only serves vendor.bundledSignatureRequirement"
    );
    let version = text(&manifest, "version");
    assert!(
        version.split('.').count() == 3
            && version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())),
        "plugin version must be major.minor.patch: {version}"
    );
    // The host starts the binary this crate builds; scripts/assemble-package.sh
    // copies it to the path the manifest names, so the two must not drift.
    let launch = &manifest["backend"]["launch"];
    assert_eq!(text(launch, "kind"), "packaged");
    assert_eq!(
        text(launch, "path"),
        concat!("bin/", env!("CARGO_PKG_NAME")),
        "backend.launch.path must name the lithe-java-backend binary in bin/"
    );
}

#[test]
fn every_file_the_manifest_ships_from_the_repository_exists() {
    let plugin = repository_root().join(PLUGIN_ID);
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    let mut checked = 0;
    for generator in manifest["projectGenerators"].as_array().unwrap() {
        for key in ["path", "darkPath"] {
            let icon = text(&generator["icon"], key);
            assert!(plugin.join(icon).is_file(), "missing icon {icon}");
            checked += 1;
        }
        for step in generator["steps"].as_array().unwrap() {
            if let Some(source) = step["source"].as_str() {
                assert!(
                    plugin.join(source).is_dir(),
                    "missing template directory {source}"
                );
                checked += 1;
            }
        }
    }
    // Plain Java, Spring Boot and JavaFX ship icons and the local template
    // trees. Plain Maven and Gradle project types belong to their build plugins.
    assert!(
        checked >= 15,
        "expected icons and templates, checked {checked}"
    );
}

#[test]
fn language_server_launch_is_resolved_by_the_backend() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    let server = &manifest["languageServers"][0];
    let launch = &server["launch"];
    assert_eq!(text(launch, "kind"), "backend");
    assert_eq!(text(launch, "function"), LAUNCH_FUNCTION_ID);
    assert!(
        launch["timeoutMilliseconds"]
            .as_u64()
            .is_some_and(|value| value > 0),
        "a backend launch must bound how long the host waits for the function"
    );
    // The contract reserves these for declarative launches; the backend's
    // answer carries their values instead.
    for forbidden in [
        "arguments",
        "validationArguments",
        "runtimeDependencies",
        "initializationOptions",
        "hostIntegration",
    ] {
        assert!(
            server.get(forbidden).is_none(),
            "languageServers[0].{forbidden} must not accompany a backend launch"
        );
    }
    let requires = &manifest["requires"];
    assert!(requires.get("serverProcess").is_none());
    assert!(requires.get("executableResolution").is_none());
    assert_eq!(requires["backend"], 0);
    assert_eq!(manifest["pluginAPIVersion"], 0);
}

#[test]
fn package_scripts_name_every_path_the_backend_resolves() {
    // plugin.json does not list the packaged JDT LS extensions, so the
    // scripts that assemble and verify the package are held to the backend's
    // layout.
    for script in ["scripts/assemble-package.sh", "scripts/verify-package.sh"] {
        let source = read(script);
        for path in PACKAGE_LAYOUT {
            assert!(
                path.starts_with(&format!("{EXTENSIONS_DIRECTORY}/")),
                "{path} must stay inside {EXTENSIONS_DIRECTORY}/"
            );
            assert!(
                !path.split('/').any(|part| part == ".."),
                "{path} must not leave the package"
            );
            assert!(source.contains(path), "{script} does not check {path}");
        }
    }
}

#[test]
fn the_java_installation_provider_matches_the_backend_registration() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    assert_eq!(manifest["requires"]["toolchainProviders"], 0);
    assert!(
        manifest["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|permission| permission == "toolchains.provide"),
        "the provider permission is missing"
    );
    let providers = manifest["toolchainProviders"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(
        providers[0]["id"],
        lithe_java_backend::toolchain_provider::PROVIDER_ID
    );
    assert_eq!(providers[0]["tools"], serde_json::json!(["java"]));
    assert!(
        providers[0].get("watchFiles").is_none(),
        "installation-only providers omit watchFiles"
    );
}

#[test]
fn the_language_service_jdk_is_separate_from_the_project_jdk() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    let tools: Vec<&str> = manifest["requiresTools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool.as_str().unwrap())
        .collect();
    assert_eq!(tools, ["java", SERVER_RUNTIME_TOOL]);
    let definitions = manifest["toolDefinitions"].as_array().unwrap();
    let runtime = definitions
        .iter()
        .find(|definition| definition["id"] == SERVER_RUNTIME_TOOL)
        .expect("the manifest defines the JDT LS runtime tool");
    let java = definitions
        .iter()
        .find(|definition| definition["id"] == "java")
        .unwrap();
    assert_eq!(manifest["requires"]["toolDefinitions"], 1);
    assert_eq!(text(java, "category"), "runtime");
    assert_eq!(text(java, "audience"), "user");
    assert_eq!(text(runtime, "category"), "runtime");
    assert_eq!(text(runtime, "audience"), "plugin");
    // Discovery reuses full JDK installations, not editor-specific JREs.
    let java_discovery = java["discovery"].as_array().unwrap();
    let runtime_discovery = runtime["discovery"].as_array().unwrap();
    assert!(
        runtime_discovery.len() <= 16,
        "Core allows at most 16 discovery entries per tool"
    );
    assert_eq!(runtime_discovery, java_discovery);
    assert_eq!(runtime["executableLayouts"], java["executableLayouts"]);
    let runtime_pattern = text(&runtime["version"], "pattern");
    let pattern = regex::Regex::new(runtime_pattern).unwrap();
    for rejected in [
        r#"java version "1.8.0_301""#,
        r#"openjdk version "11.0.20""#,
        r#"openjdk version "17.0.10""#,
        r#"openjdk version "20.0.2""#,
        r#"openjdk version "21.0.9""#,
        r#"openjdk version "24.0.2""#,
        r#"openjdk version "26.0.1""#,
        r#"openjdk version "250.0.1""#,
    ] {
        assert!(!pattern.is_match(rejected), "{rejected}");
    }
    for version in ["25", "25.0.1", "25.0.5.0.2"] {
        let output = format!("openjdk version \"{version}\" LTS");
        assert_eq!(&pattern.captures(&output).unwrap()[1], version);
    }
    // It exports nothing, so JDT LS keeps the environment the host gives it.
    assert!(runtime.get("exports").is_none());
    assert!(runtime.get("pathPrepend").is_none());

    let setting = manifest["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["id"] == SERVER_HOME_SETTING)
        .expect("the manifest declares the JDT LS folder setting");
    assert_eq!(text(setting, "type"), "directory");
    assert_eq!(text(setting, "default"), "");

    let pins = read_json("third_party/jdtls/manifest.json");
    assert!(pins["minimumJavaVersion"].as_u64().unwrap() <= MINIMUM_SERVER_JAVA_VERSION);
}

#[test]
fn optional_project_jdks_are_pinned_separately_from_the_service() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    let managed = &manifest["managedRuntimes"];
    let offers = managed["toolDownloads"].as_array().unwrap();
    let releases = [
        ("temurin-8", "8.0", "jdk8u514-b01"),
        ("temurin-11", "11.0.33.1", "jdk-11.0.33.1+1"),
        ("temurin-17", "17.0.21.1", "jdk-17.0.21.1+2"),
        ("temurin-21", "21.0.13.1", "jdk-21.0.13.1+2"),
        ("temurin-25", "25.0.5.1", "jdk-25.0.5.1+2"),
        ("zulu-8", "8.0", "zulu8.98.0.201-ca-jdk8.0.514"),
        ("microsoft-11", "11.0.33.1", "jdk-11.0.33.1+1"),
        ("microsoft-17", "17.0.21.1", "jdk-17.0.21.1+2"),
        ("microsoft-21", "21.0.13.1", "jdk-21.0.13.1+2"),
        ("microsoft-25", "25.0.5.1", "jdk-25.0.5.1+2"),
    ];
    let java = manifest["toolDefinitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["id"] == "java")
        .unwrap();
    let probe = regex::Regex::new(text(&java["version"], "pattern")).unwrap();
    assert_eq!(offers.len(), releases.len());
    let mut digests = std::collections::BTreeSet::new();
    for (id, version, prefix) in releases {
        let offer = offers.iter().find(|offer| offer["id"] == id).unwrap();
        let major = version.split('.').next().unwrap();
        let reported = if major == "8" { "1.8.0_514" } else { version };
        let tag = prefix.replace('+', "%2B");
        let build = match prefix.strip_prefix("jdk-") {
            Some(release) => release.replace('+', "_"),
            None => "8u514b01".to_owned(),
        };
        let output = format!("openjdk version \"{reported}\"");
        assert_eq!(&probe.captures(&output).unwrap()[1], version);
        assert_eq!(offer["tool"], "java");
        assert_eq!(offer["version"], version);
        let mut targets = std::collections::BTreeSet::new();
        for artifact in offer["artifacts"].as_array().unwrap() {
            let os = text(artifact, "os");
            let arch = text(artifact, "arch");
            assert!(targets.insert((os, arch)));
            let windows = os == "windows";
            let ext = if windows { "zip" } else { "tar.gz" };
            let cpu = if arch == "arm64" { "aarch64" } else { "x64" };
            let url = text(artifact, "url");
            if id == "zulu-8" {
                let platform = match os {
                    "macos" => "macosx",
                    "windows" => "win",
                    _ => os,
                };
                let root = format!("{prefix}-{platform}_{cpu}");
                assert_eq!(url, format!("https://cdn.azul.com/zulu/bin/{root}.{ext}"));
                assert_eq!(artifact["stripPrefix"], root);
            } else if id.starts_with("microsoft-") {
                assert!(url.starts_with("https://download.visualstudio.microsoft.com/download/pr/"));
                assert!(url.ends_with(&format!("/microsoft-jdk-{version}-{os}-{cpu}.{ext}")));
                assert_eq!(artifact["stripPrefix"], prefix);
            } else {
                let platform = if os == "macos" { "mac" } else { os };
                assert_eq!(url, format!("https://github.com/adoptium/temurin{major}-binaries/releases/download/{tag}/OpenJDK{major}U-jdk_{cpu}_{platform}_hotspot_{build}.{ext}"));
                assert_eq!(artifact["stripPrefix"], prefix);
            }
            assert_eq!(artifact["archive"], ext);
            assert_eq!(
                artifact["home"],
                if os == "macos" { "Contents/Home" } else { "" }
            );
            assert_eq!(
                artifact["executable"],
                if windows { "bin/java.exe" } else { "bin/java" }
            );
            assert_sha256(text(artifact, "sha256"), "project JDK");
            assert!(digests.insert(text(artifact, "sha256")));
        }
        let mut expected = std::collections::BTreeSet::from([
            ("linux", "arm64"),
            ("linux", "x86_64"),
            ("macos", "arm64"),
            ("macos", "x86_64"),
            ("windows", "x86_64"),
        ]);
        if id == "temurin-8" {
            expected.remove(&("macos", "arm64"));
        }
        if id.starts_with("microsoft-") {
            expected.insert(("windows", "arm64"));
        }
        assert_eq!(targets, expected, "{id}");
    }
    assert!(managed["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["tool"] != "java"));
}

#[test]
fn managed_dependencies_pin_all_six_platforms_and_bind_only_the_service_tool() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    assert_eq!(manifest["requires"]["managedRuntimes"], 1);
    assert!(manifest["permissions"]
        .as_array()
        .unwrap()
        .contains(&Value::String("runtimes.install".into())));
    let managed = &manifest["managedRuntimes"];
    assert_eq!(managed["resolve"]["function"], RESOLVE_FUNCTION_ID);
    assert!(managed["resolve"]["timeoutMilliseconds"].as_u64().unwrap() > 0);
    let dependencies = managed["dependencies"].as_array().unwrap();
    assert_eq!(dependencies.len(), 2);
    let pins = read_json("third_party/jdtls/manifest.json");
    for dependency in dependencies {
        let artifacts = dependency["artifacts"].as_array().unwrap();
        let mut platforms = std::collections::BTreeSet::new();
        for artifact in artifacts {
            assert!(platforms.insert((text(artifact, "os"), text(artifact, "arch"))));
            assert!(text(artifact, "url").starts_with("https://"));
            assert_sha256(
                artifact["sha256"].as_str().expect("archive checksum"),
                "managed runtime archive",
            );
            if dependency["id"] == "jdk" {
                assert_eq!(dependency["tool"], SERVER_RUNTIME_TOOL);
                assert_eq!(dependency["version"], JDK_VERSION);
                let expected_prefix = if artifact["os"] == "windows" && artifact["arch"] == "arm64"
                {
                    "jdk-25.0.5.0.2+1"
                } else {
                    "jdk-25.0.5+8"
                };
                assert_eq!(artifact["stripPrefix"], expected_prefix);
                let windows = artifact["os"] == "windows";
                assert_eq!(artifact["archive"], if windows { "zip" } else { "tar.gz" });
                assert_eq!(
                    artifact["executable"],
                    if windows { "bin/java.exe" } else { "bin/java" }
                );
                assert_eq!(
                    artifact["home"],
                    if artifact["os"] == "macos" {
                        "Contents/Home"
                    } else {
                        ""
                    }
                );
            } else {
                assert_eq!(dependency["id"], "jdtls");
                assert!(dependency.get("tool").is_none());
                assert_eq!(dependency["version"], pins["version"]);
                assert_eq!(artifact["url"], pins["archiveURL"]);
                assert_eq!(artifact["sha256"], pins["archiveSHA256"]);
                let mirrors = artifact["mirrors"].as_array().expect("jdtls mirrors array");
                assert!(!mirrors.is_empty(), "jdtls mirrors must not be empty");
                for mirror in mirrors {
                    assert!(
                        mirror
                            .as_str()
                            .is_some_and(|value| value.starts_with("https://")),
                        "jdtls mirror must be HTTPS: {mirror}"
                    );
                }
                assert_eq!(artifact["mirrors"], pins["archiveMirrors"]);
            }
        }
        assert_eq!(
            platforms,
            std::collections::BTreeSet::from([
                ("linux", "x86_64"),
                ("linux", "arm64"),
                ("macos", "x86_64"),
                ("macos", "arm64"),
                ("windows", "x86_64"),
                ("windows", "arm64"),
            ])
        );
    }
    let profile = read_json("third_party/jdtls/runtime-files.json");
    assert_eq!(profile["version"], pins["version"]);
    assert_eq!(profile["archiveSHA256"], pins["archiveSHA256"]);
}

#[test]
fn third_party_inputs_are_pinned_by_https_url_and_sha256() {
    let relative = "third_party/jdtls/manifest.json";
    let mut pins = 0;
    visit(&read_json(relative), &mut |key, value| {
        let lowered = key.to_ascii_lowercase();
        if lowered.ends_with("sha256") {
            assert_sha256(value, &format!("{relative} {key}"));
            pins += 1;
        } else if lowered.ends_with("url") {
            assert!(value.starts_with("https://"), "{relative} {key}: {value}");
        }
    });
    assert!(pins >= 4, "{relative} pins only {pins} checksums");
}

#[test]
fn every_fixture_is_valid_json() {
    // Some fixtures are contract samples kept for the host APIs that will
    // carry them (see MIGRATION.md); they must at least stay parseable.
    let mut directories = vec![repository_root().join("fixtures")];
    let mut parsed = 0;
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                let text = fs::read_to_string(&path).unwrap();
                serde_json::from_str::<Value>(&text)
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
                parsed += 1;
            }
        }
    }
    assert!(
        parsed >= 18,
        "expected the ported fixtures, parsed {parsed}"
    );
}

fn visit(value: &Value, check: &mut impl FnMut(&str, &str)) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                match child {
                    Value::String(text) => check(key, text),
                    other => visit(other, check),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| visit(item, check)),
        _ => {}
    }
}

fn assert_sha256(value: &str, label: &str) {
    assert!(
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{label} is not a lowercase SHA-256: {value}"
    );
}

#[test]
fn manifest_and_zh_hans_declare_setting_regions() {
    let manifest = read_json(&format!("{PLUGIN_ID}/plugin.json"));
    assert_eq!(manifest["requires"]["ui"], 0);
    assert!(
        manifest["permissions"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == "ui.contribute")),
        "permissions must include ui.contribute"
    );
    let regions = manifest["settingRegions"]
        .as_array()
        .expect("settingRegions must be an array");
    let language = regions
        .iter()
        .find(|region| region["id"] == "language")
        .expect("language settingRegion must exist");
    assert_eq!(text(&language["page"], "languageID"), "java");
    assert_eq!(
        text(&language["view"], "function"),
        SETTINGS_VIEW_FUNCTION_ID
    );
    assert!(
        language["keywords"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "language settingRegion keywords must be non-empty"
    );

    let compiler = regions
        .iter()
        .find(|region| region["id"] == "compiler")
        .expect("compiler settingRegion must exist");
    assert_eq!(text(&compiler["page"], "compilerID"), "java");
    assert_eq!(
        text(&compiler["view"], "function"),
        SETTINGS_VIEW_FUNCTION_ID
    );
    assert!(
        compiler["keywords"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "compiler settingRegion keywords must be non-empty"
    );

    let zh = read_json(&format!("{PLUGIN_ID}/l10n/zh-Hans.json"));
    for region_id in ["language", "compiler"] {
        let keywords = zh["settingRegions"][region_id]["keywords"]
            .as_array()
            .unwrap_or_else(|| panic!("zh-Hans settingRegions.{region_id}.keywords missing"));
        assert!(
            !keywords.is_empty()
                && keywords
                    .iter()
                    .all(|item| item.as_str().is_some_and(|s| !s.is_empty())),
            "zh-Hans settingRegions.{region_id}.keywords must contain non-empty strings"
        );
    }
}
