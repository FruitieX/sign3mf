# sign3mf

<p align="center">
  <img src="sign3mf-logo.svg" alt="sign3mf logo" width="220">
</p>

`sign3mf` converts prepared PNG, JPEG, WebP, BMP, or TIFF artwork into a flat,
multipart 3MF sign. The library and command line program use millimetres (mm)
for all physical dimensions. Transparent pixels are outside the sign; a requested
background colour is flood-filled from the image border, so enclosed artwork of
the same colour remains intact.

Build and run from this directory:

```text
cargo build --release
sign3mf --input warning.png --output warning.3mf --width 150
sign3mf --input warning.jpg --output warning.3mf --height 120 --mode backed --face-depth 1.0 --remove-background '#FFFFFF' --background-tolerance 20 --trim --upscale 4 --filter cubic --svg-out warning.svg
sign3mf --input plate.png --output plate.3mf --width 180 --hole corners --hole-diameter 5
sign3mf --input plate.png --output rounded.3mf --width 180 --corner-radius 4 --chamfer 0.25
sign3mf --input plate.png --output countersunk.3mf --width 180 --hole corners --hole-style countersunk
```

Exactly one of `--width` and `--height` is required; both are measured in mm.
The other dimension is derived from the processed artwork bounds. Defaults are
2 colors, 3 mm total thickness, backed mode with a 1 mm face, face-down
orientation (a 180° rotation around Y), and 4× upscaling. Use `--orientation
right-side-up` to keep the face on top of the build plate.
`--mode full-depth` gives every
colour the full requested thickness. `--mode backed` creates a separately
named backing from the visible artwork and puts each colour in the remaining
face depth in mm. `--parts color` groups
disconnected shells of one colour into one mesh; `--parts region` creates one
part per disconnected region.

Use `--corner-radius` to fillet the outside sign outline in the XY plane; it is
disabled at `0` and the value is a radius in mm. Use `--chamfer` to bevel the
outside perimeter edges and outline corners in 3D; it is also disabled at `0`
and the value is the bevel distance in mm. The value must be less than half of
the total sign thickness. In backed mode only the exposed bottom of the backing
and exposed top of the face are chamfered; the backing/face interface remains
flat and shared. Internal colour boundaries remain shared so chamfering does
not create gaps between separately assignable parts.

Use repeatable `--hole` values (`corners`, `center-top`, `center-left`,
`center-right`, or `center-bottom`) to add round through-holes. Values may also
be comma-separated. Hole centres default to 5 mm from the nearest edge and the
default hole diameter is 5 mm; customize them with `--hole-inset` and
`--hole-diameter`.

Set `--hole-style countersunk` to add a tapered screw seat while retaining the
through-bore. The countersink defaults to a 90 degree included angle and 1 mm
depth; use `--countersink-depth`, `--countersink-angle`, or an explicit
`--countersink-diameter` to customize it. `--countersink-side front` (the
default) opens on the artwork face; use `back` for the backing face.
Countersunk holes may be combined with `--chamfer`, but the hole inset must
leave room for both the countersink opening radius and the outer chamfer.

## Blend mode

`--mode blend` turns shaded artwork into a layered relief in which a few
translucent filaments mix into many tones. The sign is a solid base in the
first filament with thin layers of each further filament on top, so every
colour change happens at a layer height and needs no per-layer tool changes.
Where the artwork is closer to a lower filament the stack stays short and that
filament shows through; where it is closer to a higher one the stack grows.

```text
sign3mf --input art.png --output art.3mf --width 150 --mode blend --colors 4 --preview-out preview.png
sign3mf --input art.png --output art.3mf --width 150 --mode blend --palette '#0B1F0E:0.3,#2F6B2A:0.9,#A9C23F:2.5,#F4F1C9:4.5'
sign3mf --input art.png --output art.3mf --width 150 --mode blend --filaments shelf.csv --palette 'Jet Black,Forest,Lime,Ivory' --accent 'Signal Red'
sign3mf calibrate --output wedge.3mf --color '#2F6B2A'
```

