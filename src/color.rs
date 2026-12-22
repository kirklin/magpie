//! CSS colors: reading them from text and writing them in every notation.

use gpui::{Hsla, Rgba};

/// sRGB, each channel from 0 to 1.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

impl From<Color> for Hsla {
    fn from(color: Color) -> Self {
        Rgba {
            r: color.red,
            g: color.green,
            b: color.blue,
            a: color.alpha,
        }
        .into()
    }
}

impl Color {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_end_matches(';').to_ascii_lowercase();
        if let Some(digits) = text.strip_prefix('#') {
            return Self::parse_hex(digits);
        }
        let (name, arguments) = text.strip_suffix(')')?.split_once('(')?;
        // Both the comma syntax and the newer one with spaces and a slash.
        let parts: Vec<&str> = arguments
            .split([',', '/', ' '])
            .filter(|part| !part.is_empty())
            .collect();
        let [first, second, third] = *parts.first_chunk::<3>()?;
        let alpha = match parts.get(3) {
            Some(alpha) => fraction(alpha, 1.)?,
            None => 1.,
        };
        if parts.len() > 4 {
            return None;
        }
        let color = match name.trim() {
            "rgb" | "rgba" => Self {
                red: fraction(first, 255.)?,
                green: fraction(second, 255.)?,
                blue: fraction(third, 255.)?,
                alpha,
            },
            "hsl" | "hsla" => from_hsl(
                angle(first)?,
                fraction(second, 100.)?,
                fraction(third, 100.)?,
                alpha,
            ),
            "hwb" => {
                let (white, black) = (fraction(second, 100.)?, fraction(third, 100.)?);
                let sum = (white + black).max(1.);
                let (white, black) = (white / sum, black / sum);
                let pure = from_hsl(angle(first)?, 1., 0.5, alpha);
                let mix = |channel: f32| channel * (1. - white - black) + white;
                Self {
                    red: mix(pure.red),
                    green: mix(pure.green),
                    blue: mix(pure.blue),
                    alpha,
                }
            }
            "oklch" => {
                let chroma = match second.strip_suffix('%') {
                    Some(percent) => percent.parse::<f32>().ok()? / 100. * 0.4,
                    None => second.parse().ok()?,
                };
                Self::from_oklch(fraction(first, 1.)?, chroma, angle(third)?, alpha)
            }
            _ => return None,
        };
        Some(color.clamped())
    }

    fn parse_hex(digits: &str) -> Option<Self> {
        if !digits.is_ascii() {
            return None;
        }
        let channel = |index: usize| -> Option<f32> {
            let value = if digits.len() <= 4 {
                u8::from_str_radix(&digits[index..=index], 16).ok()? * 0x11
            } else {
                u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).ok()?
            };
            Some(f32::from(value) / 255.)
        };
        let alpha = match digits.len() {
            3 | 6 => 1.,
            4 | 8 => channel(3)?,
            _ => return None,
        };
        Some(Self {
            red: channel(0)?,
            green: channel(1)?,
            blue: channel(2)?,
            alpha,
        })
    }

    pub fn from_oklch(lightness: f32, chroma: f32, hue: f32, alpha: f32) -> Self {
        let (sin, cos) = hue.to_radians().sin_cos();
        let (a, b) = (chroma * cos, chroma * sin);
        let long = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let medium = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let short = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        Self {
            red: encode(4.076_741_7 * long - 3.307_711_6 * medium + 0.230_969_94 * short),
            green: encode(-1.268_438 * long + 2.609_757_4 * medium - 0.341_319_4 * short),
            blue: encode(-0.004_196_086_3 * long - 0.703_418_6 * medium + 1.707_614_7 * short),
            alpha,
        }
        .clamped()
    }

    /// Lightness, chroma and hue in degrees.
    pub fn oklch(self) -> (f32, f32, f32) {
        let [red, green, blue] = self.linear();
        let long = (0.412_221_46 * red + 0.536_332_55 * green + 0.051_445_995 * blue).cbrt();
        let medium = (0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue).cbrt();
        let short = (0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue).cbrt();
        let lightness = 0.210_454_26 * long + 0.793_617_8 * medium - 0.004_072_047 * short;
        let a = 1.977_998_5 * long - 2.428_592_2 * medium + 0.450_593_7 * short;
        let b = 0.025_904_037 * long + 0.782_771_77 * medium - 0.808_675_77 * short;
        let chroma = a.hypot(b);
        let hue = if chroma < 0.0005 {
            0.
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.)
        };
        (lightness, chroma, hue)
    }

    fn hsl(self) -> (f32, f32, f32) {
        let max = self.red.max(self.green).max(self.blue);
        let min = self.red.min(self.green).min(self.blue);
        let (lightness, range) = ((max + min) / 2., max - min);
        if range == 0. {
            return (0., 0., lightness);
        }
        let saturation = range / (1. - (2. * lightness - 1.).abs());
        let hue = if max == self.red {
            (self.green - self.blue) / range
        } else if max == self.green {
            (self.blue - self.red) / range + 2.
        } else {
            (self.red - self.green) / range + 4.
        };
        ((hue * 60.).rem_euclid(360.), saturation, lightness)
    }

    fn linear(self) -> [f32; 3] {
        [self.red, self.green, self.blue].map(|channel| {
            if channel <= 0.040_45 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        })
    }

    /// The WCAG contrast ratio with an opaque color of this luminance.
    fn contrast(self, luminance: f32) -> f32 {
        let [red, green, blue] = self.linear();
        let own = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
        (own.max(luminance) + 0.05) / (own.min(luminance) + 0.05)
    }

    pub fn contrast_with_white(self) -> f32 {
        self.contrast(1.)
    }

    pub fn contrast_with_black(self) -> f32 {
        self.contrast(0.)
    }

    fn clamped(self) -> Self {
        Self {
            red: self.red.clamp(0., 1.),
            green: self.green.clamp(0., 1.),
            blue: self.blue.clamp(0., 1.),
            alpha: self.alpha.clamp(0., 1.),
        }
    }

    pub fn to_hex(self) -> String {
        let byte = |channel: f32| (channel * 255.).round() as u8;
        let mut text = format!(
            "#{:02X}{:02X}{:02X}",
            byte(self.red),
            byte(self.green),
            byte(self.blue)
        );
        if self.alpha < 1. {
            text.push_str(&format!("{:02X}", byte(self.alpha)));
        }
        text
    }

    /// The color in each notation, with the name of the notation.
    pub fn notations(self) -> [(&'static str, String); 4] {
        let byte = |channel: f32| (channel * 255.).round();
        let alpha = if self.alpha < 1. {
            format!(" / {}", decimal(self.alpha, 2))
        } else {
            String::new()
        };
        let (hue, saturation, lightness) = self.hsl();
        let (ok_lightness, chroma, ok_hue) = self.oklch();
        [
            ("HEX", self.to_hex()),
            (
                "RGB",
                format!(
                    "rgb({} {} {}{alpha})",
                    byte(self.red),
                    byte(self.green),
                    byte(self.blue)
                ),
            ),
            (
                "HSL",
                format!(
                    "hsl({} {}% {}%{alpha})",
                    decimal(hue, 0),
                    decimal(saturation * 100., 0),
                    decimal(lightness * 100., 0)
                ),
            ),
            (
                "OKLCH",
                format!(
                    "oklch({} {} {}{alpha})",
                    decimal(ok_lightness, 3),
                    decimal(chroma, 3),
                    decimal(ok_hue, 1)
                ),
            ),
        ]
    }

    /// The same hue from light to dark.
    pub fn shades(self) -> Vec<Self> {
        let (_, chroma, hue) = self.oklch();
        [0.95, 0.87, 0.78, 0.69, 0.6, 0.51, 0.42, 0.33, 0.24]
            .into_iter()
            .map(|lightness: f32| {
                // Very light and very dark colors hold less chroma.
                let room = 1. - ((lightness - 0.6) / 0.45).powi(2);
                Self::from_oklch(lightness, chroma * room.max(0.15), hue, 1.)
            })
            .collect()
    }
}

