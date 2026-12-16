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
const TRANSMISSION_AT_TD: f64 = 0.1;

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

#[derive(Debug, Clone)]
pub struct BlendPlan {
    pub width: u32,
    pub height: u32,
    pub layer_height: f64,
    /// Bottom to top; the first band is the solid base.
    pub bands: Vec<BlendBand>,
    /// Simulated colour (linear RGB) of a stack with `n` layers above the
    /// base, for every possible `n`.
    pub ramp: Vec<[f64; 3]>,
    /// Layers above the base for every pixel; `None` outside the sign.
    pub heights: Vec<Option<u16>>,
}

/// A run of identical layers of one filament.
#[derive(Debug, Clone)]
pub struct Slab {
    /// Index into `BlendPlan::bands`.
    pub band: usize,
    pub z0: f64,
    pub z1: f64,
    /// Contours in image coordinates, as the tracer emits them.
    pub contours: Vec<Contour>,
}

/// Guesses a transmission distance from the colour alone. Dark pigments block
/// light within a fraction of a millimetre while white and pastel filaments
/// need several, but real spools vary a lot; measured values belong in the
/// palette.
pub fn estimate_transmission_distance(color: Rgb) -> f64 {
    0.3 + 5.0 * color.luminance().powi(2)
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

/// Simulated colour of the stack for every possible number of layers above
/// the base.
///
/// Front light: each filament is a partly opaque coat over what is below it,
/// starting from a white wall behind the base. Back light: white light
/// passes through every filament, each dimming it and tinting it with its
/// hue.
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
                if thickness <= 0.0 {
                    continue;
                }
                let color = linear(band.filament.color);
                let a = opacity(thickness, band.filament.transmission_distance);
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
            seen
        })
        .collect()
}

/// The artwork's colours in linear RGB, smoothed so that single-pixel noise
/// does not turn into unprintable specks in every layer.
fn smoothed_colors(image: &PreparedImage, sigma_px: f64) -> Vec<[f64; 3]> {
    let lut: Vec<f64> = (0..=255u8).map(srgb_to_linear).collect();
    let pick = |p: &Rgba<u8>| [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]];
    if sigma_px < 0.3 {
        return image.rgba.pixels().map(pick).collect();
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
                return [0.0; 3];
            }
            let unmask = 255.0 / f64::from(p[3]);
            let channel = |v: u8| lut[(f64::from(v) * unmask).round().min(255.0) as usize];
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
            let given = listed.or(config.transmission_distance);
            Filament {
                color,
                transmission_distance: given
                    .unwrap_or_else(|| estimate_transmission_distance(color)),
                estimated: given.is_none(),
            }
        })
        .collect();
    let bands = plan_bands(&filaments, config)?;
    let ramp = simulate_ramp(&bands, config.layer_height, config.lighting);
    let ramp_lab: Vec<[f64; 3]> = ramp.iter().copied().map(linear_to_oklab).collect();
    let sigma_px = config.blend_smoothing / mm_per_pixel(image, config);
    let colors = smoothed_colors(image, sigma_px);
    let heights = image
        .pixels
        .iter()
        .zip(&colors)
        .map(|(pixel, color)| {
            pixel.map(|_| {
                let lab = linear_to_oklab(*color);
                let mut best = 0;
                let mut best_distance = f64::INFINITY;
                for (n, candidate) in ramp_lab.iter().enumerate() {
                    let distance = (0..3).map(|i| (lab[i] - candidate[i]).powi(2)).sum::<f64>();
                    if distance < best_distance {
                        best_distance = distance;
                        best = n;
                    }
                }
                best as u16
            })
        })
        .collect();
    Ok(BlendPlan {
        width: image.width,
        height: image.height,
        layer_height: config.layer_height,
        bands,
        ramp,
        heights,
    })
}

