//! Letting an ordinary headless test render its windows to images.
//!
//! A `#[gpui::test]` context has no renderer: it draws a window's scene but
//! rasterizes nothing, and uses a text system that measures nothing. A test
//! opts in with `#[gpui::test(render)]` or `cx.enable_rendering(..)`, which
//! gives it a real text system and the platform's offscreen renderer (Metal
//! on macOS, wgpu elsewhere, or a CPU renderer where there is no GPU or when
//! `GPUI_TEST_RENDERER=cpu` is set). No window opens and no screen-recording
//! permission is needed. Tests that do not opt in are unchanged.
//!
//! Once on, `cx.screenshot("name")` renders the window's current frame to a
//! PNG and returns its path, and `cx.screenshot_element("name", role, label)`
//! writes only the bounds of the element found by role and name through the
//! accessibility tree (see [`crate::fast::ui_test`]).
//!
//! The renderer comes from `gpui_platform`, which this crate cannot depend
//! on, so `#[gpui::test(render)]` expands to
//! `cx.enable_rendering(gpui_platform::test_rendering())`.
//!
//! See `docs/ui-testing.md`.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::Arc,
};

use accesskit::Role;
use anyhow::{Context as _, Result, anyhow, bail};
use image::RgbaImage;

use crate::{
    AssetSource, Bounds, DevicePixels, Pixels, PlatformHeadlessRenderer, PlatformTextSystem,
    Scene, SharedString, Size, SvgRenderer, TestAppContext, TextSystem, VisualTestContext, point,
    size,
};

/// The device pixels an element's `bounds` cover in a window of `size` (the
/// whole pixel an edge falls in), or `None` when none of them are in the window.
pub(crate) fn element_region(
    bounds: Bounds<Pixels>,
    scale: f32,
    window: Size<DevicePixels>,
) -> Option<Bounds<DevicePixels>> {
    let (width, height) = (window.width.0.max(0) as u32, window.height.0.max(0) as u32);
    let left = ((bounds.left().0 * scale).floor().max(0.) as u32).min(width);
    let top = ((bounds.top().0 * scale).floor().max(0.) as u32).min(height);
    let right = ((bounds.right().0 * scale).ceil().max(0.) as u32).min(width);
    let bottom = ((bounds.bottom().0 * scale).ceil().max(0.) as u32).min(height);
    if right <= left || bottom <= top {
        return None;
    }
    Some(Bounds {
        origin: point(DevicePixels(left as i32), DevicePixels(top as i32)),
        size: size(
            DevicePixels((right - left) as i32),
            DevicePixels((bottom - top) as i32),
        ),
    })
}

/// Draws `region` of a test window's frame with its offscreen renderer.
pub(crate) fn render_region(
    renderer: &mut Option<Box<dyn PlatformHeadlessRenderer>>,
    size: Size<DevicePixels>,
    scene: &Scene,
    region: Bounds<DevicePixels>,
) -> Result<RgbaImage> {
    match renderer {
        Some(renderer) => renderer.render_scene_region_to_image(scene, size, region),
        None => bail!("render_to_image not available: no HeadlessRenderer configured"),
    }
}

/// Draws `region` of a frame of the test window `window` with its renderer.
pub(crate) fn render_test_window_region(
    window: &crate::TestWindow,
    scene: &Scene,
    region: Bounds<DevicePixels>,
) -> Result<RgbaImage> {
    let scale_factor = crate::PlatformWindow::scale_factor(window);
    let mut state = window.0.lock();
    let size = state.bounds.size.to_device_pixels(scale_factor);
    render_region(&mut state.renderer, size, scene, region)
}

impl crate::Window {
    /// Like `render_to_image`, for `region` of the frame only.
    pub fn render_region_to_image(&self, region: Bounds<DevicePixels>) -> Result<RgbaImage> {
        self.platform_window
            .render_region_to_image(&self.rendered_frame.scene, region)
    }
}

/// What a test needs to render its windows: a real text system and a factory
/// for the platform's offscreen renderer. `gpui_platform::test_rendering()`
/// builds the one for the current platform.
pub struct TestRendering {
    text_system: Arc<dyn PlatformTextSystem>,
    renderer_factory: Box<dyn Fn() -> Result<Option<Box<dyn PlatformHeadlessRenderer>>>>,
}

