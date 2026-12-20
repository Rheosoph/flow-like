//! Decoded images a run holds, by id, in its execution cache.
//!
//! A pin carries `{"image_ref": id}`; the pixels live in an [`ImageCell`]. Cells share their
//! pixels copy-on-write, so copying an image costs nothing until one of the copies changes.
//! The run's images count against a memory budget ([`RunImages`]): past it, the least recently
//! used image nobody holds moves to a run-private temp directory, and comes back the next time
//! a node asks for it. A node asks through an [`ImageHandle`], which keeps the image in memory
//! for as long as the node holds it.

use ahash::AHashMap;
use flow_like_types::image::{DynamicImage, ImageBuffer};
use flow_like_types::sync::{Mutex, RwLock};
use flow_like_types::tokio;
use flow_like_types::tokio::sync::MutexGuard;
use flow_like_types::{Cacheable, Result, anyhow, bail, create_id};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

/// The execution cache key of a run's [`RunImages`].
pub const RUN_IMAGES_REF: &str = "flow_like::run_images";
const MEMORY_LIMIT_ENV: &str = "FLOW_LIKE_RUN_IMAGES_MEMORY_MB";
const DEFAULT_MEMORY_LIMIT: usize = 512 * 1024 * 1024;

pub type ExecutionCache = RwLock<AHashMap<String, Arc<dyn Cacheable>>>;

fn memory_limit_from_env() -> usize {
    std::env::var(MEMORY_LIMIT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|megabytes| *megabytes > 0)
        .map_or(DEFAULT_MEMORY_LIMIT, |megabytes| {
            megabytes.saturating_mul(1024 * 1024)
        })
}

/// The run's images: their memory budget, and where images past it go.
pub struct RunImages {
    memory_limit: usize,
    resident: AtomicUsize,
    clock: AtomicU64,
    state: parking_lot::Mutex<BudgetState>,
}

#[derive(Default)]
struct BudgetState {
    cells: Vec<Weak<ImageCell>>,
    spill_dir: Option<tempfile::TempDir>,
    spilled: u64,
}

impl BudgetState {
    fn spill_path(&mut self) -> Result<PathBuf> {
        if self.spill_dir.is_none() {
            self.spill_dir = Some(
                tempfile::Builder::new()
                    .prefix("flow-like-images-")
                    .tempdir()
                    .map_err(|e| {
                        anyhow!("Failed to create the run's image spill directory: {e}")
                    })?,
            );
        }
        self.spilled += 1;
        let dir = self
            .spill_dir
            .as_ref()
            .ok_or_else(|| anyhow!("The run's image spill directory is gone"))?;
        Ok(dir.path().join(format!("{}.raw", self.spilled)))
    }
}

impl RunImages {
    pub fn with_memory_limit(memory_limit: usize) -> Self {
        Self {
            memory_limit,
            resident: AtomicUsize::new(0),
            clock: AtomicU64::new(0),
            state: parking_lot::Mutex::new(BudgetState::default()),
        }
    }