/// Traces every layer above the base. A layer covers the pixels whose stack
/// reaches it, so layers only ever shrink going up; consecutive layers of one
/// filament that cover the same pixels become a single taller slab.
///
/// `tolerance` (pixels) straightens the pixel staircase, and loops smaller
/// than `min_area` (square pixels) are dropped as unprintable.
pub fn trace_slabs(plan: &BlendPlan, tolerance: f64, min_area: f64) -> Vec<Slab> {
    let total: usize = plan.bands.iter().map(|b| b.layers).sum();
    // reach[i]: number of pixels whose stack includes layer i.
    let mut reach = vec![0usize; total + 1];
    for n in plan.heights.iter().flatten() {
        reach[usize::from(*n)] += 1;
    }
    for i in (0..total).rev() {
        reach[i] += reach[i + 1];
    }
    reach.remove(0);
    let base = plan.bands[0].z1;
    let mut slabs = Vec::new();
    let mut level = 0;
    for (band_index, band) in plan.bands.iter().enumerate().skip(1) {
        let band_end = level + band.layers;
        while level < band_end && reach[level] > 0 {
            let mut next = level + 1;
            while next < band_end && reach[next] == reach[level] {
                next += 1;
            }
            let mut contours = trace_mask(
                plan.width,
                plan.height,
                |x, y| {
                    plan.heights[(y * plan.width + x) as usize]
                        .is_some_and(|n| usize::from(n) > level)
                },
                tolerance,
            );
            contours.retain(|c| signed_area(c).abs() >= min_area);
            if !contours.is_empty() {
                slabs.push(Slab {
                    band: band_index,
                    z0: base + level as f64 * plan.layer_height,
                    z1: base + next as f64 * plan.layer_height,
                    contours,
                });
            }
            level = next;
        }
        level = band_end;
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
        .ramp
        .iter()
        .map(|c| {
            Rgba([
                linear_to_srgb(c[0]),
                linear_to_srgb(c[1]),
                linear_to_srgb(c[2]),
                255,
            ])
        })
        .collect();
    let mut image = ImageBuffer::new(plan.width, plan.height);
    for (pixel, height) in image.pixels_mut().zip(&plan.heights) {
        if let Some(n) = height {
            *pixel = colors[usize::from(*n)];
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
    fn bands_use_transmission_distance_and_fit_the_thickness() {
        let filament = |color, td| Filament {
            color,
            transmission_distance: td,
            estimated: false,
        };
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
        // An opaque black base, then white that hides 90% of it after one
        // transmission distance.
        assert!(ramp[0][0] < 0.002);
        assert!((ramp[10][0] - 0.9).abs() < 0.002);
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
        let heights: Vec<u16> = plan.heights.iter().flatten().copied().collect();
        assert_eq!(heights.len(), 64);
        assert_eq!(plan.heights[64], None);
        assert_eq!(heights[0], 0);
        assert_eq!(usize::from(heights[63]), plan.bands[1].layers);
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
        let heights: Vec<u16> = plan.heights.iter().flatten().copied().collect();
        assert!(heights[0] > heights[63]);
    }

    #[test]
    fn identical_layers_merge_into_one_slab() {
        // Left half stays at the base, right half reaches the top layer.
        let plan = BlendPlan {
            width: 4,
            height: 2,
            layer_height: 0.1,
            bands: vec![
                BlendBand {
                    filament: Filament {
                        color: BLACK,
                        transmission_distance: 0.3,
                        estimated: false,
                    },
                    z0: 0.0,
                    z1: 0.6,
                    layers: 0,
                },
                BlendBand {
                    filament: Filament {
                        color: Rgb(0, 128, 0),
                        transmission_distance: 1.0,
                        estimated: false,
                    },
                    z0: 0.6,
                    z1: 0.8,
                    layers: 2,
                },
                BlendBand {
                    filament: Filament {
                        color: WHITE,
                        transmission_distance: 1.0,
                        estimated: false,
                    },
                    z0: 0.8,
                    z1: 1.1,
                    layers: 3,
                },
            ],
            ramp: vec![[0.0; 3]; 6],
            heights: [0, 0, 5, 5, 0, 0, 5, 5].map(Some).to_vec(),
        };
        let slabs = trace_slabs(&plan, 0.0, 0.0);
        assert_eq!(slabs.len(), 2);
        assert_eq!(slabs[0].band, 1);
        assert!((slabs[0].z0 - 0.6).abs() < 1e-9 && (slabs[0].z1 - 0.8).abs() < 1e-9);
        assert_eq!(slabs[1].band, 2);
        assert!((slabs[1].z0 - 0.8).abs() < 1e-9 && (slabs[1].z1 - 1.1).abs() < 1e-9);
        assert_eq!(slabs[0].contours.len(), 1);
        assert!((signed_area(&slabs[0].contours[0]).abs() - 4.0).abs() < 1e-9);

        // Loops below the minimum area are dropped.
        assert!(trace_slabs(&plan, 0.0, 5.0).is_empty());
    }
}
