//! Blend mode: a layered relief in which a few translucent filaments mix
//! into many tones.
//!
//! The sign is a solid base in the first filament with thin layers of each
//! further filament printed on top, so every colour change happens at a layer
//! height. How many layers a pixel gets decides how much of the filaments
//! below still shows through, which is what turns a handful of filaments into
//! a continuous range of tones. The stack height of every pixel is chosen so
//! that the simulated colour of its stack is as close as possible to the
//! artwork.
//!
//! One stack can only run through its filaments in order, so it reproduces
//! the colours along one ramp. Accent filaments cover what lies off that
//! ramp: a pixel may end its stack early and finish with layers of an accent
//! instead, at the price of a filament change inside those layers.

use std::collections::HashMap;

use anyhow::{anyhow, Result};
use image::{ImageBuffer, Rgba, RgbaImage};

use crate::color::{linear_to_oklab, linear_to_srgb, srgb_to_linear, Rgb};
use crate::geometry::{signed_area, Contour};
use crate::preprocess::PreparedImage;
use crate::trace::trace_mask;
use crate::{BlendOrder, Config, Lighting};

/// Base thickness in mm when `--base-thickness` is not given and the relief
/// needs all the remaining room.
const DEFAULT_MIN_BASE: f64 = 0.6;
/// Share of the light a layer exactly one transmission distance thick lets
/// through.
const TRANSMISSION_AT_TD: f64 = 0.05;
/// An accent replaces the ramp at a pixel only when its squared colour error
/// is below this share of the ramp's. Without the margin, pixels the ramp
/// already matches well would scatter into accent specks.
const ACCENT_MARGIN: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filament {
    pub color: Rgb,
    /// Transmission distance in mm: the thickness at which the filament
    /// hides nearly everything behind it.
    pub transmission_distance: f64,
    /// True when the transmission distance was guessed from the colour.
    pub estimated: bool,
}

/// One filament's share of the printed stack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlendBand {
    pub filament: Filament,
    pub z0: f64,
    pub z1: f64,
    /// Layers above the base; zero for the base itself.
    pub layers: usize,
}

/// A filament printed on top of the stack wherever the artwork is closer to
/// it than to anything the ramp can produce.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accent {
    pub filament: Filament,
    /// Most layers of it a pixel can get: about one transmission distance.
    pub max_layers: usize,
}

/// What is printed above the base at one pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stack {
    /// Layers of the ramp filaments, bottom up.
    pub layers: usize,
    /// Index into `BlendPlan::accents` and the number of its layers on top.
    pub accent: Option<(usize, usize)>,
    /// Simulated colour in linear RGB.
    pub color: [f64; 3],
}

#[derive(Debug, Clone)]
pub struct BlendPlan {
    pub width: u32,
    pub height: u32,
    pub layer_height: f64,
    /// Bottom to top; the first band is the solid base.
    pub bands: Vec<BlendBand>,
    pub accents: Vec<Accent>,
    /// Every stack a pixel can get. The first entries are the plain ramp:
    /// `stacks[n]` has `n` ramp layers and no accent.
    pub stacks: Vec<Stack>,
    /// Index into `stacks` for every pixel; `None` outside the sign.
    pub pixels: Vec<Option<u32>>,
}

/// A run of identical layers of one filament.
#[derive(Debug, Clone)]
pub struct Slab {
    /// Which filament: an index into `BlendPlan::bands`, or past its end
    /// into `BlendPlan::accents`.
    pub part: usize,
    pub z0: f64,
    pub z1: f64,
    /// Contours in image coordinates, as the tracer emits them.
    pub contours: Vec<Contour>,
}

