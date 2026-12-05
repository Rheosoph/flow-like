use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use virtual_fs::FsError;
use virtual_fs::limiter::{DynFsMemoryLimiter, FsMemoryLimiter};

use wasmer::sys::vm::{VMMemory, VMMemoryDefinition, VMTable, VMTableDefinition};
use wasmer::sys::{BaseTunables, Tunables};
use wasmer::{MemoryError, MemoryStyle, MemoryType, Pages, TableStyle, TableType};

const PAGE_BYTES: usize = 64 * 1024;

/// Caps every linear memory of the sandbox: a larger declared maximum is lowered to the cap
/// (a smaller maximum still satisfies the module's import), a larger minimum is refused.
pub(crate) struct MemoryCap {
    limit: Pages,
    base: BaseTunables,
}

impl MemoryCap {
    pub(crate) fn new(limit_bytes: usize) -> Self {
        let pages = (limit_bytes / PAGE_BYTES).clamp(1, u32::MAX as usize) as u32;
        Self {
            limit: Pages(pages),
            base: BaseTunables::new(),
        }
    }

    fn capped(&self, requested: &MemoryType) -> MemoryType {
        let mut capped = *requested;
        capped.maximum = Some(
            requested
                .maximum
                .map_or(self.limit, |max| max.min(self.limit)),
        );
        capped
    }

    fn checked(&self, requested: &MemoryType) -> Result<MemoryType, MemoryError> {
        if requested.minimum > self.limit {
            return Err(MemoryError::Generic(format!(
                "The program needs {} MiB of memory to start; the sandbox allows {} MiB",
                requested.minimum.0 as usize * PAGE_BYTES / (1024 * 1024),
                self.limit.0 as usize * PAGE_BYTES / (1024 * 1024),
            )));
        }
        Ok(self.capped(requested))
    }
}

impl Tunables for MemoryCap {
    fn memory_style(&self, memory: &MemoryType) -> MemoryStyle {
        self.base.memory_style(&self.capped(memory))
    }

    fn table_style(&self, table: &TableType) -> TableStyle {
        self.base.table_style(table)
    }

    fn create_host_memory(
        &self,
        ty: &MemoryType,
        style: &MemoryStyle,
    ) -> Result<VMMemory, MemoryError> {
        self.base.create_host_memory(&self.checked(ty)?, style)
    }

    unsafe fn create_vm_memory(
        &self,
        ty: &MemoryType,
        style: &MemoryStyle,
        vm_definition_location: NonNull<VMMemoryDefinition>,
    ) -> Result<VMMemory, MemoryError> {
        let capped = self.checked(ty)?;
        unsafe {
            self.base
                .create_vm_memory(&capped, style, vm_definition_location)
        }
    }

    fn create_host_table(&self, ty: &TableType, style: &TableStyle) -> Result<VMTable, String> {
        self.base.create_host_table(ty, style)
    }

    unsafe fn create_vm_table(
        &self,
        ty: &TableType,
        style: &TableStyle,
        vm_definition_location: NonNull<VMTableDefinition>,
    ) -> Result<VMTable, String> {
        unsafe { self.base.create_vm_table(ty, style, vm_definition_location) }
    }
}

/// What one run may hold in its in-memory files, across its mounts, `/tmp` and the writable
/// layers over its packages. Files count from when they are created on a filesystem that carries
/// the budget, so set it before loading anything into one.
#[derive(Debug)]
pub struct FsBudget {
    limit: usize,
    used: AtomicUsize,
}

impl FsBudget {
    pub fn shared(limit_bytes: usize) -> DynFsMemoryLimiter {
        Arc::new(Self {
            limit: limit_bytes,
            used: AtomicUsize::new(0),
        })
    }
}

impl FsMemoryLimiter for FsBudget {
    fn on_grow(&self, grown_bytes: usize) -> Result<(), FsError> {
        let mut used = self.used.load(Ordering::Acquire);
        loop {
            let total = used
                .checked_add(grown_bytes)
                .filter(|total| *total <= self.limit)
                .ok_or(FsError::StorageFull)?;
            match self
                .used
                .compare_exchange_weak(used, total, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Ok(()),
                Err(current) => used = current,
            }
        }
    }

    fn on_shrink(&self, shrunk_bytes: usize) {
        let mut used = self.used.load(Ordering::Acquire);
        loop {
            let total = used.saturating_sub(shrunk_bytes);
            match self
                .used
                .compare_exchange_weak(used, total, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(current) => used = current,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_refuses_growth_past_its_limit_and_frees_on_shrink() {
        let budget = FsBudget::shared(100);
        assert!(budget.on_grow(60).is_ok());
        assert!(matches!(budget.on_grow(41), Err(FsError::StorageFull)));
        assert!(budget.on_grow(40).is_ok());
        budget.on_shrink(70);
        assert!(budget.on_grow(70).is_ok());
        budget.on_shrink(usize::MAX);
        assert!(budget.on_grow(100).is_ok());
        assert!(budget.on_grow(usize::MAX).is_err());
    }
}