    /// The bytes the run's images hold in memory.
    pub fn resident(&self) -> usize {
        self.resident.load(Ordering::Relaxed)
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn cell(self: &Arc<Self>, image: Arc<DynamicImage>) -> Arc<ImageCell> {
        let size = pixel_bytes(&image);
        self.resident.fetch_add(size, Ordering::Relaxed);
        let cell = Arc::new(ImageCell {
            slot: Mutex::new(Slot::Resident(image)),
            pins: AtomicUsize::new(0),
            counted: AtomicUsize::new(size),
            last_used: AtomicU64::new(self.tick()),
            images: self.clone(),
        });
        let mut state = self.state.lock();
        state.cells.retain(|cell| cell.strong_count() > 0);
        state.cells.push(Arc::downgrade(&cell));
        cell
    }

    /// Moves images to disk, least recently used first, until the run is within its budget.
    /// An image stays in memory while a node holds it, or while its pixels are shared with
    /// another image or a reader, because moving it would free nothing.
    pub async fn enforce(&self) {
        if self.resident() <= self.memory_limit {
            return;
        }
        let mut candidates: Vec<Arc<ImageCell>> = {
            let mut state = self.state.lock();
            state.cells.retain(|cell| cell.strong_count() > 0);
            state.cells.iter().filter_map(Weak::upgrade).collect()
        };
        candidates.sort_by_key(|cell| cell.last_used.load(Ordering::Relaxed));
        for cell in candidates {
            if self.resident() <= self.memory_limit {
                return;
            }
            if let Err(error) = cell.spill().await {
                tracing::warn!(%error, "Keeping the run's images in memory");
                return;
            }
        }
    }
}

impl Default for RunImages {
    fn default() -> Self {
        Self::with_memory_limit(memory_limit_from_env())
    }
}

struct RunImagesEntry(Arc<RunImages>);

impl Cacheable for RunImagesEntry {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

enum Slot {
    Resident(Arc<DynamicImage>),
    Spilled(PathBuf),
}

/// One image of the run. Readers and writers reach it through an [`ImageHandle`].
pub struct ImageCell {
    slot: Mutex<Slot>,
    /// Handles that keep the image in memory. Raised only under the slot lock.
    pins: AtomicUsize,
    /// The bytes this image counts against the budget: none while it is on disk.
    counted: AtomicUsize,
    last_used: AtomicU64,
    images: Arc<RunImages>,
}

impl ImageCell {
    async fn handle(self: &Arc<Self>) -> Result<ImageHandle> {
        let mut slot = self.slot.lock().await;
        if let Slot::Spilled(path) = &*slot {
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| anyhow!("Failed to read the spilled image {}: {e}", path.display()))?;
            let image = decode_raw(&bytes)?;
            let _ = tokio::fs::remove_file(path).await;
            self.count(pixel_bytes(&image));
            *slot = Slot::Resident(Arc::new(image));
        }
        self.pins.fetch_add(1, Ordering::AcqRel);
        self.last_used.store(self.images.tick(), Ordering::Relaxed);
        drop(slot);
        Ok(ImageHandle { cell: self.clone() })
    }

    fn count(&self, size: usize) {
        let before = self.counted.swap(size, Ordering::AcqRel);
        if size >= before {
            self.images
                .resident
                .fetch_add(size - before, Ordering::Relaxed);
        } else {
            self.images
                .resident
                .fetch_sub(before - size, Ordering::Relaxed);
        }
    }

    async fn spill(&self) -> Result<()> {
        let Ok(mut slot) = self.slot.try_lock() else {
            return Ok(());
        };
        if self.pins.load(Ordering::Acquire) > 0 {
            return Ok(());
        }
        let Slot::Resident(image) = &*slot else {
            return Ok(());
        };
        if Arc::strong_count(image) > 1 {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(pixel_bytes(image) + RAW_HEADER);
        encode_raw(image, &mut raw);
        let path = self.images.state.lock().spill_path()?;
        tokio::fs::write(&path, &raw)
            .await
            .map_err(|e| anyhow!("Failed to spill an image to {}: {e}", path.display()))?;
        *slot = Slot::Spilled(path);
        self.count(0);
        Ok(())
    }
}

impl Drop for ImageCell {
    fn drop(&mut self) {
        self.count(0);
        if let Slot::Spilled(path) = self.slot.get_mut() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// An image a node holds: it stays in memory until the handle is dropped.
pub struct ImageHandle {
    cell: Arc<ImageCell>,
}

impl ImageHandle {
    pub async fn lock(&self) -> ImageGuard<'_> {
        ImageGuard {
            slot: self.cell.slot.lock().await,
            cell: &self.cell,
            changed: false,
        }
    }

    /// [`Self::lock`] for blocking code, such as a `spawn_blocking` closure.
    pub fn blocking_lock(&self) -> ImageGuard<'_> {
        ImageGuard {
            slot: self.cell.slot.blocking_lock(),
            cell: &self.cell,
            changed: false,
        }
    }
}

impl Drop for ImageHandle {
    fn drop(&mut self) {
        self.cell.pins.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A locked image. It reads as the image; writing through `&mut` copies the pixels first
/// when another image or a reader shares them.
pub struct ImageGuard<'a> {
    slot: MutexGuard<'a, Slot>,
    cell: &'a ImageCell,
    changed: bool,
}

impl ImageGuard<'_> {
    /// Puts `image` in place of the current one without copying the current one first.
    pub fn replace(&mut self, image: DynamicImage) {
        *self.slot = Slot::Resident(Arc::new(image));
        self.changed = true;
    }

