use std::collections::{HashMap, VecDeque};
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use image::ImageDecoder;
use image::{DynamicImage, ImageBuffer, ImageReader, Rgba, RgbaImage};

use crate::color::Rgb;
use crate::{Config, Lighting};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Cubic,
    Lanczos,
}

#[derive(Debug, Clone)]
pub struct PreparedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Option<Rgb>>,
    pub rgba: RgbaImage,
    pub palette: Vec<Rgb>,
}

impl PreparedImage {
    pub fn at(&self, x: u32, y: u32) -> Option<Rgb> {
        self.pixels[(y * self.width + x) as usize]
    }
}

pub fn load_and_prepare(config: &Config) -> Result<PreparedImage> {
    let reader = ImageReader::open(&config.input)
        .with_context(|| format!("opening {}", config.input.display()))?
        .with_guessed_format()
        .context("detecting image format")?;
    let mut decoder = reader.into_decoder().context("creating image decoder")?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).context("decoding image")?;
    image.apply_orientation(orientation);
    let mut rgba = image.to_rgba8();
    if config.upscale > 1 {
        rgba = resize_premultiplied(&rgba, config.upscale, config.filter);
    }
    if let Some(bg) = config.remove_background {
        remove_background(&mut rgba, bg, config.background_tolerance);
    }

    let (w, h) = rgba.dimensions();
    let mut opaque = vec![false; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let a = rgba.get_pixel(x, y)[3];
            opaque[(y * w + x) as usize] = a > 0 && a >= config.alpha_threshold;
        }
    }
    if config.trim {
        if let Some((minx, miny, maxx, maxy)) = opaque_bounds(w, h, &opaque) {
            rgba = image::imageops::crop_imm(&rgba, minx, miny, maxx - minx + 1, maxy - miny + 1)
                .to_image();
        }
    }
    let (w, h) = rgba.dimensions();
    let (palette, pixels) = quantize(
        &rgba,
        config.alpha_threshold,
        config.palette.as_deref(),
        config.colors,
    );
    if pixels.iter().all(Option::is_none) {
        return Err(anyhow!(
            "artwork is empty after transparency/background processing"
        ));
    }
    Ok(PreparedImage {
        width: w,
        height: h,
        pixels,
        rgba,
        palette,
    })
}

fn resize_premultiplied(src: &RgbaImage, factor: u32, filter: Filter) -> RgbaImage {
    let mut premul = src.clone();
    for p in premul.pixels_mut() {
        let a = p[3] as f32 / 255.0;
        p[0] = (p[0] as f32 * a).round() as u8;
        p[1] = (p[1] as f32 * a).round() as u8;
        p[2] = (p[2] as f32 * a).round() as u8;
    }
    let kind = match filter {
        Filter::Nearest => image::imageops::FilterType::Nearest,
        Filter::Cubic => image::imageops::FilterType::CatmullRom,
        Filter::Lanczos => image::imageops::FilterType::Lanczos3,
    };
    let mut out =
        image::imageops::resize(&premul, src.width() * factor, src.height() * factor, kind);
    // Resize the premultiplied channels separately and then unpremultiply. This avoids
    // dark fringes when translucent pixels are interpolated over a transparent edge.
    for p in out.pixels_mut() {
        let a = p[3] as f32 / 255.0;
        if a > 0.001 {
            p[0] = (p[0] as f32 / a).round().clamp(0.0, 255.0) as u8;
            p[1] = (p[1] as f32 / a).round().clamp(0.0, 255.0) as u8;
            p[2] = (p[2] as f32 / a).round().clamp(0.0, 255.0) as u8;
        } else {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
        }
    }
    out
}