/// Guesses a transmission distance from the colour alone: dark and grey
/// filaments block light within a fraction of a millimetre, light and
/// saturated ones need several.
///
/// The coefficients are fitted to about fifty measured opaque filaments. The
/// guess lands within a factor of two of the measured value for roughly half
/// of them and within a factor of three for four in five, so it is a starting
/// point; measured values belong in the palette.
pub fn estimate_transmission_distance(color: Rgb) -> f64 {
    let channels = [color.0, color.1, color.2].map(|v| f64::from(v) / 255.0);
    let brightest = channels.iter().copied().fold(0.0, f64::max);
    let darkest = channels.iter().copied().fold(1.0, f64::min);
    0.15 + 4.0 * color.luminance().powi(2) + 4.0 * (brightest - darkest)
}

/// How much of what is behind a layer of thickness `t` the layer hides.
fn opacity(t: f64, transmission_distance: f64) -> f64 {
    1.0 - TRANSMISSION_AT_TD.powf(t / transmission_distance)
}

fn linear(color: Rgb) -> [f64; 3] {
    [
        srgb_to_linear(color.0),
        srgb_to_linear(color.1),
        srgb_to_linear(color.2),
    ]
}

/// Orders the palette bottom to top. Front light wants the darkest filament
/// as the base so lighter layers brighten it; back light wants the lightest
/// base so added layers darken it.
fn stack_order(palette: &[Rgb], order: BlendOrder, lighting: Lighting) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..palette.len()).collect();
    if order == BlendOrder::Auto {
        indices.sort_by(|&a, &b| {
            let by_luma = palette[a].luminance().total_cmp(&palette[b].luminance());
            match lighting {
                Lighting::Front => by_luma,
                Lighting::Back => by_luma.reverse(),
            }
            .then(a.cmp(&b))
        });
    }
    indices
}

/// Splits the available height into one band of whole layers per filament.
/// Every band above the base wants to be one transmission distance thick, the
/// point where its filament has taken over; when that does not fit, all bands
/// shrink in proportion.
fn plan_bands(filaments: &[Filament], config: &Config) -> Result<Vec<BlendBand>> {
    if filaments.len() < 2 {
        return Err(anyhow!(
            "blend mode needs at least two colours; pass --colors or --palette"
        ));
    }
    let h = config.layer_height;
    let min_base = config.base_thickness.unwrap_or(DEFAULT_MIN_BASE);
    let room_layers = ((config.thickness - min_base) / h + 1e-9).floor();
    let upper = &filaments[1..];
    if room_layers < upper.len() as f64 {
        return Err(anyhow!(
            "--thickness {} leaves no room above a {} mm base for {} filament band(s) of {} mm layers",
            config.thickness,
            min_base,
            upper.len(),
            h
        ));
    }
    let room_layers = room_layers as usize;
    let wanted: f64 = upper.iter().map(|f| f.transmission_distance).sum();
    let scale = (room_layers as f64 * h / wanted).min(1.0);
    let mut layers: Vec<usize> = upper
        .iter()
        .map(|f| ((f.transmission_distance * scale / h).round() as usize).max(1))
        .collect();
    while layers.iter().sum::<usize>() > room_layers {
        let thickest = (0..layers.len()).max_by_key(|&i| layers[i]).unwrap();
        layers[thickest] -= 1;
    }
    let relief = layers.iter().sum::<usize>() as f64 * h;
    let base = match config.base_thickness {
        Some(base) => base,
        // Keep the base a whole number of layers so every colour change
        // lands on a layer boundary.
        None => (((config.thickness - relief) / h + 1e-9).floor() * h).max(h),
    };
    let mut bands = vec![BlendBand {
        filament: filaments[0],
        z0: 0.0,
        z1: base,
        layers: 0,
    }];
    let mut level = 0;
    for (filament, count) in upper.iter().zip(layers) {
        bands.push(BlendBand {
            filament: *filament,
            z0: base + level as f64 * h,
            z1: base + (level + count) as f64 * h,
            layers: count,
        });
        level += count;
    }
    Ok(bands)
}

