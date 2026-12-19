use async_trait::async_trait;
use flow_like_types::reqwest::Url;
use futures::{StreamExt, lock::Mutex, stream::BoxStream};
use lance::dataset::{DEFAULT_INDEX_CACHE_SIZE, DEFAULT_METADATA_CACHE_SIZE};
use lance::session::Session;
use lance_io::object_store::{
    ObjectStore as LanceStore, ObjectStoreParams, ObjectStoreProvider, ObjectStoreRegistry,
    providers::local::FileStoreProvider,
};
use lance_object_store::{
    CopyMode, CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta,
    ObjectStore, ObjectStoreExt, PutMode, PutMultipartOptions, PutOptions, PutPayload, PutResult,
    RenameOptions, RenameTargetMode, local::LocalFileSystem, path::Path,
};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock};

const LOCAL_SCHEMES: [&str; 2] = ["file", "file-object-store"];

/// Conditional creates check, then publish; one lock per path across the process keeps that
/// atomic the way the refused `link()` would.
static CREATE_LOCKS: LazyLock<Vec<Mutex<()>>> =
    LazyLock::new(|| (0..64).map(|_| Mutex::new(())).collect());

fn create_lock(path: &Path) -> &'static Mutex<()> {
    let mut hasher = DefaultHasher::new();
    path.as_ref().hash(&mut hasher);
    &CREATE_LOCKS[hasher.finish() as usize % CREATE_LOCKS.len()]
}

fn already_exists(path: &Path) -> lance_object_store::Error {
    lance_object_store::Error::AlreadyExists {
        path: path.to_string(),
        source: "File already exists (AndroidSafe check)".into(),
    }
}

/// Wraps an `ObjectStore` so it never calls `link()`, which Android's SELinux policy refuses
/// in app storage.
///
/// `object_store::LocalFileSystem` hard links for `PutMode::Create`, for every copy and for
/// `rename_if_not_exists`; Lance commits every version with one of them. Creates here check
/// for the target under a per-path lock and then overwrite, and copies stream the bytes.
#[derive(Debug)]
pub struct AndroidSafeObjectStore {
    inner: Arc<dyn ObjectStore>,
}

impl AndroidSafeObjectStore {
    pub fn new(inner: Arc<dyn ObjectStore>) -> Self {
        Self { inner }
    }

    async fn ensure_absent(&self, path: &Path) -> lance_object_store::Result<()> {
        match self.inner.head(path).await {
            Ok(_) => Err(already_exists(path)),
            Err(lance_object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn copy_bytes(&self, from: &Path, to: &Path) -> lance_object_store::Result<()> {
        let mut source = self.inner.get(from).await?.into_stream();
        let mut upload = self.inner.put_multipart(to).await?;
        while let Some(chunk) = source.next().await {
            let written = match chunk {
                Ok(bytes) => upload.put_part(bytes.into()).await,
                Err(error) => Err(error),
            };
            if let Err(error) = written {
                let _ = upload.abort().await;
                return Err(error);
            }
        }
        upload.complete().await.map(|_| ())
    }
}

impl std::fmt::Display for AndroidSafeObjectStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AndroidSafe({})", self.inner)
    }
}

#[async_trait]
impl ObjectStore for AndroidSafeObjectStore {
    async fn put_opts(
        &self,
        location: &Path,
        payload: PutPayload,
        opts: PutOptions,
    ) -> lance_object_store::Result<PutResult> {
        if opts.mode != PutMode::Create {
            return self.inner.put_opts(location, payload, opts).await;
        }
        let _guard = create_lock(location).lock().await;
        self.ensure_absent(location).await?;
        let opts = PutOptions {
            mode: PutMode::Overwrite,
            ..opts
        };
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &Path,
        opts: PutMultipartOptions,
    ) -> lance_object_store::Result<Box<dyn MultipartUpload>> {
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &Path,
        options: GetOptions,
    ) -> lance_object_store::Result<GetResult> {
        self.inner.get_opts(location, options).await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, lance_object_store::Result<Path>>,
    ) -> BoxStream<'static, lance_object_store::Result<Path>> {
        self.inner.delete_stream(locations)
    }