fn remove_background(image: &mut RgbaImage, bg: Rgb, tolerance: u8) {
    let (w, h) = image.dimensions();
    let mut seen = vec![false; (w * h) as usize];
    let mut q = VecDeque::new();
    for x in 0..w {
        q.push_back((x, 0));
        if h > 1 {
            q.push_back((x, h - 1));
        }
    }
    for y in 0..h {
        q.push_back((0, y));
        if w > 1 {
            q.push_back((w - 1, y));
        }
    }
    while let Some((x, y)) = q.pop_front() {
        let i = (y * w + x) as usize;
        if seen[i] {
            continue;
        }
        seen[i] = true;
        let p = image.get_pixel(x, y);
        let c = Rgb(p[0], p[1], p[2]);
        if p[3] == 0 || c.distance(bg) > tolerance {
            continue;
        }
        image.get_pixel_mut(x, y)[3] = 0;
        if x > 0 {
            q.push_back((x - 1, y));
        }
        if x + 1 < w {
            q.push_back((x + 1, y));
        }
        if y > 0 {
            q.push_back((x, y - 1));
        }
        if y + 1 < h {
            q.push_back((x, y + 1));
        }
    }
}

fn opaque_bounds(w: u32, h: u32, mask: &[bool]) -> Option<(u32, u32, u32, u32)> {
    let mut minx = w;
    let mut miny = h;
    let mut maxx = 0;
    let mut maxy = 0;
    let mut any = false;
    for y in 0..h {
        for x in 0..w {
            if mask[(y * w + x) as usize] {
                any = true;
                minx = minx.min(x);
                maxx = maxx.max(x);
                miny = miny.min(y);
                maxy = maxy.max(y);
            }
        }
    }
    if any {
        Some((minx, miny, maxx, maxy))
    } else {
        None
    }
}

fn quantize(
    image: &RgbaImage,
    alpha: u8,
    requested: Option<&[Rgb]>,
    max_colors: usize,
) -> (Vec<Rgb>, Vec<Option<Rgb>>) {
    let mut counts: HashMap<Rgb, usize> = HashMap::new();
    for p in image.pixels() {
        if p[3] > 0 && p[3] >= alpha {
            *counts.entry(Rgb(p[0], p[1], p[2])).or_default() += 1;
        }
    }
    let mut palette = if let Some(p) = requested {
        p.to_vec()
    } else {
        let mut v: Vec<_> = counts.iter().map(|(c, n)| (*c, *n)).collect();
        v.sort_by_key(|(color, count)| (std::cmp::Reverse(*count), *color));
        // JPEG/WebP artwork commonly has many compression shades around one
        // intended flat color. Spend the palette budget on distinct
        // representatives instead of those near-duplicates. The threshold is
        // intentionally a little wider than ordinary JPEG ringing so a flat
        // sign background stays one region.
        let total: usize = v.iter().map(|(_, count)| *count).sum();
        let significant_count = total / 20; // 5% of visible pixels
                                            // Watercolour and photo artwork spreads its colours across thousands of
                                            // gradient shades; then no single colour ever reaches the 5% gate and the
                                            // loop above stalls at two representatives. Detect that case up front so
                                            // median-cut can fill the remaining palette slots.
        let gradient_heavy = v
            .first()
            .is_none_or(|(_, count)| *count < significant_count);
        let mut selected = Vec::new();
        for (color, count) in &v {
            if selected.len() >= 2 && *count < significant_count {
                continue;
            }
            if selected
                .iter()
                .all(|chosen: &Rgb| chosen.distance(*color) >= 24)
            {
                selected.push(*color);
                if selected.len() == max_colors {
                    break;
                }
            }
        }
        if gradient_heavy && selected.len() < max_colors {
            let samples = sample_opaque_pixels(image, alpha, 200_000);
            let clusters = median_cut(&samples, max_colors.saturating_mul(3));
            for (color, _population) in clusters {
                if selected.len() >= max_colors {
                    break;
                }
                if selected
                    .iter()
                    .all(|chosen: &Rgb| chosen.distance(color) >= 24)
                {
                    selected.push(color);
                }
            }
        }
        selected
    };
    if palette.is_empty() {
        palette.push(Rgb(0, 0, 0));
    }
    let mut unique = Vec::with_capacity(palette.len());
    for color in palette {
        if !unique.contains(&color) {
            unique.push(color);
        }
    }
    let palette = unique;
    let pixels = image
        .pixels()
        .map(|p| {
            if p[3] == 0 || p[3] < alpha {
                None
            } else {
                let c = Rgb(p[0], p[1], p[2]);
                Some(
                    palette
                        .iter()
                        .min_by_key(|q| q.distance(c))
                        .copied()
                        .unwrap(),
                )
            }
        })
        .collect();
    (palette, pixels)
}

