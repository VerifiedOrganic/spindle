use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

use super::ownership::unique_suffix;

/// Write a complete JSON document and publish it with a same-directory rename.
/// Readers can keep using an already opened generation during replacement.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_json_with_hook(path, value, |_| Ok(()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicationPoint {
    TemporaryWritten,
    TemporarySynced,
    BeforeRename,
    AfterRename,
}

fn write_json_with_hook<T: Serialize>(
    path: &Path,
    value: &T,
    checkpoint: impl Fn(PublicationPoint) -> Result<()>,
) -> Result<()> {
    let json = serde_json::to_vec_pretty(value)?;
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let directories = open_publication_directories(parent)?;

    let temporary = parent.join(format!(".spindle-json-{}.tmp", unique_suffix()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .with_context(|| format!("create temporary JSON file in {}", parent.display()))?;

    let result: Result<()> = (|| {
        file.write_all(&json)?;
        checkpoint(PublicationPoint::TemporaryWritten)?;
        file.sync_all()?;
        checkpoint(PublicationPoint::TemporarySynced)?;
        drop(file);
        checkpoint(PublicationPoint::BeforeRename)?;
        fs::rename(&temporary, path)?;
        checkpoint(PublicationPoint::AfterRename)?;
        sync_directories(directories)?;
        Ok(())
    })();
    if result.is_err() {
        // A failed rename leaves a temporary file. After a successful rename
        // this path is absent, and the published generation can be retained.
        let _ = fs::remove_file(&temporary);
    }
    result.with_context(|| format!("failed to publish JSON {}", path.display()))
}

/// A directory may have just been created by another publisher. Flush the
/// entry for each ancestor as well as the directory containing the rename.
pub(super) fn sync_directory_ancestry(path: &Path) -> Result<()> {
    sync_directories(open_publication_directories(path)?)
}

#[cfg(unix)]
fn open_publication_directories(path: &Path) -> Result<Vec<File>> {
    let directory = path.canonicalize()?;
    let mut directories = vec![
        File::open(&directory)
            .with_context(|| format!("open publication directory {}", directory.display()))?,
    ];
    for ancestor in directory.ancestors().skip(1) {
        match File::open(ancestor) {
            Ok(handle) => directories.push(handle),
            // The containing path already resolved through this ancestor.
            // An established ancestor may grant search without read access.
            Err(error) if error.kind() == ErrorKind::PermissionDenied => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("open ancestor {}", ancestor.display()));
            }
        }
    }
    Ok(directories)
}

#[cfg(not(unix))]
fn open_publication_directories(_: &Path) -> Result<Vec<File>> {
    Ok(Vec::new())
}

fn sync_directories(directories: Vec<File>) -> Result<()> {
    for directory in directories {
        match directory.sync_all() {
            Ok(()) => (),
            Err(error) if error.kind() == ErrorKind::Unsupported => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_artifact_replace_keeps_last_valid_json() {
        let root = std::env::temp_dir().join(format!("spindle-publication-{}", unique_suffix()));
        let owner = serde_json::json!({"project_id": "project:one", "branch_id": "branch:one", "book_number": 1, "run_id": "run:one"});
        for (name, field) in [
            ("state.json", "checkpoint_history"),
            ("summary.json", "package"),
            ("report.json", "deep_consistency"),
        ] {
            let path = root.join(name);
            let mut old = serde_json::json!({"owner": owner});
            old[field] = serde_json::json!(["old generation"]);
            let mut new = old.clone();
            new[field] = serde_json::json!(["new generation", "complete output"]);
            for stop in [
                PublicationPoint::TemporaryWritten,
                PublicationPoint::TemporarySynced,
                PublicationPoint::BeforeRename,
                PublicationPoint::AfterRename,
            ] {
                write_json_atomic(&path, &old).unwrap();
                let error = write_json_with_hook(&path, &new, |point| {
                    anyhow::ensure!(point != stop, "injected interruption at {point:?}");
                    Ok(())
                })
                .unwrap_err();
                assert!(
                    format!("{error:#}").contains(&format!("injected interruption at {stop:?}"))
                );
                let reopened: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                let expected = if stop == PublicationPoint::AfterRename {
                    &new
                } else {
                    &old
                };
                assert_eq!(&reopened, expected, "{name} after {stop:?}");
                assert_eq!(reopened["owner"], owner);
            }
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
        fs::remove_dir_all(root).unwrap();
    }
}