/// Adds `thickness` mm of `filament` to a stack that so far looks like
/// `seen`.
///
/// Front light: the filament is a partly opaque coat over what is below it.
/// Back light: the light passing through is dimmed and tinted with the
/// filament's hue.
fn coat(seen: &mut [f64; 3], filament: &Filament, thickness: f64, lighting: Lighting) {
    if thickness <= 0.0 {
        return;
    }
    let color = linear(filament.color);
    let a = opacity(thickness, filament.transmission_distance);
    match lighting {
        Lighting::Front => {
            for ch in 0..3 {
                seen[ch] += a * (color[ch] - seen[ch]);
            }
        }
        Lighting::Back => {
            let peak = color.iter().copied().fold(0.0, f64::max);
            for ch in 0..3 {
                let tint = if peak > 1e-6 { color[ch] / peak } else { 1.0 };
                seen[ch] *= (1.0 - a) * (1.0 - a + a * tint);
            }
        }
    }
}

/// Simulated colour of the ramp for every possible number of layers above
/// the base, starting from a white wall (front light) or a white light
/// source (back light) behind the base.
fn simulate_ramp(bands: &[BlendBand], layer_height: f64, lighting: Lighting) -> Vec<[f64; 3]> {
    let total: usize = bands.iter().map(|b| b.layers).sum();
    (0..=total)
        .map(|n| {
            let mut seen = [1.0_f64; 3];
            let mut remaining = n;
            for (i, band) in bands.iter().enumerate() {
                let thickness = if i == 0 {
                    band.z1 - band.z0
                } else {
                    let used = remaining.min(band.layers);
                    remaining -= used;
                    used as f64 * layer_height
                };
                coat(&mut seen, &band.filament, thickness, lighting);
            }
            seen
        })
        .collect()
}

/// Every stack a pixel may get: the ramp at each height, then each accent in
/// each thickness on top of each ramp height that leaves room for it.
fn candidate_stacks(
    bands: &[BlendBand],
    accents: &[Accent],
    layer_height: f64,
    lighting: Lighting,
) -> Vec<Stack> {
    let ramp = simulate_ramp(bands, layer_height, lighting);
    let total = ramp.len() - 1;
    let mut stacks: Vec<Stack> = ramp
        .iter()
        .enumerate()
        .map(|(layers, color)| Stack {
            layers,
            accent: None,
            color: *color,
        })
        .collect();
    for (index, accent) in accents.iter().enumerate() {
        for (layers, below) in ramp.iter().enumerate() {
            for count in 1..=accent.max_layers.min(total - layers) {
                let mut color = *below;
                coat(
                    &mut color,
                    &accent.filament,
                    count as f64 * layer_height,
                    lighting,
                );
                stacks.push(Stack {
                    layers,
                    accent: Some((index, count)),
                    color,
                });
            }
        }
    }
    stacks
}

/// The artwork's colours, smoothed so that single-pixel noise does not turn
/// into unprintable specks in every layer.
fn smoothed_colors(image: &PreparedImage, sigma_px: f64) -> Vec<[u8; 3]> {
    if sigma_px < 0.3 {
        return image.rgba.pixels().map(|p| [p[0], p[1], p[2]]).collect();
    }
    // Blur colour premultiplied by the sign mask so pixels outside the sign
    // do not bleed into its edge.
    let mut masked: RgbaImage = ImageBuffer::new(image.width, image.height);
    for (i, (src, dst)) in image.rgba.pixels().zip(masked.pixels_mut()).enumerate() {
        if image.pixels[i].is_some() {
            *dst = Rgba([src[0], src[1], src[2], 255]);
        }
    }
    let blurred = image::imageops::blur(&masked, sigma_px as f32);
    blurred
        .pixels()
        .map(|p| {
            if p[3] == 0 {
                return [0; 3];
            }
            let unmask = 255.0 / f64::from(p[3]);
            let channel = |v: u8| (f64::from(v) * unmask).round().min(255.0) as u8;
            [channel(p[0]), channel(p[1]), channel(p[2])]
        })
        .collect()
}

