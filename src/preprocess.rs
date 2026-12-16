use std::collections::{HashMap, VecDeque};
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use image::ImageDecoder;
use image::{DynamicImage, ImageBuffer, ImageReader, Rgba, RgbaImage};

use crate::color::Rgb;
use crate::{Config, Mode};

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
    let tonal = (config.mode == Mode::Blend && config.palette.is_none())
        .then(|| tonal_palette(&rgba, config.alpha_threshold, config.colors));
    let (palette, pixels) = quantize(
        &rgba,
        config.alpha_threshold,
        tonal.as_deref().or(config.palette.as_deref()),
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

/// Picks up to `count` colours spread along the artwork's dark-to-light
/// range, each the average of the pixels around one luminance percentile.
/// Blend mode stacks its filaments along exactly such a ramp, so these are
/// the filament colours that can reproduce the most of the artwork.
fn tonal_palette(image: &RgbaImage, alpha: u8, count: usize) -> Vec<Rgb> {
    let mut samples = sample_opaque_pixels(image, alpha, 200_000);
    if samples.is_empty() {
        return Vec::new();
    }
    samples.sort_by(|a, b| a.luminance().total_cmp(&b.luminance()).then(a.cmp(b)));
    let n = samples.len();
    let mut palette: Vec<Rgb> = Vec::new();
    for k in 0..count {
        // Stay just inside the extremes so a few outlier pixels do not set
        // the darkest and lightest filament.
        let percentile = if count == 1 {
            0.5
        } else {
            0.02 + 0.96 * k as f64 / (count - 1) as f64
        };
        let centre = (percentile * (n - 1) as f64).round() as usize;
        let half = (n / 50).max(1);
        let window = &samples[centre.saturating_sub(half)..(centre + half + 1).min(n)];
        let mean = |pick: fn(&Rgb) -> u8| {
            (window.iter().map(|c| u64::from(pick(c))).sum::<u64>() as f64 / window.len() as f64)
                .round() as u8
        };
        let color = Rgb(mean(|c| c.0), mean(|c| c.1), mean(|c| c.2));
        if palette.iter().all(|chosen| chosen.distance(color) >= 24) {
            palette.push(color);
        }
    }
    palette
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

    #[test]
    fn tonal_palette_follows_the_dark_to_light_range() {
        // Dark green fading to pale yellow.
        let mut image = RgbaImage::new(200, 1);
        for x in 0..200u32 {
            let t = x as f64 / 199.0;
            let mix = |a: f64, b: f64| (a + (b - a) * t).round() as u8;
            image.put_pixel(
                x,
                0,
                Rgba([mix(10.0, 240.0), mix(40.0, 240.0), mix(10.0, 180.0), 255]),
            );
        }
        let palette = tonal_palette(&image, 128, 4);
        assert_eq!(palette.len(), 4);
        assert!(palette
            .windows(2)
            .all(|w| w[0].luminance() < w[1].luminance()));
        assert!(palette[0].distance(Rgb(10, 40, 10)) < 16);
        assert!(palette[3].distance(Rgb(240, 240, 180)) < 16);

        // Flat two-colour artwork yields just those two colours.
        let mut flat = RgbaImage::new(100, 1);
        for x in 0..100 {
            let v = if x < 50 { 0 } else { 255 };
            flat.put_pixel(x, 0, Rgba([v, v, v, 255]));
        }
        assert_eq!(
            tonal_palette(&flat, 128, 4),
            vec![Rgb(0, 0, 0), Rgb(255, 255, 255)]
        );
    }
}
