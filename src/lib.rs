//! Bitmap to multipart printable sign conversion.
//!
//! The public pipeline deliberately keeps image preparation, tracing, mesh
//! generation, and packaging independent.  The default tracer is a shared
//! boundary pixel tracer.  A VTracer adapter can be enabled by downstream
//! applications with the `vtracer-backend` feature without changing the
//! printable geometry API.

pub mod blend;
pub mod calibrate;
pub mod color;
pub mod geometry;
pub mod mesh;
pub mod package;
pub mod preprocess;
pub mod svg;
pub mod trace;

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

pub use color::Rgb;
pub use geometry::{Contour, Point};
pub use mesh::{Mesh, Part, Triangle, Vertex};
pub use preprocess::{Filter, PreparedImage};
pub use trace::{Region, TraceMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    FullDepth,
    Backed,
    Blend,
}

/// Bottom-to-top order of the blend-mode filaments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendOrder {
    /// Ordered by luminance to suit the lighting: front light builds on the
    /// darkest filament, back light on the lightest.
    Auto,
    /// The order the colours are listed in `--palette`, base first.
    Palette,
}

/// How the finished blend-mode sign is lit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lighting {
    /// Ambient or front light reflecting off the layered filament.
    Front,
    /// A light source behind the sign shining through the whole stack.
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartsMode {
    Color,
    Region,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolePosition {
    Corners,
    CenterTop,
    CenterLeft,
    CenterRight,
    CenterBottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoleStyle {
    Round,
    Countersunk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountersinkSide {
    Front,
    Back,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub input: PathBuf,
    pub output: PathBuf,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub thickness: f64,
    pub colors: usize,
    pub palette: Option<Vec<Rgb>>,
    pub mode: Mode,
    pub upside_down: bool,
    pub face_depth: f64,
    /// Print layer height in mm for the blend-mode relief.
    pub layer_height: f64,
    /// Blend-mode base thickness in mm; `None` gives the base whatever the
    /// relief leaves of `thickness`.
    pub base_thickness: Option<f64>,
    pub blend_order: BlendOrder,
    pub lighting: Lighting,
    /// Blur radius (sigma, mm) applied to the artwork before blend mode
    /// picks stack heights.
    pub blend_smoothing: f64,
    /// Transmission distance in mm for filaments without their own; `None`
    /// estimates it from the colour.
    pub transmission_distance: Option<f64>,
    /// Per-palette-entry transmission distances from `--palette #RRGGBB:TD`.
    pub palette_transmission: Vec<Option<f64>>,
    /// Blend-mode accent filaments with their optional transmission
    /// distances: colours printed on top of the stack where the artwork is
    /// off the ramp the palette can produce.
    pub accents: Vec<(Rgb, Option<f64>)>,
    pub corner_radius: f64,
    pub chamfer: f64,
    pub hole_style: HoleStyle,
    pub countersink_diameter: Option<f64>,
    pub countersink_angle: f64,
    pub countersink_depth: f64,
    pub countersink_side: CountersinkSide,
    pub hole_diameter: f64,
    pub hole_inset: f64,
    pub holes: Vec<HolePosition>,
    pub backing_color: Option<Rgb>,
    pub upscale: u32,
    pub filter: Filter,
    pub trace_mode: TraceMode,
    pub simplify: f64,
    pub curve_tolerance: f64,
    pub speckle_area: Option<f64>,
    pub remove_background: Option<Rgb>,
    pub background_tolerance: u8,
    pub alpha_threshold: u8,
    pub trim: bool,
    pub parts: PartsMode,
    pub svg_out: Option<PathBuf>,
    pub preview_out: Option<PathBuf>,
    pub force: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output: PathBuf::new(),
            width: None,
            height: None,
            thickness: 3.0,
            colors: 2,
            palette: None,
            mode: Mode::Backed,
            upside_down: true,
            face_depth: 1.0,
            layer_height: 0.08,
            base_thickness: None,
            blend_order: BlendOrder::Auto,
            lighting: Lighting::Front,
            blend_smoothing: 0.15,
            transmission_distance: None,
            palette_transmission: Vec::new(),
            accents: Vec::new(),
            corner_radius: 0.0,
            chamfer: 0.0,
            hole_style: HoleStyle::Round,
            countersink_diameter: None,
            countersink_angle: 90.0,
            countersink_depth: 1.0,
            countersink_side: CountersinkSide::Front,
            hole_diameter: 5.0,
            hole_inset: 5.0,
            holes: Vec::new(),
            backing_color: None,
            upscale: 4,
            filter: Filter::Cubic,
            trace_mode: TraceMode::Spline,
            simplify: 0.0,
            curve_tolerance: 0.05,
            speckle_area: None,
            remove_background: None,
            background_tolerance: 20,
            alpha_threshold: 128,
            trim: false,
            parts: PartsMode::Color,
            svg_out: None,
            preview_out: None,
            force: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConversionReport {
    pub width: f64,
    pub height: f64,
    pub palette: Vec<Rgb>,
    pub parts: usize,
    pub triangles: usize,
    pub disconnected_pieces: usize,
    /// Blend mode: the filament stack bottom to top, and the layer height
    /// the model must be sliced at.
    pub blend_bands: Vec<blend::BlendBand>,
    pub blend_accents: Vec<blend::Accent>,
    pub blend_layer_height: f64,
}

#[derive(Debug, Clone)]
pub struct ConversionResult {
    pub parts: Vec<Part>,
    pub report: ConversionReport,
    pub prepared: PreparedImage,
    pub blend: Option<blend::BlendPlan>,
}

pub fn convert(config: &Config) -> Result<ConversionResult> {
    validate_config(config)?;
    let mut prepared = preprocess::load_and_prepare(config).context("preparing input artwork")?;
    let blend = (config.mode == Mode::Blend)
        .then(|| blend::plan(&prepared, config).context("planning the blend stack"))
        .transpose()?;
    let traced = trace::trace(&mut prepared, config, blend.as_ref())
        .context("tracing artwork boundaries")?;
    let parts = mesh::build_parts(&traced, config).context("building printable meshes")?;
    if parts.is_empty() {
        return Err(anyhow!(
            "artwork contains no printable regions after preprocessing"
        ));
    }
    mesh::validate_parts(&parts).context("validating printable geometry")?;
    let (width, height) = mesh::bounds(&parts);
    let triangles = parts.iter().map(|p| p.mesh.triangles.len()).sum();
    let report = ConversionReport {
        width,
        height,
        palette: traced.palette.clone(),
        parts: parts.len(),
        triangles,
        disconnected_pieces: traced.disconnected_pieces,
        blend_bands: blend.as_ref().map(|b| b.bands.clone()).unwrap_or_default(),
        blend_accents: blend
            .as_ref()
            .map(|b| b.accents.clone())
            .unwrap_or_default(),
        blend_layer_height: config.layer_height,
    };
    Ok(ConversionResult {
        parts,
        report,
        prepared,
        blend,
    })
}

pub fn convert_and_write(config: &Config) -> Result<ConversionReport> {
    if config.output.exists() && !config.force {
        return Err(anyhow!(
            "output {} already exists; pass --force to replace it",
            config.output.display()
        ));
    }
    let result = convert(config)?;
    let tmp_name = format!(
        ".{}.sign3mf.tmp",
        config
            .output
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("output")
    );
    let tmp_path = config.output.with_file_name(tmp_name);
    package::write_3mf(&tmp_path, &result.parts).context("writing temporary 3MF output")?;
    if config.output.exists() && config.force {
        std::fs::remove_file(&config.output).context("replacing existing 3MF output")?;
    }
    std::fs::rename(&tmp_path, &config.output).context("committing 3MF output")?;
    if let Some(path) = &config.svg_out {
        svg::write_svg(path, &result.parts).context("writing SVG output")?;
    }
    if let Some(path) = &config.preview_out {
        if let Some(plan) = &result.blend {
            ensure_parent(path)?;
            blend::preview_image(plan)
                .save(path)
                .with_context(|| format!("saving blend preview {}", path.display()))?;
        } else {
            preprocess::write_preview(path, &result.prepared, &result.parts)
                .context("writing preview")?;
        }
    }
    Ok(result.report)
}

/// Writes the transmission-distance calibration print and returns the
/// thickness in mm of the filament under test on each step.
pub fn write_calibration(
    path: &Path,
    wedge: &calibrate::WedgeConfig,
    force: bool,
) -> Result<Vec<f64>> {
    if path.exists() && !force {
        return Err(anyhow!(
            "output {} already exists; pass --force to replace it",
            path.display()
        ));
    }
    let wedge = calibrate::build_wedge(wedge).context("building the calibration print")?;
    mesh::validate_parts(&wedge.parts).context("validating printable geometry")?;
    package::write_3mf(path, &wedge.parts).context("writing 3MF output")?;
    Ok(wedge.steps)
}

fn validate_config(c: &Config) -> Result<()> {
    if c.input.as_os_str().is_empty() {
        return Err(anyhow!("--input is required"));
    }
    if c.output.as_os_str().is_empty() {
        return Err(anyhow!("--output is required"));
    }
    if c.width.is_some() == c.height.is_some() {
        return Err(anyhow!("provide exactly one of --width or --height"));
    }
    let requested = c.width.or(c.height).unwrap();
    if !requested.is_finite() || requested <= 0.0 {
        return Err(anyhow!("requested width/height must be positive"));
    }
    if !c.thickness.is_finite() || c.thickness <= 0.0 {
        return Err(anyhow!("--thickness must be positive"));
    }
    if c.colors == 0 {
        return Err(anyhow!("--colors must be at least 1"));
    }
    if let Some(p) = &c.palette {
        if p.is_empty() {
            return Err(anyhow!("--palette cannot be empty"));
        }
    }
    if c.mode == Mode::Backed
        && (!c.face_depth.is_finite() || c.face_depth <= 0.0 || c.face_depth >= c.thickness)
    {
        return Err(anyhow!(
            "--face-depth must be greater than zero and smaller than --thickness in backed mode"
        ));
    }
    if c.mode != Mode::Backed && c.backing_color.is_some() {
        return Err(anyhow!("--backing-color is only valid with --mode backed"));
    }
    if c.mode == Mode::Blend {
        if c.hole_style == HoleStyle::Countersunk {
            return Err(anyhow!(
                "countersunk holes are not supported in blend mode; use round holes"
            ));
        }
        if c.chamfer > 0.0 {
            return Err(anyhow!("--chamfer is not supported in blend mode"));
        }
        if c.upside_down {
            return Err(anyhow!(
                "blend mode prints base-down; use --orientation right-side-up"
            ));
        }
        if !c.layer_height.is_finite() || c.layer_height <= 0.0 {
            return Err(anyhow!("--layer-height must be positive"));
        }
        if c.base_thickness
            .is_some_and(|base| !base.is_finite() || base < c.layer_height || base >= c.thickness)
        {
            return Err(anyhow!(
                "--base-thickness must be at least one layer and smaller than --thickness"
            ));
        }
        if !c.blend_smoothing.is_finite() || c.blend_smoothing < 0.0 {
            return Err(anyhow!("--blend-smoothing must be non-negative"));
        }
        if c.blend_order == BlendOrder::Palette && c.palette.is_none() {
            return Err(anyhow!("--blend-order palette needs an explicit --palette"));
        }
    }
    if c.mode != Mode::Blend && !c.accents.is_empty() {
        return Err(anyhow!("--accent is only valid with --mode blend"));
    }
    if c.transmission_distance
        .is_some_and(|td| !td.is_finite() || td <= 0.0)
    {
        return Err(anyhow!("--transmission-distance must be positive"));
    }
    if !c.corner_radius.is_finite() || c.corner_radius < 0.0 {
        return Err(anyhow!("--corner-radius must be non-negative"));
    }
    if !c.chamfer.is_finite() || c.chamfer < 0.0 {
        return Err(anyhow!("--chamfer must be non-negative"));
    }
    if !c.countersink_angle.is_finite()
        || c.countersink_angle <= 0.0
        || c.countersink_angle >= 180.0
    {
        return Err(anyhow!(
            "--countersink-angle must be greater than 0 and smaller than 180 degrees"
        ));
    }
    if !c.countersink_depth.is_finite() || c.countersink_depth <= 0.0 {
        return Err(anyhow!("--countersink-depth must be positive"));
    }
    if let Some(diameter) = c.countersink_diameter {
        if !diameter.is_finite() || diameter <= c.hole_diameter {
            return Err(anyhow!(
                "--countersink-diameter must be greater than --hole-diameter"
            ));
        }
    }
    if c.chamfer * 2.0 >= c.thickness {
        return Err(anyhow!(
            "--chamfer must be smaller than half of the total sign thickness ({:.3} mm)",
            c.thickness
        ));
    }
    if c.hole_style == HoleStyle::Countersunk {
        let countersink_depth = c.countersink_diameter.map(|diameter| {
            (diameter - c.hole_diameter) / 2.0 / (c.countersink_angle.to_radians() / 2.0).tan()
        });
        let depth = countersink_depth.unwrap_or(c.countersink_depth);
        let selected_depth = match (c.mode, c.countersink_side) {
            (Mode::Backed, CountersinkSide::Back) => c.thickness - c.face_depth,
            (Mode::Backed, CountersinkSide::Front) => c.face_depth,
            (Mode::FullDepth, _) | (Mode::Blend, _) => c.thickness,
        };
        if !depth.is_finite() || depth <= 0.0 || depth > selected_depth + 1e-9 {
            return Err(anyhow!(
                "countersink depth {depth:.3} mm does not fit the selected {selected_depth:.3} mm layer; reduce --countersink-diameter/--countersink-depth"
            ));
        }
    }
    if !c.hole_diameter.is_finite() || c.hole_diameter <= 0.0 {
        return Err(anyhow!("--hole-diameter must be positive"));
    }
    if !c.hole_inset.is_finite() || c.hole_inset <= c.hole_diameter / 2.0 {
        return Err(anyhow!(
            "--hole-inset must be greater than half of --hole-diameter"
        ));
    }
    if c.hole_style == HoleStyle::Countersunk && c.chamfer > 0.0 && !c.holes.is_empty() {
        let opening_radius = c.countersink_diameter.map_or(
            c.hole_diameter / 2.0
                + c.countersink_depth * (c.countersink_angle.to_radians() / 2.0).tan(),
            |diameter| diameter / 2.0,
        );
        let required_inset = c.chamfer + opening_radius;
        if c.hole_inset <= required_inset {
            return Err(anyhow!(
                "--hole-inset ({:.3} mm) must exceed --chamfer plus the countersink opening radius ({required_inset:.3} mm) to keep them separate",
                c.hole_inset
            ));
        }
    }
    if c.upscale == 0 {
        return Err(anyhow!("--upscale must be at least 1"));
    }
    if c.simplify < 0.0 || c.curve_tolerance <= 0.0 {
        return Err(anyhow!("geometry tolerances must be non-negative"));
    }
    if !c.input.exists() {
        return Err(anyhow!("input {} does not exist", c.input.display()));
    }
    Ok(())
}

pub fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backed_chamfer_limit_uses_total_sign_thickness() {
        let mut config = Config {
            input: PathBuf::from("."),
            output: PathBuf::from("test.3mf"),
            width: Some(100.0),
            chamfer: 1.2,
            ..Config::default()
        };
        assert!(validate_config(&config).is_ok());

        config.chamfer = 1.5;
        let error = validate_config(&config).unwrap_err().to_string();
        assert!(error.contains("half of the total sign thickness"));
    }

    #[test]
    fn countersink_defaults_front_and_requires_chamfer_clearance() {
        assert_eq!(Config::default().countersink_side, CountersinkSide::Front);
        let mut config = Config {
            input: PathBuf::from("."),
            output: PathBuf::from("test.3mf"),
            width: Some(100.0),
            hole_style: HoleStyle::Countersunk,
            holes: vec![HolePosition::CenterTop],
            chamfer: 0.2,
            ..Config::default()
        };
        assert!(validate_config(&config).is_ok());

        config.hole_inset = 3.6;
        let error = validate_config(&config).unwrap_err().to_string();
        assert!(error.contains("countersink opening radius"));
    }

    #[test]
    fn blend_mode_rules() {
        let blend = || Config {
            input: PathBuf::from("."),
            output: PathBuf::from("test.3mf"),
            width: Some(100.0),
            mode: Mode::Blend,
            upside_down: false,
            ..Config::default()
        };
        assert!(validate_config(&blend()).is_ok());
        let rejects = |config: Config, needle: &str| {
            let error = validate_config(&config).unwrap_err().to_string();
            assert!(error.contains(needle), "{error}");
        };
        rejects(
            Config {
                backing_color: Some(Rgb(255, 255, 255)),
                ..blend()
            },
            "--backing-color",
        );
        rejects(
            Config {
                hole_style: HoleStyle::Countersunk,
                holes: vec![HolePosition::CenterTop],
                ..blend()
            },
            "blend mode",
        );
        rejects(
            Config {
                chamfer: 0.2,
                ..blend()
            },
            "--chamfer",
        );
        rejects(
            Config {
                upside_down: true,
                ..blend()
            },
            "right-side-up",
        );
        rejects(
            Config {
                layer_height: 0.0,
                ..blend()
            },
            "--layer-height",
        );
        rejects(
            Config {
                base_thickness: Some(3.0),
                ..blend()
            },
            "--base-thickness",
        );
        rejects(
            Config {
                blend_order: BlendOrder::Palette,
                ..blend()
            },
            "--palette",
        );
        rejects(
            Config {
                transmission_distance: Some(0.0),
                ..blend()
            },
            "--transmission-distance",
        );
    }
}