/// Evenly samples opaque pixels, keeping at most `limit` of them.
fn sample_opaque_pixels(image: &RgbaImage, alpha: u8, limit: usize) -> Vec<Rgb> {
    let total = (image.width() as usize) * (image.height() as usize);
    let stride = if total > limit {
        ((total as f64) / (limit as f64)).ceil() as usize
    } else {
        1
    };
    let mut samples = Vec::new();
    for (i, p) in image.pixels().enumerate() {
        if i % stride != 0 {
            continue;
        }
        if p[3] > 0 && p[3] >= alpha {
            samples.push(Rgb(p[0], p[1], p[2]));
        }
    }
    samples
}

/// Splits `samples` with median cut into at most `target` buckets, splitting
/// the widest (count × channel-spread) bucket at its median each round.
/// Returns bucket averages ordered by descending population.
fn median_cut(samples: &[Rgb], target: usize) -> Vec<(Rgb, usize)> {
    if samples.is_empty() || target < 2 {
        return Vec::new();
    }
    let mut buckets: Vec<Vec<Rgb>> = vec![samples.to_vec()];
    while buckets.len() < target {
        let mut best: Option<(usize, f64, usize)> = None;
        for (bi, bucket) in buckets.iter().enumerate() {
            if bucket.len() < 2 {
                continue;
            }
            let mut mins = [u8::MAX; 3];
            let mut maxs = [0u8; 3];
            for p in bucket {
                for ch in 0..3 {
                    let v = channel(*p, ch);
                    mins[ch] = mins[ch].min(v);
                    maxs[ch] = maxs[ch].max(v);
                }
            }
            let mut axis = 0;
            let mut spread = 0.0;
            for ch in 0..3 {
                let s = (maxs[ch] as i32 - mins[ch] as i32) as f64;
                if s > spread {
                    spread = s;
                    axis = ch;
                }
            }
            let score = bucket.len() as f64 * spread;
            if best.is_none_or(|(_, s, _)| score > s) {
                best = Some((bi, score, axis));
            }
        }
        let Some((bi, _, axis)) = best else { break };
        buckets[bi].sort_by_key(|p| channel(*p, axis));
        let mid = buckets[bi].len() / 2;
        let right = buckets[bi].split_off(mid);
        buckets.push(right);
    }
    let mut result: Vec<(Rgb, usize)> = buckets
        .iter()
        .map(|bucket| {
            let n = bucket.len();
            let r: u32 = bucket.iter().map(|p| p.0 as u32).sum();
            let g: u32 = bucket.iter().map(|p| p.1 as u32).sum();
            let b: u32 = bucket.iter().map(|p| p.2 as u32).sum();
            (
                Rgb(
                    (r / n as u32) as u8,
                    (g / n as u32) as u8,
                    (b / n as u32) as u8,
                ),
                n,
            )
        })
        .collect();
    result.sort_by_key(|(color, count)| (std::cmp::Reverse(*count), *color));
    result
}

fn channel(p: Rgb, i: usize) -> u8 {
    match i {
        0 => p.0,
        1 => p.1,
        _ => p.2,
    }
}

pub fn write_preview(
    path: &Path,
    prepared: &PreparedImage,
    _parts: &[crate::mesh::Part],
) -> Result<()> {
    let mut image = ImageBuffer::new(prepared.width, prepared.height);
    for y in 0..prepared.height {
        for x in 0..prepared.width {
            let p = match prepared.at(x, y) {
                Some(c) => Rgba([c.0, c.1, c.2, 255]),
                None => Rgba([255, 255, 255, 0]),
            };
            image.put_pixel(x, y, p);
        }
    }
    image
        .save(path)
        .with_context(|| format!("saving preview {}", path.display()))?;
    Ok(())
}

