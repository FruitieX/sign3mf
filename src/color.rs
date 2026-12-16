use anyhow::{anyhow, Result};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn distance(self, other: Rgb) -> u8 {
        self.0
            .abs_diff(other.0)
            .max(self.1.abs_diff(other.1))
            .max(self.2.abs_diff(other.2))
    }
    /// Perceptual luma in [0, 1].
    pub fn luminance(self) -> f64 {
        (0.299 * self.0 as f64 + 0.587 * self.1 as f64 + 0.114 * self.2 as f64) / 255.0
    }
    pub fn hex(self) -> String {
        format!("{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
    pub fn html(self) -> String {
        format!("#{}", self.hex())
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.hex())
    }
}

pub fn parse_hex(s: &str) -> Result<Rgb> {
    let clean = s.trim().trim_start_matches('#');
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(anyhow!("invalid color '{s}'; expected #RRGGBB"));
    }
    let n = u32::from_str_radix(clean, 16).map_err(|_| anyhow!("invalid color '{s}'"))?;
    Ok(Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// A named spool from a filament library file.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryFilament {
    pub name: String,
    pub color: Rgb,
    pub transmission_distance: Option<f64>,
}

fn parse_transmission_distance(text: &str, context: &str) -> Result<f64> {
    let td: f64 = text
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid transmission distance in '{context}'; expected mm"))?;
    if !td.is_finite() || td <= 0.0 {
        return Err(anyhow!(
            "transmission distance in '{context}' must be positive"
        ));
    }
    Ok(td)
}

/// Parses a filament library: one `name,#RRGGBB[,TD]` spool per line, where
/// TD is the transmission distance in mm. Blank lines and lines starting
/// with `//` are skipped, as is a `name,...` header.
pub fn parse_filament_library(text: &str) -> Result<Vec<LibraryFilament>> {
    let mut filaments = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields[0].eq_ignore_ascii_case("name") {
            continue;
        }
        if !(2..=3).contains(&fields.len()) || fields[0].is_empty() {
            return Err(anyhow!(
                "invalid filament library line '{line}'; expected name,#RRGGBB[,TD]"
            ));
        }
        let transmission_distance = match fields.get(2) {
            Some(td) if !td.is_empty() => Some(parse_transmission_distance(td, line)?),
            _ => None,
        };
        filaments.push(LibraryFilament {
            name: fields[0].to_string(),
            color: parse_hex(fields[1])?,
            transmission_distance,
        });
    }
    Ok(filaments)
}

pub fn parse_palette(s: &str) -> Result<Vec<Rgb>> {
    Ok(parse_palette_entries(s, &[])?
        .into_iter()
        .map(|(color, _)| color)
        .collect())
}

/// Parses a comma-separated palette. Each entry is `#RRGGBB` or the name of
/// a spool in `library`, optionally followed by `:TD`, the filament's
/// transmission distance in mm (the thickness at which it hides what is
/// behind it). A listed TD overrides the library's.
pub fn parse_palette_entries(
    s: &str,
    library: &[LibraryFilament],
) -> Result<Vec<(Rgb, Option<f64>)>> {
    let entries: Result<Vec<_>> = s
        .split(',')
        .map(|entry| {
            let (name, listed) = match entry.split_once(':') {
                Some((name, td)) => (name, Some(parse_transmission_distance(td, entry)?)),
                None => (entry, None),
            };
            let name = name.trim();
            if let Some(spool) = library
                .iter()
                .find(|spool| spool.name.eq_ignore_ascii_case(name))
            {
                return Ok((spool.color, listed.or(spool.transmission_distance)));
            }
            let color = parse_hex(name).map_err(|error| {
                if library.is_empty() || name.starts_with('#') {
                    error
                } else {
                    anyhow!("'{name}' is neither #RRGGBB nor a name in the filament library")
                }
            })?;
            Ok((color, listed))
        })
        .collect();
    let entries = entries?;
    if entries.is_empty() {
        return Err(anyhow!("palette cannot be empty"));
    }
    Ok(entries)
}

pub fn srgb_to_linear(v: u8) -> f64 {
    let c = f64::from(v) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(v: f64) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let c = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round() as u8
}

/// Linear sRGB to Oklab, a colour space in which Euclidean distance tracks
/// how different two colours look.
pub fn linear_to_oklab(c: [f64; 3]) -> [f64; 3] {
    let l = (0.412_221_470_8 * c[0] + 0.536_332_536_3 * c[1] + 0.051_445_992_9 * c[2]).cbrt();
    let m = (0.211_903_498_2 * c[0] + 0.680_699_545_1 * c[1] + 0.107_396_956_6 * c[2]).cbrt();
    let s = (0.088_302_461_9 * c[0] + 0.281_718_837_6 * c[1] + 0.629_978_700_5 * c[2]).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_entries_accept_hex_names_and_transmission_distances() {
        let library = parse_filament_library(
            "name,hex,td\n// my shelf\n\nJet Black, #24292A, 0.3\nIvory,#F4F1C9\n",
        )
        .unwrap();
        assert_eq!(library.len(), 2);
        assert_eq!(library[0].transmission_distance, Some(0.3));
        assert_eq!(library[1].transmission_distance, None);

        let entries =
            parse_palette_entries("jet black,#2F6B2A:0.8,Ivory:4.5,#FFFFFF", &library).unwrap();
        assert_eq!(
            entries,
            vec![
                (Rgb(0x24, 0x29, 0x2A), Some(0.3)),
                (Rgb(0x2F, 0x6B, 0x2A), Some(0.8)),
                (Rgb(0xF4, 0xF1, 0xC9), Some(4.5)),
                (Rgb(255, 255, 255), None),
            ]
        );

        let unknown = parse_palette_entries("Olive", &library).unwrap_err();
        assert!(unknown.to_string().contains("filament library"));
        assert!(parse_palette_entries("#000000:0", &[]).is_err());
        assert!(parse_palette_entries("#000000:thick", &[]).is_err());
        assert!(parse_filament_library("Black").is_err());
        assert!(parse_filament_library("Black,#000000,-1").is_err());
    }

    #[test]
    fn srgb_round_trips_and_oklab_matches_reference_points() {
        for v in [0u8, 1, 17, 128, 254, 255] {
            assert_eq!(linear_to_srgb(srgb_to_linear(v)), v);
        }
        let white = linear_to_oklab([1.0, 1.0, 1.0]);
        assert!((white[0] - 1.0).abs() < 1e-3 && white[1].abs() < 1e-3 && white[2].abs() < 1e-3);
        // Pure sRGB red is roughly (0.628, 0.225, 0.126) in Oklab.
        let red = linear_to_oklab([1.0, 0.0, 0.0]);
        assert!((red[0] - 0.628).abs() < 2e-3);
        assert!((red[1] - 0.225).abs() < 2e-3);
        assert!((red[2] - 0.126).abs() < 2e-3);
    }
}