impl TestRendering {
    /// `renderer_factory` is called once for every window the test opens.
    pub fn new(
        text_system: Arc<dyn PlatformTextSystem>,
        renderer_factory: impl Fn() -> Result<Option<Box<dyn PlatformHeadlessRenderer>>> + 'static,
    ) -> Self {
        Self {
            text_system,
            renderer_factory: Box::new(renderer_factory),
        }
    }
}

thread_local! {
    /// SVG paths this thread tried to paint and found no asset for.
    static MISSING_SVGS: RefCell<Vec<SharedString>> = const { RefCell::new(Vec::new()) };
}

/// Called when painting an SVG finds no asset at its path, so a screenshot
/// can say so instead of showing an empty space.
pub(crate) fn note_missing_svg(path: &SharedString) {
    MISSING_SVGS.with(|missing| {
        let mut missing = missing.borrow_mut();
        if !missing.contains(path) {
            missing.push(path.clone());
        }
    });
}

fn take_missing_svgs() -> Vec<SharedString> {
    MISSING_SVGS.with(|missing| std::mem::take(&mut *missing.borrow_mut()))
}

impl TestAppContext {
    /// Lets this test's windows render to images: gives the context a real
    /// text system and the offscreen renderer in `rendering`, so
    /// [`VisualTestContext::screenshot`] works. Call it before opening a
    /// window. `#[gpui::test(render)]` does this at the start of the test.
    pub fn enable_rendering(&mut self, rendering: TestRendering) {
        assert!(
            !self.app.borrow().windows.values().any(Option::is_some),
            "enable_rendering must be called before the test opens a window"
        );
        let TestRendering {
            text_system,
            renderer_factory,
        } = rendering;
        let installed = &self.test_platform.fast_rendering;
        *installed.text_system.borrow_mut() = Some(text_system.clone());
        *installed.renderer_factory.borrow_mut() = Some(renderer_factory);
        let text_system = Arc::new(TextSystem::new(text_system));
        self.app.borrow_mut().text_system = text_system.clone();
        self.text_system = text_system;
        take_missing_svgs();
    }

    /// Whether [`Self::enable_rendering`] was called.
    pub fn is_rendering(&self) -> bool {
        self.test_platform
            .fast_rendering
            .renderer_factory
            .borrow()
            .is_some()
    }

    /// Sets where `svg().path(..)` and `img(..)` find their assets. Without
    /// one, an SVG icon paints nothing, and a screenshot of a window that
    /// has one fails saying which path is missing.
    pub fn set_asset_source(&mut self, asset_source: impl AssetSource) {
        let asset_source: Arc<dyn AssetSource> = Arc::new(asset_source);
        let mut app = self.app.borrow_mut();
        app.svg_renderer = SvgRenderer::new(asset_source.clone());
        app.asset_source = asset_source;
    }
}

/// The folder screenshots go in: `GPUI_SCREENSHOT_DIR` if set, else
/// `gpui-screenshots` in the cargo target directory.
pub fn screenshot_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("GPUI_SCREENSHOT_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    target_dir().join("gpui-screenshots")
}

/// The cargo target directory: the nearest folder above the running test
/// binary that cargo tagged with a `CACHEDIR.TAG`.
fn target_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1) {
            if dir.join("CACHEDIR.TAG").is_file() {
                return dir.to_path_buf();
            }
        }
    }
    if let Some(dir) = std::env::var_os("CARGO_TARGET_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::temp_dir()
}

/// `name` made safe to be a file name: anything but letters, digits, `-`,
/// `_`, `.` and spaces becomes `_`, a leading `.` gets a `_` before it, and a
/// trailing `.png` is dropped.
fn file_stem(name: &str) -> Result<String> {
    let name = name.strip_suffix(".png").unwrap_or(name);
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if stem.trim_matches(|c| c == '.' || c == ' ').is_empty() {
        bail!("a screenshot needs a name, got {name:?}");
    }
    // Not a hidden file, and never `..`.
    Ok(if stem.starts_with('.') {
        format!("_{stem}")
    } else {
        stem
    })
}

