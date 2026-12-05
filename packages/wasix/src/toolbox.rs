use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use semver::Version;
use wasmer_config::package::{NamedPackageId, PackageId};
use wasmer_wasix::bin_factory::BinaryPackage;
use wasmer_wasix::runtime::package_loader::{PackageLoader, load_package_tree};
use wasmer_wasix::runtime::resolver::{InMemorySource, PackageSummary, Resolution};
use webc::Container;

/// A registry package kept as a local `.webc` file. Wasmer's CDN images carry no name, so
/// the name and version that other packages depend on come from here.
#[derive(Debug, Clone)]
pub struct PinnedPackage {
    pub name: String,
    pub version: String,
    pub path: PathBuf,
}

/// Serves pinned packages from local `.webc` files and never reaches a registry.
#[derive(Debug, Default)]
pub(crate) struct LocalPackages {
    containers: HashMap<PathBuf, Container>,
}

#[async_trait::async_trait]
impl PackageLoader for LocalPackages {
    async fn load(&self, summary: &PackageSummary) -> Result<Container> {
        let path = summary
            .dist
            .webc
            .to_file_path()
            .map_err(|()| anyhow!("Only local packages load, not '{}'", summary.dist.webc))?;
        self.containers
            .get(&path)
            .cloned()
            .with_context(|| format!("'{}' is not part of the toolbox", path.display()))
    }

    async fn load_package_tree(
        &self,
        root: &Container,
        resolution: &Resolution,
        root_is_local_dir: bool,
    ) -> Result<BinaryPackage> {
        load_package_tree(root, self, resolution, root_is_local_dir).await
    }
}

/// The loader, the resolver source and the root containers for `pinned`.
pub(crate) fn local(
    pinned: &[PinnedPackage],
) -> Result<(LocalPackages, InMemorySource, Vec<Container>)> {
    let mut loader = LocalPackages::default();
    let mut source = InMemorySource::new();
    for package in pinned {
        let path = canonical(&package.path)?;
        let container = wasmer_package::utils::from_disk(&path)
            .with_context(|| format!("Reading the package '{}' failed", path.display()))?;
        let mut summary = PackageSummary::from_webc_file(&path)?;
        summary.pkg.id = PackageId::Named(NamedPackageId {
            full_name: package.name.clone(),
            version: Version::parse(&package.version).with_context(|| {
                format!("'{}' is not a version of {}", package.version, package.name)
            })?,
        });
        source.add(summary);
        loader.containers.insert(path, container);
    }
    let roots = loader.containers.values().cloned().collect();
    Ok((loader, source, roots))
}

fn canonical(file: &Path) -> Result<PathBuf> {
    file.canonicalize()
        .with_context(|| format!("The package '{}' does not exist", file.display()))
}
