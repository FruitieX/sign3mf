use anyhow::{anyhow, Context, Result};
use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use sign3mf::{
    calibrate::WedgeConfig, color::parse_filament_library, color::parse_hex,
    color::parse_palette_entries, convert_and_write, write_calibration, BlendOrder, Config,
    CountersinkSide, Filter, HolePosition, HoleStyle, Lighting, Mode, PartsMode, TraceMode,
};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "sign3mf",
    version,
    about = "Convert bitmap artwork into a multipart printable 3MF sign",
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(long, required = true)]
    input: Option<PathBuf>,
    #[arg(long, required = true)]
    output: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "height",
        help = "Final sign width in millimetres (mm). Exactly one of --width or --height is required."
    )]
    width: Option<f64>,
    #[arg(
        long,
        conflicts_with = "width",
        help = "Final sign height in millimetres (mm). Exactly one of --width or --height is required."
    )]
    height: Option<f64>,
    #[arg(
        long,
        default_value_t = 3.0,
        help = "Total sign thickness in millimetres (mm)."
    )]
    thickness: f64,
    #[arg(long, help = "Maximum number of artwork colors. Default: 2.")]
    colors: Option<usize>,
    #[arg(
        long,
        help = "Explicit palette as comma-separated #RRGGBB entries or names from --filaments. For blend mode an entry may add its transmission distance in mm, e.g. '#101010:0.3,#F0F0F0:5'."
    )]
    palette: Option<String>,
    #[arg(
        long,
        help = "Filament library file with one 'name,#RRGGBB[,TD]' spool per line (TD = transmission distance in mm); lets --palette refer to spools by name."
    )]
    filaments: Option<PathBuf>,
    #[arg(
        long,
        help = "Blend mode: accent filaments, in the same syntax as --palette. An accent is printed on top of the stack wherever the artwork is closer to it than to anything the palette's dark-to-light ramp can produce, e.g. a red detail in green artwork."
    )]
    accent: Option<String>,
    #[arg(long, value_enum, default_value_t=ModeArg::Backed, help = "Geometry mode: backed uses a backing layer plus a colored face; full-depth extrudes each color through the full thickness; blend prints a layered relief where thin layers of a few translucent filaments mix into many tones.")]
    mode: ModeArg,
    #[arg(
        long,
        value_enum,
        help = "Print orientation: upside-down rotates 180° around Y, putting the colored face against the build plate. Default: upside-down, or right-side-up in blend mode, which has to print base-down."
    )]
    orientation: Option<OrientationArg>,
    #[arg(
        long,
        default_value_t = 1.0,
        help = "Colored face depth in millimetres (mm) for backed mode."
    )]
    face_depth: f64,
    #[arg(
        long,
        default_value_t = 0.08,
        help = "Blend mode: print layer height in mm. Slice the model at exactly this layer height, with a first layer that is a multiple of it."
    )]
    layer_height: f64,
    #[arg(
        long,
        help = "Blend mode: thickness of the solid base in mm. Default: whatever the relief leaves of --thickness, at least 0.6 mm."
    )]
    base_thickness: Option<f64>,
    #[arg(long, value_enum, default_value_t = LightingArg::Front, help = "Blend mode: how the sign will be lit. front (ambient or front light) builds on the darkest filament; back (a light behind the sign) builds on the lightest.")]
    lighting: LightingArg,
    #[arg(long, value_enum, default_value_t = BlendOrderArg::Auto, help = "Blend mode: filament order from the base up. auto orders by luminance to suit --lighting; palette uses the order of --palette, base first.")]
    blend_order: BlendOrderArg,
    #[arg(
        long,
        help = "Blend mode: transmission distance in mm (the thickness at which a filament hides what is behind it) for filaments that do not list their own. Default: estimated from each colour."
    )]
    transmission_distance: Option<f64>,
    #[arg(
        long,
        default_value_t = 0.15,
        help = "Blend mode: blur radius in mm applied to the artwork before stack heights are picked, so pixel noise does not become unprintable specks. 0 disables."
    )]
    blend_smoothing: f64,
    #[arg(
        long,
        default_value_t = 0.0,
        help = "Round the sign outline corners with this fillet radius in millimetres (mm)."
    )]
    corner_radius: f64,
    #[arg(
        long,
        default_value_t = 0.0,
        help = "Chamfer exposed exterior edges and corners by this distance in millimetres (mm); must be less than half the total sign thickness. In backed mode the backing/face interface stays flat."
    )]
    chamfer: f64,
    #[arg(
        long,
        value_enum,
        default_value_t = HoleStyleArg::Round,
        help = "Screw-hole shape: round is a cylindrical through-hole; countersunk adds a tapered seat on the selected side."
    )]
    hole_style: HoleStyleArg,
    #[arg(
        long,
        help = "Countersink opening diameter in millimetres (mm); defaults to the bore plus the configured countersink depth and angle."
    )]
    countersink_diameter: Option<f64>,
    #[arg(
        long,
        default_value_t = 90.0,
        help = "Included countersink angle in degrees."
    )]
    countersink_angle: f64,
    #[arg(
        long,
        default_value_t = 1.0,
        help = "Countersink depth in millimetres (mm) when --countersink-diameter is omitted."
    )]
    countersink_depth: f64,
    #[arg(
        long,
        value_enum,
        default_value_t = CountersinkSideArg::Front,
        help = "Countersink side: front is the artwork face (default); back is the backing face."
    )]
    countersink_side: CountersinkSideArg,
    #[arg(
        long,
        default_value_t = 5.0,
        help = "Round screw-hole diameter in millimetres (mm). Used with --hole."
    )]
    hole_diameter: f64,
    #[arg(
        long,
        default_value_t = 5.0,
        help = "Distance from the nearest sign edge to each hole centre in millimetres (mm)."
    )]
    hole_inset: f64,
    #[arg(
        long = "hole",
        value_enum,
        value_delimiter = ',',
        action = ArgAction::Append,
        help = "Add round through-holes at corners, center-top, center-left, center-right, or center-bottom. Repeat or comma-separate."
    )]
    holes: Vec<HoleArg>,
    #[arg(long)]
    backing_color: Option<String>,
    #[arg(
        long,
        default_value_t = 4,
        help = "Bitmap upscaling factor before tracing. Default: 4."
    )]
    upscale: u32,
    #[arg(long, value_enum, default_value_t=FilterArg::Cubic)]
    filter: FilterArg,
    #[arg(long, value_enum, default_value_t=TraceArg::Spline)]
    trace_mode: TraceArg,
    #[arg(
        long,
        default_value_t = 0.0,
        help = "Shared-boundary simplification tolerance in millimetres (mm)."
    )]
    simplify: f64,
    #[arg(
        long,
        default_value_t = 0.05,
        help = "Curve flattening tolerance in millimetres (mm)."
    )]
    curve_tolerance: f64,
    #[arg(
        long,
        help = "Remove color regions smaller than this area in square millimetres (mm²)."
    )]
    speckle_area: Option<f64>,
    #[arg(long)]
    remove_background: Option<String>,
    #[arg(long, default_value_t = 20)]
    background_tolerance: u8,
    #[arg(long, default_value_t = 128)]
    alpha_threshold: u8,
    #[arg(long)]
    trim: bool,
    #[arg(long, value_enum, default_value_t=PartsArg::Color)]
    parts: PartsArg,
    #[arg(long)]
    svg_out: Option<PathBuf>,
    #[arg(
        long,
        help = "Write a preview PNG of the processed artwork. In blend mode this is the simulated look of the printed stack under --lighting."
    )]
    preview_out: Option<PathBuf>,
    #[arg(long)]
    force: bool,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Write a calibration print for measuring a filament's transmission
    /// distance: a base that is dark on one side and light on the other
    /// under a staircase of the filament. The first step that hides the
    /// border between the two halves is one transmission distance thick.
    Calibrate {
        #[arg(long)]
        output: PathBuf,
        #[arg(
            long,
            default_value = "#808080",
            help = "Display colour of the filament under test."
        )]
        color: String,
        #[arg(
            long,
            default_value_t = 0.08,
            help = "Print layer height in mm; slice at exactly this height."
        )]
        layer_height: f64,
        #[arg(
            long,
            default_value_t = 6.0,
            help = "Thickness of the tallest step in mm. Lower it for dark, opaque filaments to get a quicker print with finer steps."
        )]
        max_thickness: f64,
        #[arg(
            long,
            default_value_t = 16,
            help = "Number of steps, spaced geometrically from one layer to --max-thickness."
        )]
        steps: usize,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ModeArg {
    FullDepth,
    Backed,
    Blend,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum LightingArg {
    Front,
    Back,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum BlendOrderArg {
    Auto,
    Palette,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum OrientationArg {
    UpsideDown,
    RightSideUp,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum HoleArg {
    Corners,
    CenterTop,
    CenterLeft,
    CenterRight,
    CenterBottom,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum HoleStyleArg {
    Round,
    Countersunk,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum CountersinkSideArg {
    Front,
    Back,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum FilterArg {
    Nearest,
    Cubic,
    Lanczos,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum TraceArg {
    Pixel,
    Polygon,
    Spline,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum PartsArg {
    Color,
    Region,
}

fn calibrate(command: Command) -> Result<()> {
    let Command::Calibrate {
        output,
        color,
        layer_height,
        max_thickness,
        steps,
        force,
    } = command;
    let wedge = WedgeConfig {
        color: parse_hex(&color)?,
        layer_height,
        max_thickness,
        steps,
        ..WedgeConfig::default()
    };
    let thicknesses = write_calibration(&output, &wedge, force)?;
    println!(
        "wrote {:.0} × {:.0} mm calibration print; slice at {} mm layers",
        (thicknesses.len() + 1) as f64 * wedge.step_width,
        wedge.depth,
        layer_height
    );
    println!(
        "parts: base_dark and base_light (any opaque dark and light filament), sample (the filament to measure)"
    );
    println!("the first step is bare base; every fifth step has a notch in its edge");
    for (i, thickness) in thicknesses.iter().enumerate() {
        println!("  step {:>2}: {:.2} mm", i + 1, thickness);
    }
    println!(
        "under the light the sign will hang in, find the first step that hides the border between the dark and light halves: its thickness is the transmission distance"
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = Args::parse();
    if let Some(command) = args.command.take() {
        return calibrate(command);
    }
    let (Some(input), Some(output)) = (args.input.take(), args.output.take()) else {
        return Err(anyhow!("--input and --output are required"));
    };
    if args.width.is_none() && args.height.is_none() {
        return Err(anyhow!("provide exactly one of --width or --height"));
    }
    if args.colors.is_some() && args.palette.is_some() {
        return Err(anyhow!("--palette conflicts with --colors"));
    }
    let library = match &args.filaments {
        Some(path) => parse_filament_library(
            &std::fs::read_to_string(path)
                .with_context(|| format!("reading filament library {}", path.display()))?,
        )
        .with_context(|| format!("parsing filament library {}", path.display()))?,
        None => Vec::new(),
    };
    let palette_entries = args
        .palette
        .as_deref()
        .map(|palette| parse_palette_entries(palette, &library))
        .transpose()?;
    let accents = args
        .accent
        .as_deref()
        .map(|accent| parse_palette_entries(accent, &library))
        .transpose()?
        .unwrap_or_default();
    let mode = match args.mode {
        ModeArg::FullDepth => Mode::FullDepth,
        ModeArg::Backed => Mode::Backed,
        ModeArg::Blend => Mode::Blend,
    };
    let config = Config {
        input,
        output,
        width: args.width,
        height: args.height,
        thickness: args.thickness,
        colors: args.colors.unwrap_or(2),
        palette: palette_entries
            .as_ref()
            .map(|entries| entries.iter().map(|(color, _)| *color).collect()),
        palette_transmission: palette_entries
            .as_ref()
            .map(|entries| entries.iter().map(|(_, td)| *td).collect())
            .unwrap_or_default(),
        mode,
        upside_down: match args.orientation {
            Some(orientation) => matches!(orientation, OrientationArg::UpsideDown),
            None => mode != Mode::Blend,
        },
        face_depth: args.face_depth,
        accents,
        layer_height: args.layer_height,
        base_thickness: args.base_thickness,
        blend_smoothing: args.blend_smoothing,
        lighting: match args.lighting {
            LightingArg::Front => Lighting::Front,
            LightingArg::Back => Lighting::Back,
        },
        blend_order: match args.blend_order {
            BlendOrderArg::Auto => BlendOrder::Auto,
            BlendOrderArg::Palette => BlendOrder::Palette,
        },
        transmission_distance: args.transmission_distance,
        corner_radius: args.corner_radius,
        chamfer: args.chamfer,
        hole_style: match args.hole_style {
            HoleStyleArg::Round => HoleStyle::Round,
            HoleStyleArg::Countersunk => HoleStyle::Countersunk,
        },
        countersink_diameter: args.countersink_diameter,
        countersink_angle: args.countersink_angle,
        countersink_depth: args.countersink_depth,
        countersink_side: match args.countersink_side {
            CountersinkSideArg::Front => CountersinkSide::Front,
            CountersinkSideArg::Back => CountersinkSide::Back,
        },
        hole_diameter: args.hole_diameter,
        hole_inset: args.hole_inset,
        holes: args
            .holes
            .into_iter()
            .map(|hole| match hole {
                HoleArg::Corners => HolePosition::Corners,
                HoleArg::CenterTop => HolePosition::CenterTop,
                HoleArg::CenterLeft => HolePosition::CenterLeft,
                HoleArg::CenterRight => HolePosition::CenterRight,
                HoleArg::CenterBottom => HolePosition::CenterBottom,
            })
            .collect(),
        backing_color: args.backing_color.as_deref().map(parse_hex).transpose()?,
        upscale: args.upscale,
        filter: match args.filter {
            FilterArg::Nearest => Filter::Nearest,
            FilterArg::Cubic => Filter::Cubic,
            FilterArg::Lanczos => Filter::Lanczos,
        },
        trace_mode: match args.trace_mode {
            TraceArg::Pixel => TraceMode::Pixel,
            TraceArg::Polygon => TraceMode::Polygon,
            TraceArg::Spline => TraceMode::Spline,
        },
        simplify: args.simplify,
        curve_tolerance: args.curve_tolerance,
        speckle_area: args.speckle_area,
        remove_background: args
            .remove_background
            .as_deref()
            .map(parse_hex)
            .transpose()?,
        background_tolerance: args.background_tolerance,
        alpha_threshold: args.alpha_threshold,
        trim: args.trim,
        parts: match args.parts {
            PartsArg::Color => PartsMode::Color,
            PartsArg::Region => PartsMode::Region,
        },
        svg_out: args.svg_out,
        preview_out: args.preview_out,
        force: args.force,
    };
    let report = convert_and_write(&config)?;
    println!(
        "wrote {:.2} × {:.2} mm; {} colors, {} parts, {} triangles; {} disconnected piece(s)",
        report.width,
        report.height,
        report.palette.len(),
        report.parts,
        report.triangles,
        report.disconnected_pieces
    );
    if !report.blend_bands.is_empty() {
        println!(
            "blend stack, bottom to top (slice at {} mm layers):",
            report.blend_layer_height
        );
        for (i, band) in report.blend_bands.iter().enumerate() {
            println!(
                "  {}. {}  {:.2}-{:.2} mm  {}  TD {:.2} mm{}",
                i + 1,
                band.filament.color,
                band.z0,
                band.z1,
                if i == 0 {
                    "base".to_string()
                } else {
                    format!("{} layers", band.layers)
                },
                band.filament.transmission_distance,
                if band.filament.estimated {
                    " (estimated from colour)"
                } else {
                    ""
                },
            );
        }
    }
    for (i, accent) in report.blend_accents.iter().enumerate() {
        println!(
            "  accent {}. {}  up to {} layers on top of the stack  TD {:.2} mm{}",
            i + 1,
            accent.filament.color,
            accent.max_layers,
            accent.filament.transmission_distance,
            if accent.filament.estimated {
                " (estimated from colour)"
            } else {
                ""
            },
        );
    }
    println!(
        "palette: {}",
        report
            .palette
            .iter()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}
