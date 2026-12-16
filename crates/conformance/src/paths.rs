use std::env;
use std::fs;
use std::path::{Path, PathBuf};

// Resolve an output path the way the OS will create it: make it absolute,
// follow symlinks (including a dangling final symlink) and canonicalize the
// deepest existing ancestor so parent symlinks are followed even when the
// file does not exist yet.
pub fn resolve_output_path(path: &Path) -> PathBuf {
    let mut absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    // canonicalize() resolves a symlink only when its target exists. Follow the
    // final component explicitly so a dangling link still resolves to the path
    // the write would create.
    for _ in 0..40 {
        let Ok(meta) = fs::symlink_metadata(&absolute) else {
            break;
        };
        if !meta.file_type().is_symlink() {
            break;
        }
        let Ok(target) = fs::read_link(&absolute) else {
            break;
        };
        absolute = if target.is_absolute() {
            target
        } else {
            match absolute.parent() {
                Some(parent) => parent.join(target),
                None => target,
            }
        };
    }
    if let Ok(resolved) = absolute.canonicalize() {
        return resolved;
    }
    let mut existing = absolute.as_path();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        match existing.parent() {
            Some(parent) if parent != existing => existing = parent,
            _ => break,
        }
    }
    let mut resolved = existing
        .canonicalize()
        .unwrap_or_else(|_| existing.to_path_buf());
    for name in suffix.iter().rev() {
        resolved.push(name);
    }
    resolved
}

pub fn is_device_baseline_path(path: &Path) -> bool {
    let resolved = resolve_output_path(path);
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