/// `value` with at most `places` decimals and no trailing zeros.
fn decimal(value: f32, places: usize) -> String {
    let text = format!("{value:.places$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

/// A number out of `whole`, or a percentage.
fn fraction(text: &str, whole: f32) -> Option<f32> {
    match text.strip_suffix('%') {
        Some(percent) => Some(percent.parse::<f32>().ok()? / 100.),
        None => Some(text.parse::<f32>().ok()? / whole),
    }
}

fn angle(text: &str) -> Option<f32> {
    if let Some(turns) = text.strip_suffix("turn") {
        return Some(turns.parse::<f32>().ok()? * 360.);
    }
    text.strip_suffix("deg").unwrap_or(text).parse().ok()
}

fn from_hsl(hue: f32, saturation: f32, lightness: f32, alpha: f32) -> Color {
    let range = saturation * lightness.min(1. - lightness);
    let channel = |offset: f32| {
        let position = (offset + hue.rem_euclid(360.) / 30.) % 12.;
        lightness - range * (position - 3.).min(9. - position).clamp(-1., 1.)
    };
    Color {
        red: channel(0.),
        green: channel(8.),
        blue: channel(4.),
        alpha,
    }
}

fn encode(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> String {
        Color::parse(text)
            .unwrap_or_else(|| panic!("{text} is a color"))
            .to_hex()
    }

    #[test]
    fn every_notation_of_a_color_reads_the_same() {
        for text in [
            "#FA0",
            "#ffaa00",
            "#ffaa00ff",
            "rgb(255, 170, 0)",
            "rgb(255 170 0 / 100%)",
            "rgba(255,170,0,1)",
            "hsl(40, 100%, 50%)",
            "hsl(40deg 100% 50%)",
            "hwb(40 0% 0%)",
        ] {
            assert_eq!(hex(text), "#FFAA00", "{text}");
        }
        assert_eq!(hex("rgb(0 0 0 / 50%)"), "#00000080");
    }

    #[test]
    fn a_written_color_reads_back_the_same() {
        for text in [
            "#9464FC", "#123456", "#FFFFFF", "#000000", "#7F7F7F", "#0F8",
        ] {
            let color = Color::parse(text).unwrap();
            for (name, written) in color.notations() {
                let read = Color::parse(&written).unwrap();
                // Rounded hsl angles and percentages are off by a step or two.
                for (a, b) in [
                    (read.red, color.red),
                    (read.green, color.green),
                    (read.blue, color.blue),
                ] {
                    assert!((a - b).abs() < 0.012, "{text} as {name} {written}");
                }
            }
        }
    }

    #[test]
    fn other_text_is_not_a_color() {
        for text in [
            "#12345",
            "#ggg",
            "rgb(1, 2)",
            "rgb(a, b, c)",
            "url(#abc)",
            "red",
            "#",
            "",
        ] {
            assert_eq!(Color::parse(text), None, "{text}");
        }
    }

    #[test]
    fn contrast_follows_wcag() {
        let white = Color::parse("#fff").unwrap();
        assert!((white.contrast_with_black() - 21.).abs() < 0.01);
        assert!((white.contrast_with_white() - 1.).abs() < 0.01);
    }
}
