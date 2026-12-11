use std::fmt;
use std::sync::{Arc, Mutex};

use wasmer::{Engine, Store};
use wasmer_wasix::runtime::module_cache::ModuleCache;
use wasmer_wasix::runtime::package_loader::PackageLoader;
use wasmer_wasix::runtime::resolver::Source;
use wasmer_wasix::runtime::task_manager::VirtualTaskManager;
use wasmer_wasix::virtual_net::DynVirtualNetworking;
use wasmer_wasix::{PluggableRuntime, Runtime};

/// The runtime one run (and every process it spawns) sees: the shared engine, caches and
/// packages, plus the run's own network policy and a handle on every store it creates so a
/// timeout can stop code that never makes a syscall.
pub(crate) struct RunRuntime {
    base: Arc<PluggableRuntime>,
    networking: DynVirtualNetworking,
    #[cfg(unix)]
    interrupters: Mutex<Vec<wasmer::Interrupter>>,
    #[cfg(not(unix))]
    interrupters: Mutex<Vec<()>>,
}

impl RunRuntime {
    pub(crate) fn new(base: Arc<PluggableRuntime>, networking: DynVirtualNetworking) -> Self {
        Self {
            base,
            networking,
            interrupters: Mutex::new(Vec::new()),
        }
    }

    /// Traps every running instance of this run. On platforms without host interrupts only
    /// the process termination that follows stops it, at its next syscall.
    pub(crate) fn interrupt_all(&self) {
        #[cfg(unix)]
        for interrupter in self
            .interrupters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
        {
            interrupter.interrupt();
        }
    }
}

impl fmt::Debug for RunRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunRuntime")
            .field("networking", &self.networking)
            .finish_non_exhaustive()
    }
}

impl Runtime for RunRuntime {
    fn networking(&self) -> &DynVirtualNetworking {
        &self.networking
    }

    fn task_manager(&self) -> &Arc<dyn VirtualTaskManager> {
        self.base.task_manager()
    }

    fn package_loader(&self) -> Arc<dyn PackageLoader + Send + Sync> {
        self.base.package_loader()
    }

    fn module_cache(&self) -> Arc<dyn ModuleCache + Send + Sync> {
        self.base.module_cache()
    }

    fn source(&self) -> Arc<dyn Source + Send + Sync> {
        self.base.source()
    }

    fn engine(&self) -> Engine {
        self.base.engine()
    }

    fn new_store(&self) -> Store {
        let store = self.base.new_store();
        #[cfg(unix)]
        self.interrupters
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(store.interrupter());
        store
    }
}