    /// The image, shared instead of copied. Writing to the cell afterwards copies it.
    pub fn shared(&self) -> Arc<DynamicImage> {
        match &*self.slot {
            Slot::Resident(image) => image.clone(),
            Slot::Spilled(_) => unreachable!("an image stays in memory while a handle holds it"),
        }
    }
}

impl Deref for ImageGuard<'_> {
    type Target = DynamicImage;

    fn deref(&self) -> &DynamicImage {
        match &*self.slot {
            Slot::Resident(image) => image,
            Slot::Spilled(_) => unreachable!("an image stays in memory while a handle holds it"),
        }
    }
}

impl DerefMut for ImageGuard<'_> {
    fn deref_mut(&mut self) -> &mut DynamicImage {
        self.changed = true;
        match &mut *self.slot {
            Slot::Resident(image) => Arc::make_mut(image),
            Slot::Spilled(_) => unreachable!("an image stays in memory while a handle holds it"),
        }
    }
}

impl Drop for ImageGuard<'_> {
    fn drop(&mut self) {
        if self.changed
            && let Slot::Resident(image) = &*self.slot
        {
            self.cell.count(pixel_bytes(image));
        }
    }
}

/// The execution cache entry of one image.
pub struct ImageEntry {
    cell: Arc<ImageCell>,
}

