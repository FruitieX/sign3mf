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
face depth in mm. `--mode blend` stacks one translucent slab per colour: each
slab prints its own colour region plus every region in front of it, so the
layered filament optically mixes the colours. `--lighting` says how the sign
will be lit and picks the stacking order: `front` (default, ambient or front
light) builds on the darkest colour as a full-size base at the back with
lighter slabs in front; `back` (light behind the sign) puts the darkest slab in
front. `--blend-order palette` instead stacks the `--palette` colours in the
order listed, first in front. Slab height comes from `--layer-thickness` in mm
and defaults to the total thickness divided by the number of colours; chamfers
and countersunk holes are not available in blend mode. In blend mode
`--preview-out` simulates the stack under `--lighting` instead of writing the
flat quantised artwork. The front-lit preview needs each filament's
transmission distance (the thickness in mm at which it hides what is behind
it): set a default with `--transmission-distance` (1.0 mm) and per colour with
`--palette '#000000:0.5,#FFFFFF:2.5'`. `--parts color` groups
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