    fn list(
        &self,
        prefix: Option<&Path>,
    ) -> BoxStream<'static, lance_object_store::Result<ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(
        &self,
        prefix: Option<&Path>,
    ) -> lance_object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &Path,
        to: &Path,
        options: CopyOptions,
    ) -> lance_object_store::Result<()> {
        if options.mode == CopyMode::Overwrite {
            return self.copy_bytes(from, to).await;
        }
        let _guard = create_lock(to).lock().await;
        self.ensure_absent(to).await?;
        self.copy_bytes(from, to).await
    }

    async fn rename_opts(
        &self,
        from: &Path,
        to: &Path,
        options: RenameOptions,
    ) -> lance_object_store::Result<()> {
        if options.target_mode == RenameTargetMode::Overwrite {
            return self.inner.rename_opts(from, to, options).await;
        }
        let _guard = create_lock(to).lock().await;
        self.ensure_absent(to).await?;
        let options = RenameOptions {
            target_mode: RenameTargetMode::Overwrite,
            ..options
        };
        self.inner.rename_opts(from, to, options).await
    }
}

/// Serves local paths like `inner` does, through an [`AndroidSafeObjectStore`].
#[derive(Debug)]
pub struct AndroidSafeProvider(Arc<dyn ObjectStoreProvider>);

impl AndroidSafeProvider {
    pub fn new(inner: Arc<dyn ObjectStoreProvider>) -> Self {
        Self(inner)
    }
}

#[async_trait]
impl ObjectStoreProvider for AndroidSafeProvider {
    async fn new_store(
        &self,
        base_path: Url,
        params: &ObjectStoreParams,
    ) -> lance::Result<LanceStore> {
        let mut store = self.0.new_store(base_path, params).await?;
        store.inner = Arc::new(AndroidSafeObjectStore::new(store.inner));
        Ok(store)
    }

    fn extract_path(&self, url: &Url) -> lance::Result<Path> {
        self.0.extract_path(url)
    }

    fn calculate_object_store_prefix(
        &self,
        url: &Url,
        storage_options: Option<&HashMap<String, String>>,
    ) -> lance::Result<String> {
        self.0.calculate_object_store_prefix(url, storage_options)
    }
}

/// Every local table the registry opens gets a store that never hard links, so commits to
/// tables opened later work too, not only to the ones a write created.
pub fn serve_local_without_hard_links(registry: &ObjectStoreRegistry) {
    for scheme in LOCAL_SCHEMES {
        registry.insert(
            scheme,
            Arc::new(AndroidSafeProvider::new(Arc::new(FileStoreProvider))),
        );
    }
}

/// Lance's default session, serving local tables through [`serve_local_without_hard_links`].
pub fn session_without_hard_links() -> Arc<Session> {
    let registry = ObjectStoreRegistry::default();
    serve_local_without_hard_links(&registry);
    Arc::new(Session::new(
        DEFAULT_INDEX_CACHE_SIZE,
        DEFAULT_METADATA_CACHE_SIZE,
        Arc::new(registry),
    ))
}