fn screenshot_path(test_name: Option<&str>, name: &str) -> Result<PathBuf> {
    let folder = file_stem(test_name.unwrap_or("test"))?;
    Ok(screenshot_dir()
        .join(folder)
        .join(format!("{}.png", file_stem(name)?)))
}

/// The keyword of the PNG text chunk that holds [`pixels_hash`] of the image.
const PIXELS_KEYWORD: &[u8] = b"gpui-pixels";

/// A hash of the image's size and pixels: eight lanes of multiply and xor, which
/// run at memory speed where the PNG encoder takes a second a run. A word that
/// differs keeps its lane different, as both steps are one to one.
fn pixels_hash(image: &RgbaImage) -> u64 {
    use std::hash::{Hash, Hasher};
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let data = image.as_raw().as_slice();
    let chunks = data.chunks_exact(64);
    let rest = chunks.remainder();
    // Eight named lanes, not an array zipped with the words: at opt-level 1 that loop kept the lanes on the stack at ~3 instructions a byte
    let (mut l0, mut l1, mut l2, mut l3) = (0u64, 0u64, 0u64, 0u64);
    let (mut l4, mut l5, mut l6, mut l7) = (0u64, 0u64, 0u64, 0u64);
    for chunk in chunks {
        let words = chunk.as_ptr().cast::<u64>();
        // SAFETY: the chunk is 64 bytes, read as eight words wherever it sits
        unsafe {
            l0 = (l0 ^ u64::from_le(words.read_unaligned())).wrapping_mul(K);
            l1 = (l1 ^ u64::from_le(words.add(1).read_unaligned())).wrapping_mul(K);
            l2 = (l2 ^ u64::from_le(words.add(2).read_unaligned())).wrapping_mul(K);
            l3 = (l3 ^ u64::from_le(words.add(3).read_unaligned())).wrapping_mul(K);
            l4 = (l4 ^ u64::from_le(words.add(4).read_unaligned())).wrapping_mul(K);
            l5 = (l5 ^ u64::from_le(words.add(5).read_unaligned())).wrapping_mul(K);
            l6 = (l6 ^ u64::from_le(words.add(6).read_unaligned())).wrapping_mul(K);
            l7 = (l7 ^ u64::from_le(words.add(7).read_unaligned())).wrapping_mul(K);
        }
    }
    let mut hasher = std::hash::DefaultHasher::new();
    (image.width(), image.height(), [l0, l1, l2, l3, l4, l5, l6, l7], rest).hash(&mut hasher);
    hasher.finish()
}

/// The PNG's `tEXt` chunk for `hash`.
fn pixels_chunk(hash: u64) -> Vec<u8> {
    let mut body = b"tEXt".to_vec();
    body.extend_from_slice(PIXELS_KEYWORD);
    body.push(0);
    body.extend_from_slice(format!("{hash:016x}").as_bytes());
    let mut chunk = ((body.len() - 4) as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&body).to_be_bytes());
    chunk
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Whether the PNG at `path` was written by [`save`] from pixels with `hash`:
/// its chunk sits right after the header, in the file's first bytes.
fn holds_pixels(path: &Path, hash: u64) -> bool {
    use std::io::Read as _;
    let chunk = pixels_chunk(hash);
    let mut head = vec![0; PNG_HEADER + chunk.len()];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok_and(|()| head[PNG_HEADER..] == chunk[..])
}

/// The PNG signature and its `IHDR` chunk, which come first in every PNG.
const PNG_HEADER: usize = 8 + 8 + 13 + 4;

fn save(image: &RgbaImage, path: &Path) -> Result<()> {
    // A screenshot that comes out the same as the file already there is left as it is, without encoding it again
    let hash = pixels_hash(image);
    if holds_pixels(path, hash) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating the screenshot folder {}", parent.display()))?;
    }
    // Fast compression and one filter: a test's screenshot is looked at, not shipped, and the defaults took most of its time
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    image
        .write_with_encoder(encoder)
        .with_context(|| format!("encoding the screenshot {}", path.display()))?;
    png.splice(PNG_HEADER..PNG_HEADER, pixels_chunk(hash));
    std::fs::write(path, png).with_context(|| format!("writing the screenshot {}", path.display()))
}

