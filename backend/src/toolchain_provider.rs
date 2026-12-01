//! Installation facts the Java tool cannot declare as fixed discovery roots.
//!
//! Windows users can install a JDK on another fixed drive. The declarative
//! scans name only the system drive, so this provider enumerates fixed drive
//! roots itself and applies the same vendor-directory rules to each one.

use lithe_plugin_sdk::toolchains::{
    ToolchainInstallation, ToolchainQuery, ToolchainQueryError, ToolchainQueryResult,
    ToolchainWorkspace,
};
use lithe_plugin_sdk::Cancellation;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const PROVIDER_ID: &str = "installs";
const JAVA_TOOL: &str = "java";
const MAX_INSTALLATIONS: usize = 64;
const MAX_ROOT_ENTRIES: usize = 4096;

struct VendorScan {
    directory: &'static str,
    jdk_prefix_only: bool,
}

const VENDOR_SCANS: &[VendorScan] = &[
    VendorScan {
        directory: "Java",
        jdk_prefix_only: false,
    },
    VendorScan {
        directory: "Eclipse Adoptium",
        jdk_prefix_only: false,
    },
    VendorScan {
        directory: "Microsoft",
        jdk_prefix_only: true,
    },
    VendorScan {
        directory: "Zulu",
        jdk_prefix_only: false,
    },
    VendorScan {
        directory: "Amazon Corretto",
        jdk_prefix_only: false,
    },
    VendorScan {
        directory: "BellSoft",
        jdk_prefix_only: false,
    },
];

/// Answers one host query. The provider currently has facts only for Windows;
/// on other platforms the declarative discovery rules already cover their
/// standard installation locations.
pub fn query_installations(
    query: &ToolchainQuery,
    cancellation: &Cancellation,
) -> Result<ToolchainQueryResult, ToolchainQueryError> {
    cancellation.check()?;
    let mut result = ToolchainQueryResult::default();
    if !query.tools.iter().any(|tool| tool == JAVA_TOOL) {
        return Ok(result);
    }
    #[cfg(windows)]
    let drives = fixed_drive_roots();
    #[cfg(not(windows))]
    let drives = Vec::new();
    let (installations, watch) = scan_drives(&drives, query.workspace.as_ref(), cancellation)?;
    result.installations = installations;
    result.watch = watch;
    Ok(result)
}

fn scan_drives(
    drives: &[PathBuf],
    workspace: Option<&ToolchainWorkspace>,
    cancellation: &Cancellation,
) -> Result<(Vec<ToolchainInstallation>, Vec<String>), ToolchainQueryError> {
    let mut installations = Vec::new();
    let mut watch = Vec::new();
    let workspace_root = workspace.map(|workspace| {
        let root = PathBuf::from(&workspace.root);
        dunce::canonicalize(&root).unwrap_or(root)
    });
    for drive in drives {
        cancellation.check()?;
        for scan in VENDOR_SCANS {
            cancellation.check()?;
            let root = drive.join("Program Files").join(scan.directory);
            watch.push(root.to_string_lossy().into_owned());
            scan_vendor_root(
                &root,
                scan.jdk_prefix_only,
                cancellation,
                &mut installations,
                workspace_root.as_deref(),
            )?;
        }
    }
    installations.sort_by(|left, right| left.home.cmp(&right.home));
    installations.dedup_by(|right, left| {
        installation_key(Path::new(&left.home)) == installation_key(Path::new(&right.home))
    });
    Ok((installations, watch))
}

