//! A calibration print for measuring a filament's transmission distance.
//!
//! The print is a base that is dark along one long edge and light along the
//! other, with a staircase of the filament under test on top. Where the
//! staircase is thin the border between the two halves shows through; the
//! first step that hides it is one transmission distance thick.

use anyhow::{anyhow, Result};

use crate::color::Rgb;
use crate::geometry::{Contour, Point};
use crate::mesh::{append_mesh, extrude_groups, group_contours, subtract_holes, Mesh, Part};

pub const BASE_DARK: Rgb = Rgb(0x10, 0x10, 0x10);
pub const BASE_LIGHT: Rgb = Rgb(0xF5, 0xF5, 0xF5);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WedgeConfig {
    /// Display colour of the filament under test.
    pub color: Rgb,
    pub layer_height: f64,
    /// Thickness of the tallest step in mm.
    pub max_thickness: f64,
    pub steps: usize,
    /// Length of each step along the wedge in mm.
    pub step_width: f64,
    /// Size across the wedge in mm, shared by the two base halves.
    pub depth: f64,
    pub base_thickness: f64,
}

impl Default for WedgeConfig {
    fn default() -> Self {
        Self {
            color: Rgb(0x80, 0x80, 0x80),
            layer_height: 0.08,
            max_thickness: 6.0,
            steps: 16,
            step_width: 8.0,
            depth: 20.0,
            base_thickness: 0.8,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Wedge {
    pub parts: Vec<Part>,
    /// Thickness in mm of the filament under test on each step, thinnest
    /// first.
    pub steps: Vec<f64>,
}

/// Step thicknesses in whole layers, growing geometrically from one layer to
/// the maximum so that thin, opaque filaments and thick, translucent ones are
/// both resolved.
pub fn step_layers(config: &WedgeConfig) -> Result<Vec<usize>> {
    for (name, value) in [
        ("--layer-height", config.layer_height),
        ("--max-thickness", config.max_thickness),
        ("--step-width", config.step_width),
        ("--depth", config.depth),
        ("--base-thickness", config.base_thickness),
    ] {
        if !value.is_finite() || value <= 0.0 {
            return Err(anyhow!("{name} must be positive"));
        }
    }
    let top = (config.max_thickness / config.layer_height + 1e-9).floor() as usize;
    if config.steps < 2 || config.steps > top {
        return Err(anyhow!(
            "--steps must be between 2 and {top}, the number of layers in --max-thickness"
        ));
    }
    let mut layers: Vec<usize> = Vec::with_capacity(config.steps);
    for k in 0..config.steps {
        let ideal = (top as f64).powf(k as f64 / (config.steps - 1) as f64);
        // Every step is at least one layer taller than the one before and
        // leaves a layer for each step still to come.
        let lowest = layers.last().map_or(1, |previous| previous + 1);
        let highest = top - (config.steps - 1 - k);
        layers.push((ideal.round() as usize).clamp(lowest, highest));
    }
    Ok(layers)
}

fn rectangle(x0: f64, x1: f64, y0: f64, y1: f64) -> Contour {
    vec![
        Point::new(x0, y0),
        Point::new(x1, y0),
        Point::new(x1, y1),
        Point::new(x0, y1),
    ]
}

pub fn build_wedge(config: &WedgeConfig) -> Result<Wedge> {
    let layers = step_layers(config)?;
    let step = config.step_width;
    // One bare step at the thin end shows the base on its own.
    let length = (layers.len() + 1) as f64 * step;
    let half = config.depth / 2.0;
    // A notch in the front edge under every fifth step makes them countable.
    let notch = step.min(config.depth).min(8.0) / 4.0;
    let notches: Vec<Contour> = (5..=layers.len())
        .step_by(5)
        .map(|number| {
            let centre = (number as f64 + 0.5) * step;
            rectangle(centre - notch, centre + notch, -notch, notch)
        })
        .collect();
    let solid = |x0: f64, y0: f64, y1: f64, z0: f64, z1: f64| -> Result<Mesh> {
        let groups = subtract_holes(group_contours(&[rectangle(x0, length, y0, y1)]), &notches);
        extrude_groups(&groups, z0, z1)
    };
    let part = |name: String, color: Rgb, mesh: Mesh, index: usize| Part {
        name,
        color,
        mesh,
        is_backing: index < 2,
        region_index: index,
    };
    let base = config.base_thickness;
    let mut sample = Mesh::default();
    let mut below = 0;
    // Stack slabs that each start at their own step and run to the thick
    // end, so every slab is as many layers tall as its step adds.
    for (index, &count) in layers.iter().enumerate() {
        let x0 = (index + 1) as f64 * step;
        let z0 = base + below as f64 * config.layer_height;
        let z1 = base + count as f64 * config.layer_height;
        append_mesh(&mut sample, solid(x0, 0.0, config.depth, z0, z1)?);
        below = count;
    }
    let parts = vec![
        part(
            format!("base_dark_{}", BASE_DARK.hex()),
            BASE_DARK,
            solid(0.0, 0.0, half, 0.0, base)?,
            0,
        ),
        part(
            format!("base_light_{}", BASE_LIGHT.hex()),
            BASE_LIGHT,
            solid(0.0, half, config.depth, 0.0, base)?,
            1,
        ),
        part(
            format!("sample_{}", config.color.hex()),
            config.color,
            sample,
            2,
        ),
    ];
    Ok(Wedge {
        parts,
        steps: layers
            .iter()
            .map(|&count| count as f64 * config.layer_height)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::validate_parts;

    #[test]
    fn steps_grow_from_one_layer_to_the_maximum() {
        let layers = step_layers(&WedgeConfig::default()).unwrap();
        assert_eq!(layers.len(), 16);
        assert_eq!(layers[0], 1);
        assert_eq!(*layers.last().unwrap(), 75);
        assert!(layers.windows(2).all(|w| w[1] > w[0]));
        // Thin steps are close together, thick ones far apart.
        assert!(layers[1] - layers[0] < layers[15] - layers[14]);

        // As many steps as layers degenerates to one layer per step.
        let dense = WedgeConfig {
            max_thickness: 0.4,
            steps: 5,
            ..WedgeConfig::default()
        };
        assert_eq!(step_layers(&dense).unwrap(), vec![1, 2, 3, 4, 5]);
        assert!(step_layers(&WedgeConfig { steps: 6, ..dense }).is_err());
        assert!(step_layers(&WedgeConfig { steps: 1, ..dense }).is_err());
        assert!(step_layers(&WedgeConfig {
            layer_height: 0.0,
            ..dense
        })
        .is_err());
    }

    #[test]
    fn wedge_is_a_split_base_with_a_staircase_on_top() {
        let config = WedgeConfig {
            max_thickness: 0.8,
            steps: 6,
            ..WedgeConfig::default()
        };
        let wedge = build_wedge(&config).unwrap();
        validate_parts(&wedge.parts).unwrap();
        assert_eq!(wedge.parts.len(), 3);
        assert_eq!(wedge.steps.len(), 6);
        assert!((wedge.steps[0] - 0.08).abs() < 1e-9);
        assert!((wedge.steps[5] - 0.8).abs() < 1e-9);

        let extent = |part: &Part, pick: fn(&crate::mesh::Vertex) -> f64| {
            let values = part.mesh.vertices.iter().map(pick);
            (
                values.clone().fold(f64::INFINITY, f64::min),
                values.fold(f64::NEG_INFINITY, f64::max),
            )
        };
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // Seven step widths long: one bare, six with filament.
        let (x0, x1) = extent(&wedge.parts[0], |v| v.x);
        assert!(near(x0, 0.0) && near(x1, 56.0));
        let (dark_y0, dark_y1) = extent(&wedge.parts[0], |v| v.y);
        let (light_y0, light_y1) = extent(&wedge.parts[1], |v| v.y);
        assert!(near(dark_y0, 0.0) && near(dark_y1, 10.0));
        assert!(near(light_y0, 10.0) && near(light_y1, 20.0));
        // The sample starts after the bare step and sits on the base.
        let (x0, _) = extent(&wedge.parts[2], |v| v.x);
        let (z0, z1) = extent(&wedge.parts[2], |v| v.z);
        assert!(near(x0, 8.0) && near(z0, 0.8) && near(z1, 1.6));
    }
}