fn mm_per_pixel(image: &PreparedImage, config: &Config) -> f64 {
    config
        .width
        .map(|w| w / f64::from(image.width))
        .or_else(|| config.height.map(|h| h / f64::from(image.height)))
        .unwrap_or(1.0)
}

fn filament(color: Rgb, listed: Option<f64>, config: &Config) -> Filament {
    let given = listed.or(config.transmission_distance);
    Filament {
        color,
        transmission_distance: given.unwrap_or_else(|| estimate_transmission_distance(color)),
        estimated: given.is_none(),
    }
}

/// Index of the stack whose simulated colour is closest to `target`. An
/// accent stack has to beat the best plain ramp stack by `ACCENT_MARGIN`.
fn closest_stack(target: [f64; 3], stacks_lab: &[[f64; 3]], ramp_len: usize) -> u32 {
    let nearest = |range: std::ops::Range<usize>| {
        let mut best = (range.start, f64::INFINITY);
        for i in range {
            let distance = (0..3)
                .map(|ch| (target[ch] - stacks_lab[i][ch]).powi(2))
                .sum::<f64>();
            if distance < best.1 {
                best = (i, distance);
            }
        }
        best
    };
    let (ramp, ramp_distance) = nearest(0..ramp_len);
    let (accent, accent_distance) = nearest(ramp_len..stacks_lab.len());
    if accent_distance < ACCENT_MARGIN * ramp_distance {
        accent as u32
    } else {
        ramp as u32
    }
}

pub fn plan(image: &PreparedImage, config: &Config) -> Result<BlendPlan> {
    let order = stack_order(&image.palette, config.blend_order, config.lighting);
    let filaments: Vec<Filament> = order
        .into_iter()
        .map(|index| {
            let color = image.palette[index];
            // Per-entry values belong to the explicit palette as listed, which
            // can differ from the prepared palette (duplicates are dropped).
            let listed = config
                .palette
                .as_ref()
                .and_then(|listed| listed.iter().position(|c| *c == color))
                .and_then(|i| config.palette_transmission.get(i).copied().flatten());
            filament(color, listed, config)
        })
        .collect();
    let bands = plan_bands(&filaments, config)?;
    let total: usize = bands.iter().map(|b| b.layers).sum();
    let accents: Vec<Accent> = config
        .accents
        .iter()
        .map(|&(color, listed)| {
            let filament = filament(color, listed, config);
            let wanted = (filament.transmission_distance / config.layer_height).round() as usize;
            Accent {
                filament,
                max_layers: wanted.clamp(1, total),
            }
        })
        .collect();
    let stacks = candidate_stacks(&bands, &accents, config.layer_height, config.lighting);
    let stacks_lab: Vec<[f64; 3]> = stacks.iter().map(|s| linear_to_oklab(s.color)).collect();
    let sigma_px = config.blend_smoothing / mm_per_pixel(image, config);
    let colors = smoothed_colors(image, sigma_px);
    // Artwork repeats colours a lot, and with accents there are hundreds of
    // candidate stacks per pixel, so remember the answer per colour.
    let mut solved: HashMap<[u8; 3], u32> = HashMap::new();
    let pixels = image
        .pixels
        .iter()
        .zip(&colors)
        .map(|(pixel, color)| {
            pixel.map(|_| {
                *solved.entry(*color).or_insert_with(|| {
                    let target = linear_to_oklab(color.map(srgb_to_linear));
                    closest_stack(target, &stacks_lab, total + 1)
                })
            })
        })
        .collect();
    Ok(BlendPlan {
        width: image.width,
        height: image.height,
        layer_height: config.layer_height,
        bands,
        accents,
        stacks,
        pixels,
    })
}

/// Traces one layer: the pixels for which `covered` holds, as contours with
/// unprintably small loops removed.
fn trace_layer(
    plan: &BlendPlan,
    covered: impl Fn(&Stack) -> bool,
    tolerance: f64,
    min_area: f64,
) -> Vec<Contour> {
    let mut contours = trace_mask(
        plan.width,
        plan.height,
        |x, y| {
            plan.pixels[(y * plan.width + x) as usize]
                .is_some_and(|i| covered(&plan.stacks[i as usize]))
        },
        tolerance,
    );
    contours.retain(|c| signed_area(c).abs() >= min_area);
    contours
}

