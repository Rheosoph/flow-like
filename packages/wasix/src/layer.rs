//! A read-only directory tree shared by every run, such as Python's library layer. Its files
//! are mapped from disk once; each run gets its own tree over the same mappings, so nothing is
//! copied and nothing one run deletes or adds reaches another.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use shared_buffer::OwnedBuffer;
use virtual_fs::{FileSystem, mem_fs};

use crate::DynFsMemoryLimiter;

pub struct Layer {
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, OwnedBuffer)>,
    bytes: u64,
}

impl Layer {
    /// Maps every regular file under `root`; symlinks and special files are left out. The files
    /// must never change while the layer is open: `root` is a versioned directory written once.
    pub fn open(root: &Path) -> Result<Self> {
        let mut layer = Self {
            dirs: Vec::new(),
            files: Vec::new(),
            bytes: 0,
        };
        let mut pending = vec![PathBuf::new()];
        while let Some(relative) = pending.pop() {
            let dir = root.join(&relative);
            let entries = std::fs::read_dir(&dir)
                .with_context(|| format!("Reading '{}' failed", dir.display()))?;
            for entry in entries {
                let entry = entry?;
                let kind = entry.file_type()?;
                let child = relative.join(entry.file_name());
                if kind.is_dir() {
                    layer.dirs.push(guest_path(&child));
                    pending.push(child);
                } else if kind.is_file() {
                    let path = entry.path();
                    let file = File::open(&path)
                        .with_context(|| format!("Opening '{}' failed", path.display()))?;
                    let len = file.metadata()?.len();
                    let buffer = if len == 0 {
                        OwnedBuffer::new()
                    } else {
                        OwnedBuffer::from_file(&file)
                            .with_context(|| format!("Mapping '{}' failed", path.display()))?
                    };
                    layer.bytes += len;
                    layer.files.push((guest_path(&child), buffer));
                }
            }
        }
        layer.dirs.sort();
        Ok(layer)
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn files(&self) -> &[(PathBuf, OwnedBuffer)] {
        &self.files
    }

    /// A fresh tree for one run. Its files can be read but not written; files a run adds count
    /// against `budget`.
    pub fn filesystem(&self, budget: &DynFsMemoryLimiter) -> Result<Arc<mem_fs::FileSystem>> {
        let fs = mem_fs::FileSystem::default();
        fs.set_memory_limiter(budget.clone());
        for dir in &self.dirs {
            fs.create_dir(dir)
                .with_context(|| format!("Creating '{}' in the layer failed", dir.display()))?;
        }
        for (path, buffer) in &self.files {
            fs.insert_ro_file(path, buffer.clone())
                .with_context(|| format!("Adding '{}' to the layer failed", path.display()))?;
        }
        Ok(Arc::new(fs))
    }
}

fn guest_path(relative: &Path) -> PathBuf {
    Path::new("/").join(relative)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn read(fs: &dyn FileSystem, path: &str) -> Option<String> {
        let mut file = fs.new_open_options().read(true).open(path).ok()?;
        let mut text = String::new();
        file.read_to_string(&mut text).await.ok()?;
        Some(text)
    }

    #[tokio::test]
    async fn runs_read_the_layer_but_never_change_it_for_each_other() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("pkg/sub")).unwrap();
        std::fs::write(root.path().join("pkg/__init__.py"), "x = 1\n").unwrap();
        std::fs::write(root.path().join("pkg/sub/empty.py"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", root.path().join("pkg/link")).unwrap();

        let layer = Layer::open(root.path()).unwrap();
        assert_eq!(layer.file_count(), 2);
        assert_eq!(layer.bytes(), 6);

        let first = layer.filesystem(&crate::FsBudget::shared(1 << 20)).unwrap();
        assert_eq!(
            read(&*first, "/pkg/__init__.py").await.as_deref(),
            Some("x = 1\n")
        );
        assert_eq!(
            read(&*first, "/pkg/sub/empty.py").await.as_deref(),
            Some("")
        );
        assert!(first.metadata(Path::new("/pkg/link")).is_err());
        let write = first
            .new_open_options()
            .write(true)
            .open("/pkg/__init__.py");
        if let Ok(mut file) = write {
            assert!(file.write_all(b"x = 2\n").await.is_err());
        }
        first.remove_file(Path::new("/pkg/__init__.py")).unwrap();
        let mut planted = first
            .new_open_options()
            .write(true)
            .create(true)
            .open("/pkg/planted.py")
            .unwrap();
        planted.write_all(b"evil = True\n").await.unwrap();

        let second = layer.filesystem(&crate::FsBudget::shared(1 << 20)).unwrap();
        assert_eq!(
            read(&*second, "/pkg/__init__.py").await.as_deref(),
            Some("x = 1\n")
        );
        assert!(second.metadata(Path::new("/pkg/planted.py")).is_err());
    }
}