fn scan_vendor_root(
    root: &Path,
    jdk_prefix_only: bool,
    cancellation: &Cancellation,
    installations: &mut Vec<ToolchainInstallation>,
    workspace_root: Option<&Path>,
) -> Result<(), ToolchainQueryError> {
    if installations.len() >= MAX_INSTALLATIONS {
        return Ok(());
    }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for (index, entry) in entries.flatten().enumerate() {
        cancellation.check()?;
        if index >= MAX_ROOT_ENTRIES {
            break;
        }
        if installations.len() >= MAX_INSTALLATIONS {
            break;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with('.') || (jdk_prefix_only && !name.starts_with("jdk-")) {
            continue;
        }
        let home = entry.path();
        if !home.is_dir() || !java_executable(&home).is_file() {
            continue;
        }
        let Some(version) = release_version(&home) else {
            continue;
        };
        let home = dunce::canonicalize(&home).unwrap_or(home);
        if workspace_root.is_some_and(|root| home.starts_with(root)) {
            continue;
        }
        if installations.iter().any(|installation| {
            installation_key(Path::new(&installation.home)) == installation_key(&home)
        }) {
            continue;
        }
        installations.push(ToolchainInstallation {
            tool: JAVA_TOOL.to_string(),
            version,
            home: home.to_string_lossy().into_owned(),
        });
    }
    Ok(())
}

fn java_executable(home: &Path) -> PathBuf {
    #[cfg(windows)]
    return home.join("bin").join("java.exe");
    #[cfg(not(windows))]
    home.join("bin").join("java")
}

fn release_version(home: &Path) -> Option<String> {
    const RELEASE_BYTES: u64 = 4096;

    let mut bytes = Vec::new();
    fs::File::open(home.join("release"))
        .ok()?
        .take(RELEASE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let release = String::from_utf8_lossy(&bytes);
    for line in release.lines() {
        if let Some(value) = line.strip_prefix("JAVA_VERSION=") {
            return normalize_java_version(value.trim().trim_matches('"'));
        }
    }
    None
}

/// Matches the tool definition's probe capture: a leading `1.` is not part of
/// the major version, and suffixes such as `_151` or `+8` are not either.
fn normalize_java_version(raw: &str) -> Option<String> {
    let raw = raw.strip_prefix("1.").unwrap_or(raw);
    let bytes = raw.as_bytes();
    let mut end = 0;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    loop {
        if end >= bytes.len()
            || bytes[end] != b'.'
            || end + 1 >= bytes.len()
            || !bytes[end + 1].is_ascii_digit()
        {
            break;
        }
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
    }
    Some(raw[..end].to_string())
}

fn installation_key(path: &Path) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    return path.to_lowercase();
    #[cfg(not(windows))]
    path.into_owned()
}

#[cfg(windows)]
fn fixed_drive_roots() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

    let mut drives = Vec::new();
    for letter in b'A'..=b'Z' {
        let root: Vec<u16> = format!("{}:\\\0", letter as char).encode_utf16().collect();
        if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_FIXED {
            drives.push(PathBuf::from(format!("{}:\\", letter as char)));
        }
    }
    drives
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "lithe-java-toolchain-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(dunce::canonicalize(path).unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn installation(root: &Path, parent: &str, name: &str, version: &str) -> PathBuf {
        let home = root.join("Program Files").join(parent).join(name);
        fs::create_dir_all(home.join("bin")).unwrap();
        let executable = java_executable(&home);
        fs::write(executable, "").unwrap();
        fs::write(
            home.join("release"),
            format!("JAVA_VERSION=\"{version}\"\n"),
        )
        .unwrap();
        home
    }

    #[test]
    fn scans_the_same_vendor_directories_on_every_fixed_drive() {
        let temp = TempDir::new();
        let c = temp.path().join("c");
        let d = temp.path().join("d");
        let system = installation(&c, "Java", "jdk-21", "21.0.5");
        let wanted = installation(&d, "Java", "jdk1.8.0_151", "1.8.0_151");
        installation(&d, "Eclipse Adoptium", "jdk-17.0.10", "17.0.10+7");
        installation(&d, "Microsoft", "jdk-11.0.22", "11.0.22");
        installation(&d, "Microsoft", "not-a-jdk", "21");
        installation(&d, "Zulu", "zulu8", "1.8.0_402");
        installation(&d, "Amazon Corretto", "corretto-17", "17.0.9");
        installation(&d, "BellSoft", "liberica-21", "21.0.3");

        let (found, watch) = scan_drives(&[c, d], None, &Cancellation::new()).unwrap();
        let homes: Vec<PathBuf> = found
            .iter()
            .map(|installation| PathBuf::from(&installation.home))
            .collect();
        assert!(homes.contains(&system), "{found:?}");
        assert!(homes.contains(&wanted), "{found:?}");
        assert_eq!(found.len(), 7, "{found:?}");
        let eight = found
            .iter()
            .find(|installation| installation.home == wanted.to_string_lossy())
            .unwrap();
        assert_eq!(eight.version, "8.0");
        let seventeen = found
            .iter()
            .find(|installation| installation.version == "17.0.10")
            .unwrap();
        assert_eq!(seventeen.tool, "java");
        assert_eq!(watch.len(), VENDOR_SCANS.len() * 2, "{watch:?}");
        let java_root = Path::new("d").join("Program Files").join("Java");
        assert!(
            watch
                .iter()
                .any(|path| Path::new(path).ends_with(&java_root)),
            "{watch:?}"
        );
    }

    #[test]
    fn a_workspace_can_never_supply_a_system_installation() {
        let temp = TempDir::new();
        let c = temp.path().join("c");
        let d = temp.path().join("d");
        installation(&c, "Java", "jdk-21", "21.0.5");
        let wanted = installation(&d, "Java", "jdk1.8.0_151", "1.8.0_151");
        let workspace = ToolchainWorkspace {
            root_id: "root".into(),
            root: c.to_string_lossy().into_owned(),
            directory: ".".into(),
        };

        let (found, _) = scan_drives(&[c, d], Some(&workspace), &Cancellation::new()).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].home, wanted.to_string_lossy());
    }

    #[test]
    fn skips_directories_without_a_java_program_or_release_version() {
        let temp = TempDir::new();
        let drive = temp.path().join("d");
        let no_program = drive
            .join("Program Files")
            .join("Java")
            .join("jdk-no-program");
        fs::create_dir_all(&no_program).unwrap();
        fs::write(no_program.join("release"), "JAVA_VERSION=\"21\"\n").unwrap();
        let no_release = drive
            .join("Program Files")
            .join("Java")
            .join("jdk-no-release");
        fs::create_dir_all(no_release.join("bin")).unwrap();
        fs::write(java_executable(&no_release), "").unwrap();

        let (found, watch) = scan_drives(&[drive], None, &Cancellation::new()).unwrap();
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(watch.len(), VENDOR_SCANS.len(), "{watch:?}");
    }

    #[test]
    fn the_scan_is_bounded() {
        let temp = TempDir::new();
        let drive = temp.path().join("d");
        for index in 0..(MAX_INSTALLATIONS + 1) {
            installation(
                &drive,
                "Java",
                &format!("jdk-{index}"),
                &format!("21.0.{index}"),
            );
        }

        let (found, _) = scan_drives(&[drive], None, &Cancellation::new()).unwrap();
        assert_eq!(found.len(), MAX_INSTALLATIONS);
    }

    #[test]
    fn cancellation_stops_the_scan() {
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let result = scan_drives(&[PathBuf::from("d")], None, &cancellation);
        assert!(matches!(result, Err(ToolchainQueryError::Cancelled)));
    }

    #[test]
    fn normalizes_versions_like_the_probe_pattern() {
        for (raw, want) in [("1.8.0_151", "8.0"), ("17.0.10+7", "17.0.10"), ("21", "21")] {
            assert_eq!(normalize_java_version(raw).as_deref(), Some(want));
        }
        assert_eq!(normalize_java_version("x"), None);
    }
}
