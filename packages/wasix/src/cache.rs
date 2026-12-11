//! Where compiled modules come from: memory, then modules compiled ahead of time (read only,
//! e.g. carried by an image), then the host's own directory, which also keeps new ones.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use wasmer::{Engine, Module};
use wasmer_types::ModuleHash;
use wasmer_wasix::runtime::module_cache::{
    CacheError, FallbackCache, FileSystemCache, ModuleCache, SharedCache,
};
use wasmer_wasix::runtime::task_manager::tokio::TokioTaskManager;

#[derive(Debug)]
pub(crate) struct DiskCaches {
    prebuilt: Option<FileSystemCache>,
    own: Option<FileSystemCache>,
}

pub(crate) fn module_cache(
    prebuilt: Option<&PathBuf>,
    own: Option<&PathBuf>,
    tasks: Arc<TokioTaskManager>,
) -> FallbackCache<SharedCache, DiskCaches> {
    let disk = |dir: &PathBuf| FileSystemCache::new(dir, tasks.clone());
    SharedCache::new().with_fallback(DiskCaches {
        prebuilt: prebuilt.map(disk),
        own: own.map(disk),
    })
}

impl DiskCaches {
    fn all(&self) -> impl Iterator<Item = &FileSystemCache> {
        self.prebuilt.iter().chain(&self.own)
    }
}

#[async_trait]
impl ModuleCache for DiskCaches {
    /// A module that cannot be used here (built for other CPU features, damaged) is a miss, so
    /// it gets compiled; its error is returned when nothing else has the module.
    async fn load(&self, key: ModuleHash, engine: &Engine) -> Result<Module, CacheError> {
        let mut failure = CacheError::NotFound;
        for cache in self.all() {
            match cache.load(key, engine).await {
                Ok(module) => return Ok(module),
                Err(CacheError::NotFound) => {}
                Err(error) => failure = error,
            }
        }
        Err(failure)
    }

    async fn contains(&self, key: ModuleHash, engine: &Engine) -> Result<bool, CacheError> {
        for cache in self.all() {
            if cache.contains(key, engine).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn save(
        &self,
        key: ModuleHash,
        engine: &Engine,
        module: &Module,
    ) -> Result<(), CacheError> {
        match &self.own {
            Some(cache) => cache.save(key, engine, module).await,
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAT: &str = "(module (func (export \"one\") (result i32) i32.const 1))";

    fn tasks() -> Arc<TokioTaskManager> {
        Arc::new(TokioTaskManager::new(tokio::runtime::Handle::current()))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prebuilt_modules_are_read_and_new_ones_land_only_in_the_own_directory() {
        let engine = Engine::default();
        let wasm = wat::parse_str(WAT).unwrap();
        let key = ModuleHash::new(&wasm);
        let module = Module::new(&engine, &wasm).unwrap();
        let prebuilt = tempfile::tempdir().unwrap();
        let own = tempfile::tempdir().unwrap();

        let baking = module_cache(None, Some(&prebuilt.path().to_path_buf()), tasks());
        baking.save(key, &engine, &module).await.unwrap();

        let cache = module_cache(
            Some(&prebuilt.path().to_path_buf()),
            Some(&own.path().to_path_buf()),
            tasks(),
        );
        assert!(cache.load(key, &engine).await.is_ok());

        let other = wat::parse_str("(module (func (export \"two\")))").unwrap();
        let other_key = ModuleHash::new(&other);
        let compiled = Module::new(&engine, &other).unwrap();
        let before = files(prebuilt.path());
        cache.save(other_key, &engine, &compiled).await.unwrap();
        assert_eq!(files(prebuilt.path()), before);
        assert_eq!(files(own.path()), 1);

        let fresh = module_cache(None, Some(&own.path().to_path_buf()), tasks());
        assert!(fresh.load(other_key, &engine).await.is_ok());
        assert!(matches!(
            fresh.load(key, &engine).await,
            Err(CacheError::NotFound)
        ));
    }

    fn files(dir: &std::path::Path) -> usize {
        let mut count = 0;
        let mut pending = vec![dir.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    pending.push(entry.path());
                } else {
                    count += 1;
                }
            }
        }
        count
    }
}