impl VisualTestContext {
    /// Renders the window's current frame to an image the size of the window
    /// in device pixels (its size times its scale factor).
    ///
    /// Fails when the test did not enable rendering, when the platform has
    /// no offscreen renderer, or when the frame paints an SVG whose asset
    /// the test did not supply (see [`TestAppContext::set_asset_source`]).
    pub fn screenshot_image(&mut self) -> Result<RgbaImage> {
        self.render_frame(None)
    }

    /// The frame, or with `element` (its bounds, role and name) only the
    /// element's bounds, drawn without drawing the rest of the window.
    fn render_frame(
        &mut self,
        element: Option<(Bounds<Pixels>, Role, &str)>,
    ) -> Result<RgbaImage> {
        if !self.is_rendering() {
            bail!(
                "this test can't take a screenshot: rendering is not enabled. Use \
                 `#[gpui::test(render)]`, or call `cx.enable_rendering(..)` before \
                 opening the window"
            );
        }
        // Draw the frame again, so a missing asset is noted by this frame and
        // not left over from an earlier one.
        take_missing_svgs();
        self.update(|window, _| window.refresh());
        crate::fast::ui_test::settle(self);
        let image = self
            .update(|window, _| match element {
                None => window.render_to_image(),
                Some((bounds, role, label)) => {
                    let scale = window.scale_factor();
                    let size = window.bounds().size.to_device_pixels(scale);
                    let Some(region) = element_region(bounds, scale, size) else {
                        bail!(
                            "the {role:?} named {label:?} is outside the window or has no size \
                             (bounds {bounds:?}), so there is nothing to crop to"
                        );
                    };
                    window.render_region_to_image(region)
                }
            })
            .map_err(|error| {
                if error.to_string().contains("no HeadlessRenderer configured") {
                    anyhow!(
                        "this platform has no offscreen renderer to take a screenshot with"
                    )
                } else {
                    error
                }
            })?;
        let missing = take_missing_svgs();
        if !missing.is_empty() {
            let paths = missing
                .iter()
                .map(|path| format!("{path:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "the window paints an SVG with no asset to load, so the screenshot would \
                 miss it: {paths}. Give the test an asset source that has {} with \
                 `cx.set_asset_source(..)`",
                if missing.len() == 1 { "it" } else { "them" }
            );
        }
        Ok(image)
    }

    /// Renders the window's current frame and writes it as
    /// `<folder>/<test name>/<name>.png`, returning the path. The folder is
    /// `$GPUI_SCREENSHOT_DIR`, or `gpui-screenshots` in the cargo target
    /// directory. See [`Self::screenshot_image`] for when it fails.
    pub fn screenshot(&mut self, name: &str) -> Result<PathBuf> {
        let path = screenshot_path(self.test_function_name(), name)?;
        let image = self.screenshot_image()?;
        save(&image, &path)?;
        Ok(path)
    }

    /// Like [`Self::screenshot_image`], cut down to the bounds of the one
    /// element with `role` named exactly `label` in the accessibility tree.
    /// Fails, naming the role and label, when there is none or more than
    /// one such element.
    pub fn screenshot_element_image(&mut self, role: Role, label: &str) -> Result<RgbaImage> {
        let bounds = self
            .try_bounds_by_role(role, label)
            .map_err(|message| anyhow!("can't take a screenshot of the element: {message}"))?;
        self.render_frame(Some((bounds, role, label)))
    }

    /// Like [`Self::screenshot`], cut down to the bounds of the one element
    /// with `role` named exactly `label` in the accessibility tree.
    pub fn screenshot_element(&mut self, name: &str, role: Role, label: &str) -> Result<PathBuf> {
        let path = screenshot_path(self.test_function_name(), name)?;
        let image = self.screenshot_element_image(role, label)?;
        save(&image, &path)?;
        Ok(path)
    }
}
