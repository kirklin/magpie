//! Pictures decoded once, off the main thread, at the size they are shown.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui::{AppContext, Context, RenderImage, SharedString, Task};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, Frame, ImageFormat, ImageReader, RgbaImage, imageops::FilterType};

use crate::platform::Platform;

/// Enough for a few screens of rows and the last previews.
const CAPACITY: usize = 64 * 1024 * 1024;
/// Longer animations only show their first picture.
const ANIMATION_LIMIT: usize = 48 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// The picture in an image file.
    Picture(Arc<Path>),
    /// What the system shows for a file: a thumbnail or an icon.
    File(Arc<Path>),
    /// The icon of an application.
    App(SharedString),
}

type Key = (Source, u32);

struct Slot {
    state: Loaded,
    bytes: usize,
    used: u64,
    _loading: Option<Task<()>>,
}

#[derive(Clone)]
pub enum Loaded {
    Pending,
    Ready(Picture),
    Failed,
}

#[derive(Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    /// Whether what is behind it shows through somewhere.
    pub transparent: bool,
}

pub struct Images {
    platform: Arc<dyn Platform>,
    slots: HashMap<Key, Slot>,
    clock: u64,
}

impl Images {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            slots: HashMap::new(),
            clock: 0,
        }
    }

    /// The picture scaled down to fit a square of `edge` device pixels. The
    /// first time it is asked for it is only loaded; observers of this entity
    /// hear when it is there.
    pub fn get(&mut self, source: Source, edge: u32, cx: &mut Context<Self>) -> Loaded {
        self.clock += 1;
        let key = (source, edge);
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.used = self.clock;
            return slot.state.clone();
        }
        let platform = self.platform.clone();
        let source = key.0.clone();
        let decoded = cx.background_spawn(async move { decode(&source, edge, &*platform) });
        let loading = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let decoded = decoded.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(slot) = this.slots.get_mut(&loading) {
                    slot.state = match decoded {
                        Ok(picture) => {
                            slot.bytes = byte_size(&picture.image);
                            Loaded::Ready(picture)
                        }
                        Err(error) => {
                            log::debug!("cannot show a picture: {error:#}");
                            Loaded::Failed
                        }
                    };
                    slot._loading = None;
                    this.evict(cx);
                    cx.notify();
                }
            });
        });
        self.slots.insert(
            key,
            Slot {
                state: Loaded::Pending,
                bytes: 0,
                used: self.clock,
                _loading: Some(task),
            },
        );
        Loaded::Pending
    }

    fn evict(&mut self, cx: &mut Context<Self>) {
        let mut total: usize = self.slots.values().map(|slot| slot.bytes).sum();
        while total > CAPACITY && self.slots.len() > 1 {
            let oldest = self
                .slots
                .iter()
                .filter(|(_, slot)| slot.bytes > 0)
                .min_by_key(|(_, slot)| slot.used)
                .map(|(key, _)| key.clone());
            let Some(slot) = oldest.and_then(|key| self.slots.remove(&key)) else {
                break;
            };
            total -= slot.bytes;
            if let Loaded::Ready(picture) = slot.state {
                cx.drop_image(picture.image, None);
            }
        }
    }

    pub fn clear(&mut self) {
        self.slots = HashMap::new();
    }
}

fn byte_size(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|frame| image.as_bytes(frame))
        .map(<[u8]>::len)
        .sum()
}

fn decode(source: &Source, edge: u32, platform: &dyn Platform) -> Result<Picture> {
    let image = match source {
        Source::App(id) => platform
            .app_icon(id, edge)
            .context("the application has no icon")?,
        Source::File(path) => platform
            .file_image(path, edge)
            .context("the file has no icon")?,
        Source::Picture(path) => {
            if let Some(frames) = animation(path, edge) {
                return Ok(Picture {
                    image: Arc::new(RenderImage::new(frames)),
                    transparent: false,
                });
            }
            match platform.decode_image(path, edge) {
                Some(image) => image,
                None => fit(
                    ImageReader::open(path)?
                        .with_guessed_format()?
                        .decode()?
                        .into_rgba8(),
                    edge,
                ),
            }
        }
    };
    Ok(Picture {
        transparent: image.pixels().any(|pixel| pixel.0[3] < 255),
        image: Arc::new(RenderImage::new(vec![Frame::new(bgra(image))])),
    })
}

fn fit(image: RgbaImage, edge: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    if width <= edge && height <= edge {
        return image;
    }
    image::DynamicImage::from(image)
        .resize(edge, edge, FilterType::Triangle)
        .into_rgba8()
}

/// GPUI wants the blue channel first.
fn bgra(mut image: RgbaImage) -> RgbaImage {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    image
}

/// The frames of an animated GIF, or `None` for anything else.
fn animation(path: &Path, edge: u32) -> Option<Vec<Frame>> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    if reader.format() != Some(ImageFormat::Gif) {
        return None;
    }
    let decoder = GifDecoder::new(reader.into_inner()).ok()?;
    let mut frames = Vec::new();
    let mut bytes = 0;
    for frame in decoder.into_frames() {
        let frame = frame.ok()?;
        let delay = frame.delay();
        let image = bgra(fit(frame.into_buffer(), edge));
        bytes += image.len();
        if bytes > ANIMATION_LIMIT {
            return None;
        }
        frames.push(Frame::from_parts(image, 0, 0, delay));
    }
    (frames.len() > 1).then_some(frames)
}
