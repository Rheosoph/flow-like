use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use virtual_fs::{FileSystem, mem_fs};

use crate::DynFsMemoryLimiter;

/// Limits on what travels between a host directory and the sandbox's in-memory copy of it.
#[derive(Debug, Clone, Copy)]
pub struct CopyLimits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

/// The guest never sees the host directory: its regular files are copied into memory, and
/// symlinks or special files are left out, so nothing the program creates can point outside.
/// The copy and everything later written to it count against `budget`.
pub async fn load_dir(
    root: &Path,
    limits: CopyLimits,
    budget: &DynFsMemoryLimiter,
) -> Result<Arc<mem_fs::FileSystem>> {
    let fs = Arc::new(mem_fs::FileSystem::default());
    fs.set_memory_limiter(budget.clone());
    let mut budget = Budget::new(limits);
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let host_dir = root.join(&relative);
        let mut entries = tokio::fs::read_dir(&host_dir)
            .await
            .with_context(|| format!("Reading '{}' failed", host_dir.display()))?;
        while let Some(entry) = entries.next_entry().await? {
            let kind = entry.file_type().await?;
            let child = relative.join(entry.file_name());
            let guest = guest_path(&child);
            if kind.is_dir() {
                fs.create_dir(&guest)
                    .with_context(|| format!("Creating '{}' failed", guest.display()))?;
                pending.push(child);
            } else if kind.is_file() {
                let bytes = tokio::fs::read(entry.path()).await?;
                budget.take(&child, bytes.len() as u64)?;
                write_file(&*fs, &guest, &bytes).await?;
            }
        }
    }
    Ok(fs)
}

/// Writes the in-memory tree back over `root`: files the program created or changed. Files it
/// deleted are deleted on the host too.
pub async fn store_dir(fs: &dyn FileSystem, root: &Path, limits: CopyLimits) -> Result<()> {
    let mut budget = Budget::new(limits);
    let mut kept: Vec<PathBuf> = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let entries = fs
            .read_dir(&guest_path(&relative))
            .with_context(|| format!("Listing '{}' in the sandbox failed", relative.display()))?;
        for entry in entries {
            let entry = entry?;
            let Ok(metadata) = entry.metadata else {
                continue;
            };
            let Some(name) = entry.path.file_name() else {
                continue;
            };
            let child = relative.join(name);
            let host = confined(root, &child)?;
            if metadata.is_dir() {
                tokio::fs::create_dir_all(&host).await?;
                pending.push(child);
            } else if metadata.is_file() {
                let bytes = read_file(fs, &entry.path).await?;
                budget.take(&child, bytes.len() as u64)?;
                if tokio::fs::read(&host).await.ok().as_deref() != Some(bytes.as_slice()) {
                    tokio::fs::write(&host, &bytes).await?;
                }
                kept.push(child);
            }
        }
    }
    remove_missing(root, &kept).await
}

async fn remove_missing(root: &Path, kept: &[PathBuf]) -> Result<()> {
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(root.join(&relative)).await else {
            continue;
        };
        while let Some(entry) = entries.next_entry().await? {
            let kind = entry.file_type().await?;
            let child = relative.join(entry.file_name());
            if kind.is_dir() {
                pending.push(child);
            } else if kind.is_file() && !kept.contains(&child) {
                tokio::fs::remove_file(entry.path()).await?;
            }
        }
    }
    Ok(())
}

struct Budget {
    limits: CopyLimits,
    files: usize,
    bytes: u64,
}

impl Budget {
    fn new(limits: CopyLimits) -> Self {
        Self {
            limits,
            files: 0,
            bytes: 0,
        }
    }

    fn take(&mut self, path: &Path, len: u64) -> Result<()> {
        self.files += 1;
        self.bytes += len;
        if self.files > self.limits.max_files {
            bail!(
                "More than {} files in the working directory",
                self.limits.max_files
            );
        }
        if len > self.limits.max_file_bytes {
            bail!(
                "'{}' is {len} bytes; the sandbox copies files up to {} bytes",
                path.display(),
                self.limits.max_file_bytes
            );
        }
        if self.bytes > self.limits.max_total_bytes {
            bail!(
                "The working directory holds more than {} bytes",
                self.limits.max_total_bytes
            );
        }
        Ok(())
    }
}

fn guest_path(relative: &Path) -> PathBuf {
    Path::new("/").join(relative)
}

fn confined(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        bail!(
            "The sandbox returned an unsafe path '{}'",
            relative.display()
        );
    }
    Ok(root.join(relative))
}

async fn write_file(fs: &dyn FileSystem, path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs
        .new_open_options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("Creating '{}' in the sandbox failed", path.display()))?;
    file.write_all(bytes).await?;
    file.flush().await?;
    Ok(())
}

pub(crate) async fn read_file(fs: &dyn FileSystem, path: &Path) -> Result<Vec<u8>> {
    let mut file = fs
        .new_open_options()
        .read(true)
        .open(path)
        .with_context(|| format!("Opening '{}' in the sandbox failed", path.display()))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).await?;
    Ok(bytes)
}