- **Filaments.** `--palette` lists the filaments you have; without it,
  `--colors N` suggests N colours spread along the artwork's dark-to-light
  range. One stack can only run through its filaments in order, so colours off
  that ramp (a red detail in green artwork) come out as the nearest tone on it.
- **Accents.** `--accent` lists further filaments, in the same syntax as
  `--palette`, for exactly those colours. Wherever the artwork is clearly
  closer to an accent than to anything on the ramp, the stack ends early and
  finishes with up to one TD of the accent, thin over a dark stack for a dark
  shade and thick over a light one for a bright shade. The layers an accent
  shares with other filaments need a filament change each, so an accent costs
  print time roughly in proportion to how tall its regions are.
- **Order.** `--lighting front` (default, ambient or front light) builds on the
  darkest filament; `--lighting back` (a light behind the sign) builds on the
  lightest. `--blend-order palette` uses the order of `--palette` instead,
  base first.
- **Transmission distance (TD).** The thickness in mm at which a filament hides
  what is behind it; it decides how thick each filament's band is and what the
  stack looks like. Give it per filament as `#RRGGBB:TD`, or for all unlisted
  ones with `--transmission-distance`. Without either it is estimated from the
  colour (dark and grey filaments are the most opaque, light and saturated ones
  the least) and marked as estimated in the summary. Against measured
  filaments the estimate is within a factor of two about half the time and
  within a factor of three four times in five, so treat it as a starting
  point: use the value your filament vendor publishes or measure it with
  `sign3mf calibrate`.
- **Calibration print.** `sign3mf calibrate --output wedge.3mf` writes a strip
  whose base is dark along one edge and light along the other, under a
  staircase of the filament to measure. The command lists the thickness of
  every step; under the light the sign will hang in, the first step that hides
  the border between the two halves is one TD thick. The first step is bare
  base and every fifth has a notch in its edge. `--max-thickness` (default
  6 mm) sets the tallest step and `--steps` their number; for a dark filament
  `--max-thickness 1.5` prints faster and resolves finer.
- **Filament library.** `--filaments FILE` reads one `name,#RRGGBB[,TD]` spool
  per line (blank lines and `//` comments are skipped) so `--palette` can name
  spools instead of repeating their values.
- **Heights.** `--thickness` is the maximum total height. Each band above the
  base wants to be one TD thick and all bands shrink in proportion when that
  does not fit; the base takes what is left, at least 0.6 mm, or exactly
  `--base-thickness`. `--layer-height` (default 0.08 mm) is the step between
  tones.
- **Printing.** Slice at exactly `--layer-height`, with a first layer that is a
  multiple of it, face up (blend mode always uses `--orientation
  right-side-up`). The 3MF holds one part per filament and accent; the printed
  summary lists where each filament starts for printers that swap filament by
  hand.
- **Preview.** `--preview-out` writes the simulated look of the print: front
  light treats each filament as a coat that hides 95% of what is below it at
  one TD, over a white wall; back light dims and tints white light through the
  whole stack. It is a model, not a photograph.
- `--blend-smoothing` (mm, default 0.15) blurs the artwork before heights are
  picked so pixel noise does not become specks; loops smaller than
  `--speckle-area` (default 0.04 mm² here) are dropped. Round holes and
  `--corner-radius` work; chamfers and countersunk holes do not.


## Output

The 3MF contains one parent component object and a build item referencing it.
Each colour has a stable name such as `color_01_FFCC00` and a standard display
colour. It also includes `Metadata/model_settings.config`, which maps each
distinct colour to a sequential Bambu/Orca extruder slot and keeps same-colour
parts together. The actual filament loaded in each slot remains slicer
configuration and should be checked after import.

The default tracer is a shared-boundary pixel tracer so neighbouring regions
reuse identical coordinates. The optional `vtracer-backend` feature pins
VTracer `1.0.0-alpha.4` and exposes a cutout SVG adapter, while
`lib3mf-backend` keeps the pure Rust lib3mf parser available for round-trip
validation in embedding applications. The normal writer is deliberately
self-contained so the CLI has stable output across lib3mf API revisions.

Photograph detection, perspective correction, raised lettering, mounting-hole
inference, GUI controls, and automatic slicer filament setup are outside this
first version.