/// Traces every layer above the base.
///
/// A ramp layer covers the pixels whose stack reaches it, so ramp layers only
/// ever shrink going up. An accent layer covers the pixels whose accent spans
/// that height. Consecutive layers of one filament that cover the same pixels
/// become a single taller slab.
///
/// `tolerance` (pixels) straightens the pixel staircase, and loops smaller
/// than `min_area` (square pixels) are dropped as unprintable.
pub fn trace_slabs(plan: &BlendPlan, tolerance: f64, min_area: f64) -> Vec<Slab> {
    let total: usize = plan.bands.iter().map(|b| b.layers).sum();
    let used = || {
        plan.pixels
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.map(|s| (i, &plan.stacks[s as usize])))
    };
    let base = plan.bands[0].z1;
    let z = |level: usize| base + level as f64 * plan.layer_height;
    let mut slabs = Vec::new();

    // reach[i]: number of pixels whose ramp includes layer i. Layers are
    // nested, so equal counts mean equal layers.
    let mut reach = vec![0usize; total + 1];
    for (_, stack) in used() {
        reach[stack.layers] += 1;
    }
    for i in (0..total).rev() {
        reach[i] += reach[i + 1];
    }
    reach.remove(0);
    let mut level = 0;
    for (band_index, band) in plan.bands.iter().enumerate().skip(1) {
        let band_end = level + band.layers;
        while level < band_end && reach[level] > 0 {
            let mut next = level + 1;
            while next < band_end && reach[next] == reach[level] {
                next += 1;
            }
            let contours = trace_layer(plan, |s| s.layers > level, tolerance, min_area);
            if !contours.is_empty() {
                slabs.push(Slab {
                    part: band_index,
                    z0: z(level),
                    z1: z(next),
                    contours,
                });
            }
            level = next;
        }
        level = band_end;
    }

    for accent in 0..plan.accents.len() {
        // Accent layers are not nested, so identify each layer's pixel set by
        // its size and a sum of per-pixel hashes.
        let mut signature = vec![(0usize, 0u64); total];
        for (i, stack) in used() {
            if let Some((index, count)) = stack.accent {
                if index == accent {
                    let hash = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    for entry in &mut signature[stack.layers..stack.layers + count] {
                        entry.0 += 1;
                        entry.1 = entry.1.wrapping_add(hash);
                    }
                }
            }
        }
        let mut level = 0;
        while level < total {
            let mut next = level + 1;
            if signature[level].0 == 0 {
                level = next;
                continue;
            }
            while next < total && signature[next] == signature[level] {
                next += 1;
            }
            let contours = trace_layer(
                plan,
                |s| {
                    s.accent.is_some_and(|(index, count)| {
                        index == accent && s.layers <= level && level < s.layers + count
                    })
                },
                tolerance,
                min_area,
            );
            if !contours.is_empty() {
                slabs.push(Slab {
                    part: plan.bands.len() + accent,
                    z0: z(level),
                    z1: z(next),
                    contours,
                });
            }
            level = next;
        }
    }
    slabs
}

/// Traces the slabs with the tolerances that suit `config`.
pub fn trace_slabs_for_config(
    plan: &BlendPlan,
    image: &PreparedImage,
    config: &Config,
) -> Vec<Slab> {
    let mm = mm_per_pixel(image, config);
    // Without an explicit --simplify, flatten the one-pixel staircase: the
    // layers overlap instead of sharing edges, so nothing needs to line up.
    let tolerance = if config.simplify > 0.0 {
        config.simplify
    } else {
        1.0
    };
    // A 0.2 mm square is already below what a nozzle can place.
    let min_area = config.speckle_area.unwrap_or(0.04) / (mm * mm);
    trace_slabs(plan, tolerance, min_area)
}

