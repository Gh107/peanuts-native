// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::VecDeque;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// The repository this binary was built from.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

pub fn default_scenarios_path() -> PathBuf {
    repo_root()
        .join("tests")
        .join("conformance")
        .join("scenarios.toml")
}

pub fn default_known_dir() -> PathBuf {
    repo_root().join("tests").join("conformance").join("known")
}

enum Part {
    Prefix(OsString),
    Root,
    Parent,
    Normal(OsString),
}

fn path_parts(path: &Path) -> VecDeque<Part> {
    path.components()
        .filter_map(|component| match component {
            Component::Prefix(prefix) => Some(Part::Prefix(prefix.as_os_str().to_os_string())),
            Component::RootDir => Some(Part::Root),
            Component::CurDir => None,
            Component::ParentDir => Some(Part::Parent),
            Component::Normal(name) => Some(Part::Normal(name.to_os_string())),
        })
        .collect()
}

// Resolve an output path the way the OS will create it: make it absolute and
// resolve component by component, following each existing symlink (including a
// dangling final symlink) and applying `..` to the resolved prefix. A `..`
// after a component that does not exist cannot be resolved the way the OS
// will; fail closed instead of guessing.
fn resolve_output_path_checked(path: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut pending = path_parts(&absolute);
    let mut resolved = PathBuf::new();
    let mut missing = false;
    let mut followed = 0usize;
    while let Some(part) = pending.pop_front() {
        match part {
            Part::Prefix(prefix) => {
                resolved.clear();
                resolved.push(prefix);
                missing = false;
            }
            Part::Root => {
                resolved.push(Component::RootDir.as_os_str());
                missing = false;
            }
            Part::Parent => {
                if missing {
                    return None;
                }
                if resolved.file_name().is_some() {
                    resolved.pop();
                }
            }
            Part::Normal(name) => {
                if missing {
                    resolved.push(name);
                    continue;
                }
                let candidate = resolved.join(&name);
                match fs::symlink_metadata(&candidate) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        followed += 1;
                        if followed > 40 {
                            return None;
                        }
                        let target = fs::read_link(&candidate).ok()?;
                        for part in path_parts(&target).into_iter().rev() {
                            pending.push_front(part);
                        }
                    }
                    Ok(_) => resolved = candidate,
                    Err(_) => {
                        missing = true;
                        resolved = candidate;
                    }
                }
            }
        }
    }
    Some(resolved)
}

// If a `..` follows a non-existing component the input cannot be resolved
// safely and the input is returned unchanged; is_device_baseline_path treats
// that as a refusal.
pub fn resolve_output_path(path: &Path) -> PathBuf {
    resolve_output_path_checked(path).unwrap_or_else(|| path.to_path_buf())
}

pub fn is_device_baseline_path(path: &Path) -> bool {
    let Some(resolved) = resolve_output_path_checked(path) else {
        return true;
    };
    let parts: Vec<String> = resolved
        .components()
        .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    if parts.iter().any(|part| part == "baselines") {
        return true;
    }
    parts
        .windows(2)
        .any(|pair| pair[0] == "tests" && pair[1] == "testlab")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "conformance-paths-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn missing_parent_before_symlinked_baselines_is_refused() {
        let dir = temp_dir("missing-dotdot");
        let baselines = dir.join("tests").join("conformance").join("baselines");
        fs::create_dir_all(&baselines).expect("create baselines");
        let link = dir.join("link");
        symlink(&baselines, &link).expect("symlink baselines");

        let attack = dir
            .join("missing")
            .join("..")
            .join("link")
            .join("qualcommstock.json");
        assert!(
            is_device_baseline_path(&attack),
            "missing/../link into baselines must be refused"
        );
        assert!(
            is_device_baseline_path(&link.join("qualcommstock.json")),
            "existing symlink into baselines must be refused"
        );
        assert!(
            !is_device_baseline_path(&dir.join("missing").join("report.json")),
            "plain missing output path must stay allowed"
        );

        // An existing component before `..` is resolved after following the link.
        let through_link = link.join("..").join("report.json");
        let direct = baselines.join("..").join("report.json");
        assert_eq!(
            resolve_output_path(&through_link),
            resolve_output_path(&direct)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
