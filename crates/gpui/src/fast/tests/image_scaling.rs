//! Tests of `fast::image_scaling` against real windows: a big image on disk
//! is shown from a variant decoded at its display size, through `img` and
//! through an image cache, and comes back after the atlas loses it.

use crate::{
    AppContext as _, Bounds, Context, DevicePixels, Entity, ImageSource, IntoElement,
    ParentElement as _, Render, RenderImage, RenderImageParams, Resource, RetainAllImageCache,
    Styled as _, TestAppContext, VisualTestContext, Window, div, img, px, size,
};

fn big_image_on_disk(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "gpui-image-scaling-{}-{name}.png",
        std::process::id()
    ));
    let image = image::RgbaImage::from_fn(1600, 1200, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    image.save(&path).unwrap();
    path
}

#[test]
fn an_eager_image_charges_the_pixels_of_every_frame() {
    let frame = || image::Frame::new(image::RgbaImage::new(40, 30));
    let still = RenderImage::new(vec![frame()]);
    assert_eq!(still.memory_bytes(), 40 * 30 * 4);
    let animated = RenderImage::new(vec![frame(), frame(), frame()]);
    assert_eq!(animated.memory_bytes(), 3 * 40 * 30 * 4);
}

#[test]
fn a_lazy_image_charges_only_the_encoded_bytes_it_keeps() {
    let path = big_image_on_disk("memory");
    let encoded = std::fs::read(&path).unwrap();
    let source_size = size(DevicePixels(1600), DevicePixels(1200));
    let resource = Resource::Embedded("memory-bytes".into());

    let from_bytes = crate::fast::image_scaling::lazy_image(&encoded, None, &resource).unwrap();
    assert_eq!(from_bytes.size(0), source_size);
    assert_eq!(from_bytes.memory_bytes(), encoded.len());
    assert!(from_bytes.memory_bytes() < 1600 * 1200 * 4 / 10);

    // Loaded from a file, it keeps the path and reads the file again to decode.
    let from_file =
        crate::fast::image_scaling::lazy_image(&encoded, Some(&path), &resource).unwrap();
    assert_eq!(from_file.size(0), source_size);
    assert_eq!(from_file.memory_bytes(), 0);
    std::fs::remove_file(path).ok();
}

struct Photo {
    source: ImageSource,
    cache: Option<Entity<RetainAllImageCache>>,
}

impl Render for Photo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut photo = img(self.source.clone()).size_full();
        if let Some(cache) = &self.cache {
            photo = photo.image_cache(cache);
        }
        div().w(px(200.)).h(px(150.)).child(photo)
    }
}

/// Draws what changed, as a frame that nothing refreshes does.
fn draw_changes(window: &mut VisualTestContext) {
    window.update(|window, cx| window.draw(cx).clear(cx));
}

