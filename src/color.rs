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
    /// Perceptual luma in [0, 1]; darker colors rank first when stacking
    /// translucent layers front-to-back.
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

pub fn parse_palette(s: &str) -> Result<Vec<Rgb>> {
    Ok(parse_palette_entries(s)?
        .into_iter()
        .map(|(color, _)| color)
        .collect())
}

/// Parses `#RRGGBB[:TD],...`, where the optional TD is the filament's
/// transmission distance in mm: the thickness at which it hides what is
/// behind it.
pub fn parse_palette_entries(s: &str) -> Result<Vec<(Rgb, Option<f64>)>> {
    let entries: Result<Vec<_>> = s
        .split(',')
        .map(|entry| {
            let (hex, td) = match entry.split_once(':') {
                Some((hex, td)) => {
                    let td: f64 = td.trim().parse().map_err(|_| {
                        anyhow!("invalid transmission distance in '{entry}'; expected #RRGGBB:mm")
                    })?;
                    if !td.is_finite() || td <= 0.0 {
                        return Err(anyhow!(
                            "transmission distance in '{entry}' must be positive"
                        ));
                    }
                    (hex, Some(td))
                }
                None => (entry, None),
            };
            Ok((parse_hex(hex)?, td))
        })
        .collect();
    let entries = entries?;
    if entries.is_empty() {
        return Err(anyhow!("palette cannot be empty"));
    }
    Ok(entries)
}