/// Renders what a viewer would see looking at the stacked blend-mode slabs.
///
/// Each pixel is covered by its own slab plus every slab behind it
/// (fill-down), so its colour comes from that whole stack:
///
/// - `Lighting::Front` (ambient or front light): each slab is treated as a
///   partly opaque layer whose opacity is its thickness divided by the
///   filament's transmission distance (the thickness at which it hides what
///   is behind it), composited back to front over a white wall.
/// - `Lighting::Back`: light from behind passes through every slab in the
///   stack, so their per-channel transmissivities multiply.
pub fn blend_preview_image(prepared: &PreparedImage, config: &Config) -> RgbaImage {
    let mut used: Vec<(Rgb, usize)> = Vec::new();
    let mut transmission: HashMap<Rgb, f64> = HashMap::new();
    for c in prepared.pixels.iter().flatten() {
        if !used.iter().any(|(u, _)| u == c) {
            let index = prepared.palette.iter().position(|q| q == c).unwrap_or(0);
            used.push((*c, index));
            let td = config
                .palette_transmission
                .get(index)
                .copied()
                .flatten()
                .unwrap_or(config.transmission_distance);
            transmission.insert(*c, td);
        }
    }
    let order: Vec<Rgb> = crate::blend_layer_order(&used, config.blend_order, config.lighting)
        .into_iter()
        .map(|i| used[i].0)
        .collect();
    let rank: HashMap<Rgb, usize> = order.iter().copied().zip(0..).collect();
    let slab = config
        .layer_thickness
        .unwrap_or(config.thickness / order.len().max(1) as f64);
    // seen[k] is the colour of a pixel whose frontmost slab has rank k, i.e.
    // the result of looking through slabs k..=last; seen[last + 1] is the
    // white wall (front light) or white light source (back light).
    let mut seen = vec![[1.0_f64; 3]; order.len() + 1];
    for k in (0..order.len()).rev() {
        let c = order[k];
        let filament = [c.0, c.1, c.2].map(|v| f64::from(v) / 255.0);
        let behind = seen[k + 1];
        let opacity = (slab / transmission[&c]).clamp(0.0, 1.0);
        seen[k] = std::array::from_fn(|ch| match config.lighting {
            Lighting::Front => opacity * filament[ch] + (1.0 - opacity) * behind[ch],
            Lighting::Back => filament[ch] * behind[ch],
        });
    }
    let mut image = ImageBuffer::new(prepared.width, prepared.height);
    for (i, slot) in prepared.pixels.iter().enumerate() {
        let Some(c) = slot else { continue };
        let Some(&k) = rank.get(c) else { continue };
        let [r, g, b] = seen[k].map(|v| (255.0 * v).round().clamp(0.0, 255.0) as u8);
        image.put_pixel(
            (i % prepared.width as usize) as u32,
            (i / prepared.width as usize) as u32,
            Rgba([r, g, b, 255]),
        );
    }
    image
}