/// The local file system, wrapped on Android where its hard links fail.
pub fn local_file_system() -> Arc<dyn ObjectStore> {
    let store: Arc<dyn ObjectStore> = Arc::new(LocalFileSystem::new());
    if cfg!(target_os = "android") {
        Arc::new(AndroidSafeObjectStore::new(store))
    } else {
        store
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::databases::vector::lancedb::connect_lance;
    use arrow_array::{Int64Array, RecordBatch, RecordBatchIterator, StringArray};
    use arrow_schema::{DataType, Field, Schema};
    use lancedb::table::OptimizeAction;

    /// Refuses every operation that `LocalFileSystem` publishes with `link()`, with the error
    /// Android's SELinux policy produces.
    #[derive(Debug)]
    struct LinkRefusingStore(Arc<dyn ObjectStore>);

    fn link_refused() -> lance_object_store::Error {
        lance_object_store::Error::Generic {
            store: "LocalFileSystem",
            source: Box::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        }
    }

    impl std::fmt::Display for LinkRefusingStore {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "LinkRefusing({})", self.0)
        }
    }

    #[async_trait]
    impl ObjectStore for LinkRefusingStore {
        async fn put_opts(
            &self,
            location: &Path,
            payload: PutPayload,
            opts: PutOptions,
        ) -> lance_object_store::Result<PutResult> {
            if opts.mode == PutMode::Create {
                return Err(link_refused());
            }
            self.0.put_opts(location, payload, opts).await
        }

        async fn put_multipart_opts(
            &self,
            location: &Path,
            opts: PutMultipartOptions,
        ) -> lance_object_store::Result<Box<dyn MultipartUpload>> {
            self.0.put_multipart_opts(location, opts).await
        }

        async fn get_opts(
            &self,
            location: &Path,
            options: GetOptions,
        ) -> lance_object_store::Result<GetResult> {
            self.0.get_opts(location, options).await
        }

        fn delete_stream(
            &self,
            locations: BoxStream<'static, lance_object_store::Result<Path>>,
        ) -> BoxStream<'static, lance_object_store::Result<Path>> {
            self.0.delete_stream(locations)
        }

        fn list(
            &self,
            prefix: Option<&Path>,
        ) -> BoxStream<'static, lance_object_store::Result<ObjectMeta>> {
            self.0.list(prefix)
        }

        async fn list_with_delimiter(
            &self,
            prefix: Option<&Path>,
        ) -> lance_object_store::Result<ListResult> {
            self.0.list_with_delimiter(prefix).await
        }

        async fn copy_opts(
            &self,
            _from: &Path,
            _to: &Path,
            _options: CopyOptions,
        ) -> lance_object_store::Result<()> {
            Err(link_refused())
        }

        async fn rename_opts(
            &self,
            from: &Path,
            to: &Path,
            options: RenameOptions,
        ) -> lance_object_store::Result<()> {
            if options.target_mode == RenameTargetMode::Create {
                return Err(link_refused());
            }
            self.0.rename_opts(from, to, options).await
        }
    }

    #[derive(Debug)]
    struct LinkRefusingProvider;

    #[async_trait]
    impl ObjectStoreProvider for LinkRefusingProvider {
        async fn new_store(
            &self,
            base_path: Url,
            params: &ObjectStoreParams,
        ) -> lance::Result<LanceStore> {
            let mut store = FileStoreProvider.new_store(base_path, params).await?;
            store.inner = Arc::new(LinkRefusingStore(store.inner));
            Ok(store)
        }

        fn extract_path(&self, url: &Url) -> lance::Result<Path> {
            FileStoreProvider.extract_path(url)
        }

        fn calculate_object_store_prefix(
            &self,
            url: &Url,
            storage_options: Option<&HashMap<String, String>>,
        ) -> lance::Result<String> {
            FileStoreProvider.calculate_object_store_prefix(url, storage_options)
        }
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("android-store-{}", flow_like_types::create_id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn uri(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A phone's local schemes; `safe` adds the workaround on top.
    fn phone_session(safe: bool) -> Arc<Session> {
        let registry = ObjectStoreRegistry::default();
        for scheme in LOCAL_SCHEMES {
            let refusing: Arc<dyn ObjectStoreProvider> = Arc::new(LinkRefusingProvider);
            let provider: Arc<dyn ObjectStoreProvider> = if safe {
                Arc::new(AndroidSafeProvider::new(refusing))
            } else {
                refusing
            };
            registry.insert(scheme, provider);
        }
        Arc::new(Session::new(1 << 20, 1 << 20, Arc::new(registry)))
    }

    async fn phone_table(directory: &TempDir, safe: bool) -> lancedb::Table {
        connect_lance(directory.uri())
            .session(phone_session(safe))
            .execute()
            .await
            .unwrap()
            .open_table("facts")
            .execute()
            .await
            .unwrap()
    }

    fn schema() -> Arc<Schema> {
        Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("text", DataType::Utf8, false),
        ]))
    }

    fn rows(ids: &[i64], text: &str) -> RecordBatch {
        RecordBatch::try_new(
            schema(),
            vec![
                Arc::new(Int64Array::from(ids.to_vec())),
                Arc::new(StringArray::from(vec![text; ids.len()])),
            ],
        )
        .unwrap()
    }

    async fn created_table() -> TempDir {
        let directory = TempDir::new();
        connect_lance(directory.uri())
            .session(phone_session(true))
            .execute()
            .await
            .unwrap()
            .create_table("facts", vec![rows(&[1, 2], "first")])
            .execute()
            .await
            .unwrap();
        directory
    }

    #[tokio::test]
    async fn without_the_workaround_a_reopened_table_cannot_commit() {
        let directory = created_table().await;
        let table = phone_table(&directory, false).await;

        let error = table
            .add(vec![rows(&[3], "second")])
            .execute()
            .await
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("LanceError(IO): Generic LocalFileSystem error"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn every_write_to_a_reopened_table_commits_without_hard_links() {
        let directory = created_table().await;
        let table = phone_table(&directory, true).await;

        table
            .add(vec![rows(&[3], "second")])
            .execute()
            .await
            .unwrap();
        let mut merge = table.merge_insert(&["id"]);
        merge
            .when_matched_update_all(None)
            .when_not_matched_insert_all();
        let upsert = RecordBatchIterator::new(vec![Ok(rows(&[3, 4], "merged"))], schema());
        merge.execute(Box::new(upsert)).await.unwrap();
        table
            .update()
            .only_if("id = 1")
            .column("text", "'updated'")
            .execute()
            .await
            .unwrap();
        table.delete("id = 2").await.unwrap();
        table.optimize(OptimizeAction::All).await.unwrap();

        let reopened = phone_table(&directory, true).await;
        assert_eq!(reopened.count_rows(None).await.unwrap(), 3);
        assert_eq!(
            reopened
                .count_rows(Some("text = 'merged'".to_string()))
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            reopened
                .count_rows(Some("text = 'updated'".to_string()))
                .await
                .unwrap(),
            1
        );
    }

    fn phone_store(directory: &TempDir) -> AndroidSafeObjectStore {
        let local = LocalFileSystem::new_with_prefix(&directory.0).unwrap();
        AndroidSafeObjectStore::new(Arc::new(LinkRefusingStore(Arc::new(local))))
    }

    async fn read(store: &AndroidSafeObjectStore, path: &Path) -> Vec<u8> {
        store
            .get(path)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn copies_and_conditional_renames_work_without_hard_links() {
        let directory = TempDir::new();
        let store = phone_store(&directory);
        let (source, copy, renamed) = (Path::from("a"), Path::from("b"), Path::from("c"));
        store.put(&source, "one".into()).await.unwrap();

        store.copy_if_not_exists(&source, &copy).await.unwrap();
        assert_eq!(read(&store, &copy).await, b"one");
        assert!(matches!(
            store.copy_if_not_exists(&source, &copy).await,
            Err(lance_object_store::Error::AlreadyExists { .. })
        ));

        store.put(&source, "two".into()).await.unwrap();
        store.copy(&source, &copy).await.unwrap();
        assert_eq!(read(&store, &copy).await, b"two");

        store.rename_if_not_exists(&source, &renamed).await.unwrap();
        assert_eq!(read(&store, &renamed).await, b"two");
        assert!(matches!(
            store.rename_if_not_exists(&copy, &renamed).await,
            Err(lance_object_store::Error::AlreadyExists { .. })
        ));
    }

    #[tokio::test]
    async fn racing_conditional_creates_admit_one_writer() {
        let directory = TempDir::new();
        let store = Arc::new(phone_store(&directory));
        let path = Path::from("_versions/2.manifest");

        let attempts = (0..16).map(|writer| {
            let (store, path) = (store.clone(), path.clone());
            tokio::spawn(async move {
                store
                    .put_opts(
                        &path,
                        format!("writer {writer}").into(),
                        PutOptions {
                            mode: PutMode::Create,
                            ..Default::default()
                        },
                    )
                    .await
            })
        });
        let results = futures::future::join_all(attempts).await;

        let created = results
            .iter()
            .filter(|result| matches!(result, Ok(Ok(_))))
            .count();
        let refused = results
            .iter()
            .filter(|result| {
                matches!(
                    result,
                    Ok(Err(lance_object_store::Error::AlreadyExists { .. }))
                )
            })
            .count();
        assert_eq!((created, refused), (1, 15));
    }
}