fn draw(window: &mut VisualTestContext) {
    window.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

/// The tile bounds of the last sprite the window painted, if any.
fn painted_tile(window: &mut VisualTestContext) -> Option<Bounds<DevicePixels>> {
    window.update(|window, _| {
        window
            .painted_scene()
            .polychrome_sprites
            .last()
            .map(|sprite| sprite.tile.bounds)
    })
}

/// Draws and lets decodes finish until the window paints something.
fn settle(window: &mut VisualTestContext) {
    for _ in 0..4 {
        draw(window);
        window.run_until_parked();
    }
    draw(window);
}

#[gpui::test]
fn a_big_image_is_shown_from_a_variant_at_its_display_size(cx: &mut TestAppContext) {
    let path = big_image_on_disk("img");
    let source = ImageSource::from(path.clone());
    let (_, window) = cx.add_window_view(|_, _| Photo {
        source,
        cache: None,
    });
    let scale = window.update(|window, _| window.scale_factor());
    settle(window);

    let tile = painted_tile(window).expect("the variant is painted once decoded");
    let wanted = (200. * scale).ceil() as i32;
    assert!(
        tile.size.width.0 >= wanted && tile.size.width.0 < wanted + 64,
        "the variant is {:?}, wanted about {wanted} wide",
        tile.size
    );
    assert!(tile.size.width.0 < 1600);
    std::fs::remove_file(path).ok();
}

#[gpui::test]
fn the_image_comes_back_after_the_atlas_loses_it(cx: &mut TestAppContext) {
    let path = big_image_on_disk("miss");
    let source = ImageSource::from(path.clone());
    let (_, window) = cx.add_window_view(|_, _| Photo {
        source,
        cache: None,
    });
    settle(window);
    assert!(painted_tile(window).is_some());
    // Once the variant's pixels were handed out the atlas is all that holds
    // them; clear it.
    draw(window);
    window.update(|window, _| {
        for image_id in crate::fast::image_scaling::all_variant_ids() {
            window.sprite_atlas.remove(
                &RenderImageParams {
                    image_id,
                    frame_index: 0,
                }
                .into(),
            );
        }
    });
    draw(window);
    assert!(
        painted_tile(window).is_none(),
        "the lost image is not painted until decoded again"
    );
    settle(window);
    assert!(painted_tile(window).is_some(), "the image is decoded again");
    std::fs::remove_file(path).ok();
}

#[gpui::test]
fn an_image_cache_loads_big_images_lazily_too(cx: &mut TestAppContext) {
    let path = big_image_on_disk("cache");
    let source = ImageSource::from(path.clone());
    let cache: Entity<RetainAllImageCache> = cx.update(RetainAllImageCache::new);
    let (_, window) = cx.add_window_view({
        let cache = cache.clone();
        move |_, _| Photo {
            source,
            cache: Some(cache),
        }
    });
    settle(window);
    let tile = painted_tile(window).expect("painted through the cache");
    assert!(tile.size.width.0 < 1600);
    // Clearing the cache drops the source and, with it, its variants.
    window.update(|window, cx| cache.update(cx, |cache, cx| cache.clear(window, cx)));
    std::fs::remove_file(path).ok();
}

struct Gallery {
    photo: Entity<Photo>,
    other: Entity<Photo>,
    show_other: bool,
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let gallery = div().child(self.photo.clone());
        if self.show_other {
            gallery.child(self.other.clone())
        } else {
            gallery
        }
    }
}

/// The ids of the variants the window's atlas holds a tile for.
fn variants_in_atlas(window: &mut VisualTestContext) -> Vec<crate::ImageId> {
    window.update(|window, _| {
        crate::fast::image_scaling::all_variant_ids()
            .into_iter()
            .filter(|&image_id| {
                window
                    .sprite_atlas
                    .get_or_insert_with(
                        RenderImageParams {
                            image_id,
                            frame_index: 0,
                        }
                        .into(),
                        &mut || Ok(None),
                    )
                    .ok()
                    .flatten()
                    .is_some()
            })
            .collect()
    })
}

#[gpui::test]
fn a_variant_painted_by_a_reused_view_is_not_released_while_it_is_on_screen(
    cx: &mut TestAppContext,
) {
    let photo_path = big_image_on_disk("on-screen");
    let other_path = big_image_on_disk("on-screen-other");
    let photo = cx.new(|_| Photo {
        source: ImageSource::from(photo_path.clone()),
        cache: None,
    });
    let other = cx.new(|_| Photo {
        source: ImageSource::from(other_path.clone()),
        cache: None,
    });
    let (gallery, window) = cx.add_window_view({
        let (photo, other) = (photo.clone(), other.clone());
        move |_, _| Gallery {
            photo,
            other,
            show_other: false,
        }
    });
    settle(window);
    let shown = crate::fast::image_scaling::on_screen_ids();
    assert!(!shown.is_empty(), "the photo's variant is on screen");
    let tile = painted_tile(window).unwrap();

    // The window sits idle past the time an unused variant is released.
    std::thread::sleep(crate::fast::image_scaling::IDLE + std::time::Duration::from_millis(200));
    // Something else changes: another image paints, which is when idle
    // variants are looked for, while the photo's view is drawn from the last
    // frame without painting.
    window.update(|_, cx| {
        gallery.update(cx, |gallery, cx| {
            gallery.show_other = true;
            cx.notify();
        })
    });
    draw_changes(window);
    window.run_until_parked();
    draw_changes(window);

    let still = variants_in_atlas(window);
    for variant in &shown {
        assert!(
            still.contains(variant),
            "the variant {variant:?} was released while a sprite of the last frame points at it"
        );
    }
    assert_eq!(
        window.update(|window, _| window
            .painted_scene()
            .polychrome_sprites
            .iter()
            .any(|sprite| sprite.tile.bounds == tile)),
        true,
        "the photo is still painted"
    );
    std::fs::remove_file(photo_path).ok();
    std::fs::remove_file(other_path).ok();
}