pub fn write_blend_preview(path: &Path, prepared: &PreparedImage, config: &Config) -> Result<()> {
    let image = blend_preview_image(prepared, config);
    image
        .save(path)
        .with_context(|| format!("saving blend preview {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hsv_rgb(h: f64) -> Rgb {
        let c = 255.0;
        let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
        let (r, g, b) = match h as u32 / 60 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        Rgb(r.round() as u8, g.round() as u8, b.round() as u8)
    }

    #[test]
    fn flat_artwork_keeps_significant_palette_when_capped_higher() {
        let mut image = RgbaImage::new(100, 10);
        for y in 0..10 {
            for x in 0..100 {
                let rgba = if x < 50 {
                    Rgba([255, 255, 255, 255])
                } else {
                    Rgba([0, 0, 0, 255])
                };
                image.put_pixel(x, y, rgba);
            }
        }
        let (palette, pixels) = quantize(&image, 128, None, 4);
        assert_eq!(palette.len(), 2);
        assert!(palette.contains(&Rgb(255, 255, 255)));
        assert!(palette.contains(&Rgb(0, 0, 0)));
        assert!(pixels.iter().all(Option::is_some));
    }

    #[test]
    fn gradient_artwork_fills_palette_via_median_cut() {
        let mut image = RgbaImage::new(100, 30);
        let mut i = 0;
        for y in 0..30 {
            for x in 0..100 {
                let h = (i as f64) * 360.0 / 3000.0;
                let c = hsv_rgb(h);
                image.put_pixel(x, y, Rgba([c.0, c.1, c.2, 255]));
                i += 1;
            }
        }
        let (palette, _) = quantize(&image, 128, None, 4);
        assert_eq!(palette.len(), 4);
    }

    #[test]
    fn median_cut_averages_tight_clusters() {
        let mut samples = Vec::new();
        for _ in 0..100 {
            samples.push(Rgb(10, 10, 10));
        }
        for _ in 0..100 {
            samples.push(Rgb(200, 200, 200));
        }
        let clusters = median_cut(&samples, 2);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0], (Rgb(10, 10, 10), 100));
        assert_eq!(clusters[1], (Rgb(200, 200, 200), 100));
    }

    fn two_color_prepared(red: Rgb, yellow: Rgb) -> PreparedImage {
        PreparedImage {
            width: 3,
            height: 1,
            pixels: vec![Some(red), Some(yellow), None],
            rgba: ImageBuffer::from_pixel(3, 1, Rgba([0, 0, 0, 0])),
            palette: vec![red, yellow],
        }
    }

    #[test]
    fn back_lit_blend_preview_multiplies_covering_slabs() {
        let red = Rgb(200, 30, 30);
        let yellow = Rgb(250, 230, 60);
        let config = Config {
            mode: crate::Mode::Blend,
            lighting: Lighting::Back,
            ..Config::default()
        };
        let image = blend_preview_image(&two_color_prepared(red, yellow), &config);
        // Red is darker, so it ranks in front: the red pixel is covered by the
        // red and the yellow slab, the yellow pixel only by its own slab, and
        // transparent pixels stay transparent.
        assert_eq!(image.get_pixel(0, 0), &Rgba([196, 27, 7, 255]));
        assert_eq!(image.get_pixel(1, 0), &Rgba([250, 230, 60, 255]));
        assert_eq!(image.get_pixel(2, 0), &Rgba([0, 0, 0, 0]));
    }

    #[test]
    fn front_lit_blend_preview_mixes_by_transmission_distance() {
        let black = Rgb(0, 0, 0);
        let white = Rgb(255, 255, 255);
        // Two 0.5 mm slabs of filament that turns opaque at 1 mm: each slab
        // is half opaque. Front light stacks white in front of the black base.
        let mut config = Config {
            mode: crate::Mode::Blend,
            thickness: 1.0,
            transmission_distance: 1.0,
            ..Config::default()
        };
        let image = blend_preview_image(&two_color_prepared(black, white), &config);
        // The black base alone over the white wall reads as mid grey; white
        // in front of it lifts that to light grey.
        assert_eq!(image.get_pixel(0, 0), &Rgba([128, 128, 128, 255]));
        assert_eq!(image.get_pixel(1, 0), &Rgba([191, 191, 191, 255]));

        // Slabs at least as thick as the transmission distance hide
        // everything behind them, matching the flat quantised colours.
        config.transmission_distance = 0.4;
        let image = blend_preview_image(&two_color_prepared(black, white), &config);
        assert_eq!(image.get_pixel(0, 0), &Rgba([0, 0, 0, 255]));
        assert_eq!(image.get_pixel(1, 0), &Rgba([255, 255, 255, 255]));

        // A per-colour transmission distance overrides the default: an
        // opaque black base turns the white pixel mid grey.
        config.transmission_distance = 1.0;
        config.palette_transmission = vec![Some(0.5), None];
        let image = blend_preview_image(&two_color_prepared(black, white), &config);
        assert_eq!(image.get_pixel(0, 0), &Rgba([0, 0, 0, 255]));
        assert_eq!(image.get_pixel(1, 0), &Rgba([128, 128, 128, 255]));

        // Palette order puts the first listed colour (black) in front.
        config.palette_transmission.clear();
        config.blend_order = crate::BlendOrder::Palette;
        let image = blend_preview_image(&two_color_prepared(black, white), &config);
        assert_eq!(image.get_pixel(0, 0), &Rgba([128, 128, 128, 255]));
        assert_eq!(image.get_pixel(1, 0), &Rgba([255, 255, 255, 255]));
    }
}