impl Cacheable for ImageEntry {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

async fn run_images(cache: &ExecutionCache) -> Arc<RunImages> {
    if let Some(images) = cache
        .read()
        .await
        .get(RUN_IMAGES_REF)
        .and_then(|entry| entry.downcast_ref::<RunImagesEntry>())
    {
        return images.0.clone();
    }
    let mut cache = cache.write().await;
    if let Some(images) = cache
        .get(RUN_IMAGES_REF)
        .and_then(|entry| entry.downcast_ref::<RunImagesEntry>())
    {
        return images.0.clone();
    }
    let images = Arc::new(RunImages::default());
    cache.insert(
        RUN_IMAGES_REF.to_string(),
        Arc::new(RunImagesEntry(images.clone())),
    );
    images
}

async fn cell(cache: &ExecutionCache, id: &str) -> Result<Arc<ImageCell>> {
    let cache = cache.read().await;
    let entry = cache
        .get(id)
        .ok_or_else(|| anyhow!("Image {id} not found in the run's cache"))?;
    entry
        .downcast_ref::<ImageEntry>()
        .map(|entry| entry.cell.clone())
        .ok_or_else(|| anyhow!("The run's cache entry {id} is not an image"))
}

async fn insert(cache: &ExecutionCache, id: String, image: Arc<DynamicImage>) {
    let images = run_images(cache).await;
    let cell = images.cell(image);
    cache
        .write()
        .await
        .insert(id, Arc::new(ImageEntry { cell }));
    images.enforce().await;
}

/// Adds `image` to the run and returns its id.
pub async fn add_image(cache: &ExecutionCache, image: DynamicImage) -> String {
    let id = create_id();
    insert(cache, id.clone(), Arc::new(image)).await;
    id
}

/// The image `id` names, held in memory until the handle is dropped.
pub async fn image_handle(cache: &ExecutionCache, id: &str) -> Result<ImageHandle> {
    let handle = cell(cache, id).await?.handle().await?;
    handle.cell.images.enforce().await;
    Ok(handle)
}

/// A new image with `id`'s pixels, shared until either changes.
pub async fn copy_image(cache: &ExecutionCache, id: &str) -> Result<String> {
    let pixels = image_handle(cache, id).await?.lock().await.shared();
    let copy = create_id();
    insert(cache, copy.clone(), pixels).await;
    Ok(copy)
}

/// Whether the cache entry is an image.
pub fn is_image(entry: &dyn Cacheable) -> bool {
    entry.as_any().is::<ImageEntry>()
}

/// Whether the cache entry is the run's own bookkeeping for its images.
pub(crate) fn is_image_bookkeeping(key: &str, entry: &dyn Cacheable) -> bool {
    key == RUN_IMAGES_REF || is_image(entry)
}

/// Every image the run holds, by id, read back from disk where needed.
pub(crate) async fn capture(cache: &ExecutionCache) -> Result<Vec<(String, Arc<DynamicImage>)>> {
    let ids: Vec<String> = cache
        .read()
        .await
        .iter()
        .filter(|(_, entry)| is_image(entry.as_ref()))
        .map(|(id, _)| id.clone())
        .collect();
    let mut images = Vec::with_capacity(ids.len());
    for id in ids {
        let pixels = image_handle(cache, &id).await?.lock().await.shared();
        images.push((id, pixels));
    }
    images.sort_by(|(left, _), (right, _)| left.cmp(right));
    Ok(images)
}

/// Puts checkpointed images into a run's cache under their ids.
pub(crate) async fn restore(cache: &ExecutionCache, images: &[(String, Arc<DynamicImage>)]) {
    for (id, image) in images {
        insert(cache, id.clone(), image.clone()).await;
    }
}

/// The bytes an image's pixels take.
pub fn pixel_bytes(image: &DynamicImage) -> usize {
    image.as_bytes().len()
}

const RAW_HEADER: usize = 9;

mod raw_tag {
    pub const LUMA8: u8 = 0;
    pub const LUMA_A8: u8 = 1;
    pub const RGB8: u8 = 2;
    pub const RGBA8: u8 = 3;
    pub const LUMA16: u8 = 4;
    pub const LUMA_A16: u8 = 5;
    pub const RGB16: u8 = 6;
    pub const RGBA16: u8 = 7;
    pub const RGB32F: u8 = 8;
    pub const RGBA32F: u8 = 9;
}

/// Writes the image as its color type, width and height, then its samples in little-endian
/// order. Equal images give equal bytes. A color type this format does not know is written
/// as RGBA8.
pub fn encode_raw(image: &DynamicImage, out: &mut Vec<u8>) {
    let header = |out: &mut Vec<u8>, tag: u8| {
        out.push(tag);
        out.extend_from_slice(&image.width().to_le_bytes());
        out.extend_from_slice(&image.height().to_le_bytes());
    };
    let u16s = |out: &mut Vec<u8>, samples: &[u16]| {
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
    };
    let f32s = |out: &mut Vec<u8>, samples: &[f32]| {
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
    };
    match image {
        DynamicImage::ImageLuma8(buffer) => {
            header(out, raw_tag::LUMA8);
            out.extend_from_slice(buffer.as_raw());
        }
        DynamicImage::ImageLumaA8(buffer) => {
            header(out, raw_tag::LUMA_A8);
            out.extend_from_slice(buffer.as_raw());
        }
        DynamicImage::ImageRgb8(buffer) => {
            header(out, raw_tag::RGB8);
            out.extend_from_slice(buffer.as_raw());
        }
        DynamicImage::ImageRgba8(buffer) => {
            header(out, raw_tag::RGBA8);
            out.extend_from_slice(buffer.as_raw());
        }
        DynamicImage::ImageLuma16(buffer) => {
            header(out, raw_tag::LUMA16);
            u16s(out, buffer.as_raw());
        }
        DynamicImage::ImageLumaA16(buffer) => {
            header(out, raw_tag::LUMA_A16);
            u16s(out, buffer.as_raw());
        }
        DynamicImage::ImageRgb16(buffer) => {
            header(out, raw_tag::RGB16);
            u16s(out, buffer.as_raw());
        }
        DynamicImage::ImageRgba16(buffer) => {
            header(out, raw_tag::RGBA16);
            u16s(out, buffer.as_raw());
        }
        DynamicImage::ImageRgb32F(buffer) => {
            header(out, raw_tag::RGB32F);
            f32s(out, buffer.as_raw());
        }
        DynamicImage::ImageRgba32F(buffer) => {
            header(out, raw_tag::RGBA32F);
            f32s(out, buffer.as_raw());
        }
        other => {
            header(out, raw_tag::RGBA8);
            out.extend_from_slice(other.to_rgba8().as_raw());
        }
    }
}

/// Reads what [`encode_raw`] wrote.
pub fn decode_raw(bytes: &[u8]) -> Result<DynamicImage> {
    if bytes.len() < RAW_HEADER {
        bail!(
            "A raw image needs {RAW_HEADER} header bytes, got {}",
            bytes.len()
        );
    }
    let tag = bytes[0];
    let width = u32::from_le_bytes(bytes[1..5].try_into()?);
    let height = u32::from_le_bytes(bytes[5..9].try_into()?);
    let samples = &bytes[RAW_HEADER..];
    let (channels, sample_bytes) = match tag {
        raw_tag::LUMA8 => (1, 1),
        raw_tag::LUMA_A8 => (2, 1),
        raw_tag::RGB8 => (3, 1),
        raw_tag::RGBA8 => (4, 1),
        raw_tag::LUMA16 => (1, 2),
        raw_tag::LUMA_A16 => (2, 2),
        raw_tag::RGB16 => (3, 2),
        raw_tag::RGBA16 => (4, 2),
        raw_tag::RGB32F => (3, 4),
        raw_tag::RGBA32F => (4, 4),
        tag => bail!("Unknown raw image color type {tag}"),
    };
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(channels * sample_bytes))
        .ok_or_else(|| anyhow!("A raw image of {width}x{height} is too large"))?;
    if samples.len() != expected {
        bail!(
            "A raw {width}x{height} image with color type {tag} needs {expected} sample bytes, got {}",
            samples.len()
        );
    }
    let u8s = || samples.to_vec();
    let u16s = || -> Vec<u16> {
        samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect()
    };
    let f32s = || -> Vec<f32> {
        samples
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect()
    };
    let wrong = || anyhow!("A raw {width}x{height} image does not fit its samples");
    Ok(match tag {
        raw_tag::LUMA8 => {
            DynamicImage::ImageLuma8(ImageBuffer::from_raw(width, height, u8s()).ok_or_else(wrong)?)
        }
        raw_tag::LUMA_A8 => DynamicImage::ImageLumaA8(
            ImageBuffer::from_raw(width, height, u8s()).ok_or_else(wrong)?,
        ),
        raw_tag::RGB8 => {
            DynamicImage::ImageRgb8(ImageBuffer::from_raw(width, height, u8s()).ok_or_else(wrong)?)
        }
        raw_tag::RGBA8 => {
            DynamicImage::ImageRgba8(ImageBuffer::from_raw(width, height, u8s()).ok_or_else(wrong)?)
        }
        raw_tag::LUMA16 => DynamicImage::ImageLuma16(
            ImageBuffer::from_raw(width, height, u16s()).ok_or_else(wrong)?,
        ),
        raw_tag::LUMA_A16 => DynamicImage::ImageLumaA16(
            ImageBuffer::from_raw(width, height, u16s()).ok_or_else(wrong)?,
        ),
        raw_tag::RGB16 => DynamicImage::ImageRgb16(
            ImageBuffer::from_raw(width, height, u16s()).ok_or_else(wrong)?,
        ),
        raw_tag::RGBA16 => DynamicImage::ImageRgba16(
            ImageBuffer::from_raw(width, height, u16s()).ok_or_else(wrong)?,
        ),
        raw_tag::RGB32F => DynamicImage::ImageRgb32F(
            ImageBuffer::from_raw(width, height, f32s()).ok_or_else(wrong)?,
        ),
        _ => DynamicImage::ImageRgba32F(
            ImageBuffer::from_raw(width, height, f32s()).ok_or_else(wrong)?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::image::{Luma, LumaA, Rgb, Rgba};

    fn cache_with_limit(limit: usize) -> (ExecutionCache, Arc<RunImages>) {
        let images = Arc::new(RunImages::with_memory_limit(limit));
        let mut entries: AHashMap<String, Arc<dyn Cacheable>> = AHashMap::new();
        entries.insert(
            RUN_IMAGES_REF.to_string(),
            Arc::new(RunImagesEntry(images.clone())),
        );
        (RwLock::new(entries), images)
    }

    fn gray(side: u32, shade: u8) -> DynamicImage {
        DynamicImage::ImageLuma8(ImageBuffer::from_pixel(side, side, Luma([shade])))
    }

    async fn spilled_to(cache: &ExecutionCache, id: &str) -> Option<PathBuf> {
        match &*cell(cache, id).await.unwrap().slot.lock().await {
            Slot::Spilled(path) => Some(path.clone()),
            Slot::Resident(_) => None,
        }
    }

    async fn pixels(cache: &ExecutionCache, id: &str) -> DynamicImage {
        image_handle(cache, id).await.unwrap().lock().await.clone()
    }

    #[test]
    fn raw_images_read_back_as_written_for_every_color_type() {
        let images = [
            DynamicImage::ImageLuma8(ImageBuffer::from_fn(3, 2, |x, y| Luma([(x * 7 + y) as u8]))),
            DynamicImage::ImageLumaA8(ImageBuffer::from_fn(2, 3, |x, y| {
                LumaA([x as u8, 255 - y as u8])
            })),
            DynamicImage::ImageRgb8(ImageBuffer::from_fn(4, 1, |x, _| Rgb([x as u8, 128, 255]))),
            DynamicImage::ImageRgba8(ImageBuffer::from_fn(1, 4, |_, y| {
                Rgba([0, y as u8, 2, 255])
            })),
            DynamicImage::ImageLuma16(ImageBuffer::from_fn(2, 2, |x, y| {
                Luma([u16::MAX - (x * 300 + y) as u16])
            })),
            DynamicImage::ImageLumaA16(ImageBuffer::from_fn(2, 1, |x, _| {
                LumaA([x as u16 * 257, 1])
            })),
            DynamicImage::ImageRgb16(ImageBuffer::from_fn(1, 2, |_, y| {
                Rgb([y as u16, 0x0102, u16::MAX])
            })),
            DynamicImage::ImageRgba16(ImageBuffer::from_fn(2, 2, |x, y| {
                Rgba([x as u16, y as u16, 0xff00, 0x00ff])
            })),
            DynamicImage::ImageRgb32F(ImageBuffer::from_fn(2, 1, |x, _| {
                Rgb([-0.0, f32::MIN_POSITIVE, x as f32 + 0.25])
            })),
            DynamicImage::ImageRgba32F(ImageBuffer::from_fn(1, 1, |_, _| {
                Rgba([1.5, -2.0, f32::MAX, 0.0])
            })),
            DynamicImage::ImageRgb8(ImageBuffer::new(0, 5)),
        ];
        for image in images {
            let mut raw = Vec::new();
            encode_raw(&image, &mut raw);
            assert_eq!(raw.len(), RAW_HEADER + pixel_bytes(&image));
            let decoded = decode_raw(&raw).unwrap();
            assert_eq!(decoded, image);
            let mut again = Vec::new();
            encode_raw(&decoded, &mut again);
            assert_eq!(again, raw, "{:?} encodes canonically", image.color());
            if raw.len() > RAW_HEADER {
                assert!(decode_raw(&raw[..raw.len() - 1]).is_err());
            }
        }
        assert!(
            decode_raw(&[0; 4])
                .unwrap_err()
                .to_string()
                .contains("header")
        );
        let mut unknown = Vec::new();
        encode_raw(&gray(1, 0), &mut unknown);
        unknown[0] = 77;
        assert!(decode_raw(&unknown).unwrap_err().to_string().contains("77"));
    }

    #[tokio::test]
    async fn images_past_the_budget_move_to_disk_least_recently_used_first_and_come_back() {
        let (cache, images) = cache_with_limit(250);
        let first = add_image(&cache, gray(10, 1)).await;
        let second = add_image(&cache, gray(10, 2)).await;
        assert!(spilled_to(&cache, &first).await.is_none());
        let third = add_image(&cache, gray(10, 3)).await;
        let path = spilled_to(&cache, &first)
            .await
            .expect("the oldest image moved");
        assert!(path.exists());
        assert!(spilled_to(&cache, &second).await.is_none());
        assert!(spilled_to(&cache, &third).await.is_none());
        assert_eq!(images.resident(), 200);

        assert_eq!(pixels(&cache, &first).await, gray(10, 1));
        assert!(!path.exists());
        assert!(spilled_to(&cache, &first).await.is_none());
        assert!(spilled_to(&cache, &second).await.is_some());
        assert_eq!(images.resident(), 200);

        let moved = spilled_to(&cache, &second).await.unwrap();
        cache.write().await.remove(&second);
        assert!(!moved.exists(), "a dropped image takes its file with it");
        cache.write().await.remove(&first);
        assert_eq!(images.resident(), 100);
    }

    #[tokio::test]
    async fn held_and_shared_images_stay_in_memory() {
        let (cache, images) = cache_with_limit(150);
        let original = add_image(&cache, gray(10, 1)).await;
        let copy = copy_image(&cache, &original).await.unwrap();
        assert!(spilled_to(&cache, &original).await.is_none());
        assert!(spilled_to(&cache, &copy).await.is_none());
        assert_eq!(images.resident(), 200);

        let held = image_handle(&cache, &copy).await.unwrap();
        held.lock()
            .await
            .as_mut_luma8()
            .unwrap()
            .put_pixel(0, 0, Luma([9]));
        let reader = image_handle(&cache, &original)
            .await
            .unwrap()
            .lock()
            .await
            .shared();
        let latest = add_image(&cache, gray(10, 3)).await;
        assert!(
            spilled_to(&cache, &copy).await.is_none(),
            "a held image stays"
        );
        assert!(
            spilled_to(&cache, &original).await.is_none(),
            "a read image stays"
        );
        assert!(spilled_to(&cache, &latest).await.is_some());
        drop(reader);
        drop(held);
        image_handle(&cache, &latest).await.unwrap();
        assert!(spilled_to(&cache, &original).await.is_some());
        assert!(spilled_to(&cache, &copy).await.is_some());
        assert_eq!(images.resident(), 100);
    }

    #[tokio::test]
    async fn a_copy_shares_its_pixels_until_either_side_writes() {
        let (cache, images) = cache_with_limit(usize::MAX);
        let original = add_image(&cache, gray(4, 1)).await;
        let copy = copy_image(&cache, &original).await.unwrap();
        let shared = |id: &str| {
            let id = id.to_string();
            let cache = &cache;
            async move {
                image_handle(cache, &id)
                    .await
                    .unwrap()
                    .lock()
                    .await
                    .shared()
            }
        };
        assert!(Arc::ptr_eq(&shared(&original).await, &shared(&copy).await));

        {
            let handle = image_handle(&cache, &copy).await.unwrap();
            let mut guard = handle.lock().await;
            guard.as_mut_luma8().unwrap().put_pixel(0, 0, Luma([9]));
        }
        assert!(!Arc::ptr_eq(&shared(&original).await, &shared(&copy).await));
        assert_eq!(pixels(&cache, &original).await, gray(4, 1));
        assert_eq!(
            pixels(&cache, &copy)
                .await
                .as_luma8()
                .unwrap()
                .get_pixel(0, 0)
                .0,
            [9]
        );

        let before = shared(&original).await;
        image_handle(&cache, &original)
            .await
            .unwrap()
            .lock()
            .await
            .replace(gray(2, 5));
        assert_eq!(*before, gray(4, 1), "a reader keeps the image it read");
        assert_eq!(pixels(&cache, &original).await, gray(2, 5));
        assert_eq!(images.resident(), 4 + 16);
    }
}