struct Layered {
    source: ImageSource,
    scroll: crate::ScrollHandle,
}

impl Render for Layered {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use crate::{InteractiveElement as _, StatefulInteractiveElement as _};
        let layered = div()
            .id("layered")
            .w(px(200.))
            .h(px(150.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(img(self.source.clone()).w(px(200.)).h(px(150.)))
            .child(div().h(px(3000.)));
        div().size_full().bg(crate::white()).child(layered)
    }
}

#[gpui::test]
fn a_variant_in_a_composited_layer_is_not_released_while_it_is_on_screen(cx: &mut TestAppContext) {
    use crate::fast::layers::policy::Decision;
    if !crate::fast::layers::COMPILED {
        return;
    }
    let photo_path = big_image_on_disk("layered");
    let other_path = big_image_on_disk("layered-other");
    // A second window, not drawn until the first has gone idle.
    let other = cx.add_window({
        let source = ImageSource::from(other_path.clone());
        move |_, _| Photo {
            source,
            cache: None,
        }
    });
    let (view, window) = cx.add_window_view({
        let source = ImageSource::from(photo_path.clone());
        move |_, _| Layered {
            source,
            scroll: crate::ScrollHandle::new(),
        }
    });
    // `update` draws the frame that follows it.
    let decide = |window: &mut VisualTestContext, decision| {
        window.update(|window, cx| {
            window.fast_layers.forced_decision = Some(decision);
            view.update(cx, |_, cx| cx.notify());
        });
    };
    settle(window);
    // The layer paints its content once, then only composites it.
    decide(window, Decision::Repaint);
    window.run_until_parked();
    decide(window, Decision::Repaint);
    let in_atlas = variants_in_atlas(window);
    let shown: Vec<_> = crate::fast::image_scaling::on_screen_ids()
        .into_iter()
        .filter(|variant| in_atlas.contains(variant))
        .collect();
    assert!(!shown.is_empty(), "the layer's image is on screen");
    decide(window, Decision::Composite);
    decide(window, Decision::Composite);
    let composited = window.update(|window, _| {
        window
            .layout_engine
            .as_ref()
            .unwrap()
            .retention
            .stats
            .layer_frames_composited
    });
    assert!(composited >= 2, "the layer was composited, {composited}");

    std::thread::sleep(crate::fast::image_scaling::IDLE + std::time::Duration::from_millis(200));
    // Another window paints an image, which is when idle variants are looked
    // for, while this one only composites the layer holding its own.
    for _ in 0..5 {
        window.update(|_, cx| {
            cx.update_window(other.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .ok();
        });
        window.run_until_parked();
    }
    decide(window, Decision::Composite);

    let still = variants_in_atlas(window);
    for variant in &shown {
        assert!(
            still.contains(variant),
            "the variant {variant:?} was released while a layer holds content that shows it"
        );
    }
    std::fs::remove_file(photo_path).ok();
    std::fs::remove_file(other_path).ok();
}

fn encoded_png_rgb(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([((x / 8) % 256) as u8, ((y / 8) % 256) as u8, 96])
    });
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

struct ResizablePhoto {
    source: ImageSource,
    width: f32,
    height: f32,
    visible: bool,
}

impl Render for ResizablePhoto {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if !self.visible {
            return div().size_full();
        }
        div().size_full().child(
            img(self.source.clone())
                .w(px(self.width))
                .h(px(self.height)),
        )
    }
}