/// Renders the simulated colour of every pixel's stack.
pub fn preview_image(plan: &BlendPlan) -> RgbaImage {
    let colors: Vec<Rgba<u8>> = plan
        .stacks
        .iter()
        .map(|stack| {
            let [r, g, b] = stack.color.map(linear_to_srgb);
            Rgba([r, g, b, 255])
        })
        .collect();
    let mut image = ImageBuffer::new(plan.width, plan.height);
    for (pixel, stack) in image.pixels_mut().zip(&plan.pixels) {
        if let Some(index) = stack {
            *pixel = colors[*index as usize];
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mode;

    const BLACK: Rgb = Rgb(0, 0, 0);
    const WHITE: Rgb = Rgb(255, 255, 255);

    fn gradient(palette: Vec<Rgb>) -> PreparedImage {
        // A horizontal black-to-white ramp, one pixel tall, with a
        // transparent pixel at the end.
        let width = 65;
        let mut rgba = RgbaImage::new(width, 1);
        let mut pixels = Vec::new();
        for x in 0..width {
            if x == width - 1 {
                pixels.push(None);
                continue;
            }
            let v = (x * 4).min(255) as u8;
            rgba.put_pixel(x, 0, Rgba([v, v, v, 255]));
            pixels.push(Some(BLACK));
        }
        PreparedImage {
            width,
            height: 1,
            pixels,
            rgba,
            palette,
        }
    }

    fn ramp_heights(plan: &BlendPlan) -> Vec<usize> {
        plan.pixels
            .iter()
            .flatten()
            .map(|i| plan.stacks[*i as usize].layers)
            .collect()
    }

    fn filament(color: Rgb, transmission_distance: f64) -> Filament {
        Filament {
            color,
            transmission_distance,
            estimated: false,
        }
    }

    fn config() -> Config {
        Config {
            width: Some(65.0),
            mode: Mode::Blend,
            upside_down: false,
            thickness: 2.0,
            blend_smoothing: 0.0,
            ..Config::default()
        }
    }

    #[test]
    fn estimated_transmission_distance_grows_with_lightness_and_saturation() {
        let estimate = estimate_transmission_distance;
        assert!((estimate(BLACK) - 0.15).abs() < 1e-9);
        assert!((estimate(WHITE) - 4.15).abs() < 1e-9);
        // Greys stay fairly opaque; a saturated colour of similar lightness
        // lets far more light through.
        let grey = estimate(Rgb(128, 128, 128));
        let orange = estimate(Rgb(254, 110, 49));
        assert!(grey > estimate(BLACK) && grey < estimate(WHITE));
        assert!(orange > 2.0 * grey);
    }

    #[test]
    fn bands_use_transmission_distance_and_fit_the_thickness() {
        let filaments = [
            filament(BLACK, 0.3),
            filament(Rgb(0, 128, 0), 0.4),
            filament(WHITE, 0.8),
        ];
        // Plenty of room: each band is one transmission distance thick and
        // the base takes the rest.
        let bands = plan_bands(&filaments, &config()).unwrap();
        assert_eq!(bands[1].layers, 5);
        assert_eq!(bands[2].layers, 10);
        assert!((bands[0].z1 - 0.8).abs() < 1e-9);
        assert!((bands[2].z1 - 2.0).abs() < 1e-9);

        // Not enough room: the bands shrink in proportion above the minimum
        // base.
        let tight = Config {
            thickness: 1.2,
            ..config()
        };
        let bands = plan_bands(&filaments, &tight).unwrap();
        assert_eq!((bands[1].layers, bands[2].layers), (2, 5));
        assert!((bands[0].z1 - 0.64).abs() < 1e-9);
        assert!(bands[2].z1 <= 1.2 + 1e-9);

        let too_thin = Config {
            thickness: 0.7,
            ..config()
        };
        assert!(plan_bands(&filaments, &too_thin).is_err());
    }

    #[test]
    fn front_lit_ramp_runs_from_the_base_colour_towards_the_top_filament() {
        let bands = [
            BlendBand {
                filament: Filament {
                    color: BLACK,
                    transmission_distance: 0.2,
                    estimated: false,
                },
                z0: 0.0,
                z1: 0.6,
                layers: 0,
            },
            BlendBand {
                filament: Filament {
                    color: WHITE,
                    transmission_distance: 0.8,
                    estimated: false,
                },
                z0: 0.6,
                z1: 1.4,
                layers: 10,
            },
        ];
        let ramp = simulate_ramp(&bands, 0.08, Lighting::Front);
        assert_eq!(ramp.len(), 11);
        // An opaque black base, then white that hides 95% of it after one
        // transmission distance.
        assert!(ramp[0][0] < 0.002);
        assert!((ramp[10][0] - 0.95).abs() < 0.002);
        assert!(ramp.windows(2).all(|w| w[1][0] > w[0][0]));

        // Back light only ever gets dimmer with more layers.
        let ramp = simulate_ramp(&bands, 0.08, Lighting::Back);
        assert!(ramp.windows(2).all(|w| w[1][0] < w[0][0]));
    }

    #[test]
    fn brighter_artwork_gets_taller_stacks() {
        let image = gradient(vec![WHITE, BLACK]);
        let plan = plan(&image, &config()).unwrap();
        // Auto order puts black at the bottom even though white is listed
        // first.
        assert_eq!(plan.bands[0].filament.color, BLACK);
        assert!(plan.bands[1].filament.estimated);
        let heights = ramp_heights(&plan);
        assert_eq!(heights.len(), 64);
        assert_eq!(plan.pixels[64], None);
        assert_eq!(heights[0], 0);
        assert_eq!(heights[63], plan.bands[1].layers);
        assert!(heights.windows(2).all(|w| w[1] >= w[0]));

        // The preview shows each pixel's simulated stack colour.
        let preview = preview_image(&plan);
        assert_eq!(preview.get_pixel(64, 0)[3], 0);
        assert!(preview.get_pixel(0, 0)[0] < preview.get_pixel(63, 0)[0]);
    }

    #[test]
    fn palette_order_and_listed_transmission_distances_are_honoured() {
        let image = gradient(vec![WHITE, BLACK]);
        let config = Config {
            palette: Some(vec![WHITE, BLACK]),
            palette_transmission: vec![Some(2.0), None],
            blend_order: BlendOrder::Palette,
            ..config()
        };
        let plan = plan(&image, &config).unwrap();
        assert_eq!(plan.bands[0].filament.color, WHITE);
        assert_eq!(plan.bands[0].filament.transmission_distance, 2.0);
        assert!(!plan.bands[0].filament.estimated);
        assert!(plan.bands[1].filament.estimated);
        // White base, black on top: darker artwork now gets the taller stack.
        let heights = ramp_heights(&plan);
        assert!(heights[0] > heights[63]);
    }

    /// A 4x2 plan with a 0.6 mm black base, two green and three white
    /// layers of 0.1 mm, and one stack per pixel.
    fn tiny_plan(accents: Vec<Accent>, pixel_stacks: [Stack; 8]) -> BlendPlan {
        let band = |color, z0, z1, layers| BlendBand {
            filament: filament(color, 1.0),
            z0,
            z1,
            layers,
        };
        BlendPlan {
            width: 4,
            height: 2,
            layer_height: 0.1,
            bands: vec![
                band(BLACK, 0.0, 0.6, 0),
                band(Rgb(0, 128, 0), 0.6, 0.8, 2),
                band(WHITE, 0.8, 1.1, 3),
            ],
            accents,
            stacks: pixel_stacks.to_vec(),
            pixels: (0..8).map(Some).collect(),
        }
    }

    fn stack(layers: usize, accent: Option<(usize, usize)>) -> Stack {
        Stack {
            layers,
            accent,
            color: [0.0; 3],
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn identical_layers_merge_into_one_slab() {
        // Left half stays at the base, right half reaches the top layer.
        let (low, high) = (stack(0, None), stack(5, None));
        let plan = tiny_plan(Vec::new(), [low, low, high, high, low, low, high, high]);
        let slabs = trace_slabs(&plan, 0.0, 0.0);
        assert_eq!(slabs.len(), 2);
        assert_eq!(slabs[0].part, 1);
        assert!(near(slabs[0].z0, 0.6) && near(slabs[0].z1, 0.8));
        assert_eq!(slabs[1].part, 2);
        assert!(near(slabs[1].z0, 0.8) && near(slabs[1].z1, 1.1));
        assert_eq!(slabs[0].contours.len(), 1);
        assert!(near(signed_area(&slabs[0].contours[0]).abs(), 4.0));

        // Loops below the minimum area are dropped.
        assert!(trace_slabs(&plan, 0.0, 5.0).is_empty());
    }

    #[test]
    fn accent_layers_sit_on_top_of_each_pixel_stack() {
        // Left column: two accent layers straight on the base. Second
        // column: one accent layer on two ramp layers. The rest is ramp.
        let accents = vec![Accent {
            filament: filament(Rgb(200, 30, 30), 0.2),
            max_layers: 2,
        }];
        let (a, b, c) = (
            stack(0, Some((0, 2))),
            stack(2, Some((0, 1))),
            stack(2, None),
        );
        let plan = tiny_plan(accents, [a, b, c, c, a, b, c, c]);
        let slabs = trace_slabs(&plan, 0.0, 0.0);
        let area =
            |slab: &Slab| -> f64 { slab.contours.iter().map(|c| signed_area(c).abs()).sum() };
        // Green covers the three columns that have ramp layers, once.
        let green: Vec<&Slab> = slabs.iter().filter(|s| s.part == 1).collect();
        assert_eq!(green.len(), 1);
        assert!(near(area(green[0]), 6.0));
        assert!(slabs.iter().all(|s| s.part != 2));
        // The accent: both layers of the left column merge into one slab,
        // and the second column's layer starts where its ramp ends.
        let accent: Vec<&Slab> = slabs.iter().filter(|s| s.part == 3).collect();
        assert_eq!(accent.len(), 2);
        assert!(near(accent[0].z0, 0.6) && near(accent[0].z1, 0.8));
        assert!(near(area(accent[0]), 2.0));
        assert!(near(accent[1].z0, 0.8) && near(accent[1].z1, 0.9));
        assert!(near(area(accent[1]), 2.0));
    }

    #[test]
    fn accents_take_only_the_colours_the_ramp_cannot_reach() {
        // A grey ramp with one saturated red pixel in the middle.
        let mut image = gradient(vec![WHITE, BLACK]);
        image.rgba.put_pixel(30, 0, Rgba([200, 20, 20, 255]));
        let red = Rgb(200, 20, 20);
        let config = Config {
            accents: vec![(red, Some(0.3))],
            ..config()
        };
        let plan = plan(&image, &config).unwrap();
        assert_eq!(plan.accents[0].max_layers, 4);
        let chosen = |x: usize| plan.stacks[plan.pixels[x].unwrap() as usize];
        for x in 0..64 {
            assert_eq!(chosen(x).accent.is_some(), x == 30, "pixel {x}");
        }
        // The red pixel shows red, and no stack outgrows the planned height.
        let [r, g, _] = chosen(30).color;
        assert!(r > 3.0 * g);
        let total: usize = plan.bands.iter().map(|b| b.layers).sum();
        assert!(plan
            .stacks
            .iter()
            .all(|s| s.layers + s.accent.map_or(0, |(_, count)| count) <= total));

        // Without the accent the same pixel falls back to the ramp.
        let plain = super::plan(&image, &self::config()).unwrap();
        assert!(plain.stacks[plain.pixels[30].unwrap() as usize]
            .accent
            .is_none());
    }
}