#[gpui::test]
fn oversized_3072x1920_image_from_bytes_uses_display_variant_and_upgrades_on_zoom(
    cx: &mut TestAppContext,
) {
    let encoded = encoded_png_rgb(3072, 1920);
    assert!(
        encoded.len() < 1024 * 1024,
        "compressed 3072x1920 PNG fixture should stay small, got {} B",
        encoded.len()
    );
    let image = std::sync::Arc::new(crate::Image::from_bytes(
        crate::ImageFormat::Png,
        encoded.clone(),
    ));
    let source = ImageSource::Image(image.clone());
    let (view, window) = cx.add_window_view({
        let source = source.clone();
        move |_, _| ResizablePhoto {
            source,
            width: 434.,
            height: 220.,
            visible: true,
        }
    });
    let scale = window.update(|window, _| window.scale_factor());
    settle(window);

    let loaded = window
        .update(|window, cx| source.get_data(None, window, cx))
        .expect("image should be loaded")
        .expect("image decode should succeed");
    assert_eq!(loaded.size(0), size(DevicePixels(3072), DevicePixels(1920)));
    assert!(
        loaded.memory_bytes() < 2 * 1024 * 1024,
        "3072x1920 Image::from_bytes retained {} B (expected < 2 MiB, not 22.5 MiB RGBA8)",
        loaded.memory_bytes()
    );
    assert_eq!(loaded.memory_bytes(), encoded.len());

    let small_tile = painted_tile(window).expect("variant should be painted at 434x220");
    // 3072x1920 fitted into 434x220 with ObjectFit::Contain is 352x220 logical px.
    let expected_small_w = (352.0 * scale).ceil() as i32;
    assert!(
        small_tile.size.width.0 >= expected_small_w
            && small_tile.size.width.0 < expected_small_w + 128,
        "small tile was {:?}, expected near {expected_small_w} wide (not 3072)",
        small_tile.size
    );

    // Zooming larger must cleanly upgrade sharpness to a larger variant.
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.width = 1200.;
            view.height = 750.;
            cx.notify();
        });
    });
    settle(window);

    let zoomed_tile = painted_tile(window).expect("zoomed variant should be painted");
    let expected_zoom_w = (1200.0 * scale).ceil() as i32;
    assert!(
        zoomed_tile.size.width.0 >= expected_zoom_w,
        "zoomed tile {:?} did not upgrade to >= {expected_zoom_w} wide",
        zoomed_tile.size
    );
    assert!(zoomed_tile.size.width.0 > small_tile.size.width.0);
}

#[gpui::test]
fn screenshot_1200x800_is_lazily_scaled_instead_of_eagerly_retained(cx: &mut TestAppContext) {
    let encoded = encoded_png_rgb(1200, 800);
    let resource = Resource::Embedded("screenshot-1200x800".into());
    let lazy = crate::fast::image_scaling::lazy_image(&encoded, None, &resource)
        .expect("1200x800 (960,000 px / 3.66 MiB RGBA8) screenshot must use lazy scaling");
    assert_eq!(lazy.size(0), size(DevicePixels(1200), DevicePixels(800)));
    assert_eq!(lazy.memory_bytes(), encoded.len());
    cx.update(|cx| cx.drop_image(lazy.clone(), None));
    assert!(
        crate::fast::image_scaling::variant_ids(&lazy).is_empty(),
        "dropping a lazy RenderImage via App::drop_image must clear its variants from the registry"
    );
}

#[gpui::test]
fn idle_trim_and_hide_evict_offscreen_variants_without_another_image_painting(
    cx: &mut TestAppContext,
) {
    let path = big_image_on_disk("idle-evict");
    let source = ImageSource::from(path.clone());
    let (view, window) = cx.add_window_view({
        let source = source.clone();
        move |_, _| ResizablePhoto {
            source,
            width: 200.,
            height: 150.,
            visible: true,
        }
    });
    settle(window);
    let shown = crate::fast::image_scaling::on_screen_ids();
    assert!(!shown.is_empty(), "variant must be on screen initially");
    assert!(!variants_in_atlas(window).is_empty());

    // Switch to a text-only view (no image paints anymore).
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.visible = false;
            cx.notify();
        });
    });
    draw(window);

    // Simulating window hidden must evict offscreen variants even though no new image painted.
    window.simulate_visibility_change(crate::WindowVisibility::Hidden);
    window.run_until_parked();

    let remaining = variants_in_atlas(window);
    for variant in &shown {
        assert!(
            !remaining.contains(variant),
            "offscreen variant {variant:?} remained in atlas after window hide"
        );
    }
    std::fs::remove_file(path).ok();
}
