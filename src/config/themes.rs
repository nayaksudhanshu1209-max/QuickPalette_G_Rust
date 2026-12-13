use super::types::{BorderStyle, SelectionStyle};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// RGBA color with normalized 0..=255 channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses `#RRGGBB`, `RRGGBB`, `#RRGGBBAA`, or `#RGB` hex strings.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        match s.len() {
            3 => {
                let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
                Some(Self::rgb(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                let a = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::new(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub fn with_alpha_f32(self, alpha: f32) -> Self {
        Self {
            a: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            ..self
        }
    }

    /// Linearly blends `self` toward `other` by `t` in `0.0..=1.0`.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self {
            r: (self.r as f32 * inv + other.r as f32 * t).round() as u8,
            g: (self.g as f32 * inv + other.g as f32 * t).round() as u8,
            b: (self.b as f32 * inv + other.b as f32 * t).round() as u8,
            a: (self.a as f32 * inv + other.a as f32 * t).round() as u8,
        }
    }

    /// WCAG 2.1 relative luminance in `0.0..=1.0`.
    pub fn relative_luminance(self) -> f32 {
        fn lin(c: u8) -> f32 {
            let v = c as f32 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    pub fn is_light(self) -> bool {
        self.relative_luminance() > 0.42
    }

    pub fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r as f32 / 255.0,
            g: self.g as f32 / 255.0,
            b: self.b as f32 / 255.0,
            a: self.a as f32 / 255.0,
        }
    }

    /// Win32 GDI `COLORREF` (`0x00BBGGRR`) for native Settings dialog brushes.
    pub const fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

/// Definition of one of the 8 built-in QuickPalette theme presets.
#[derive(Debug, Clone, Copy)]
pub struct ThemePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub bg_hex: &'static str,
    pub accent_hex: &'static str,
    pub opacity: u8,
    pub corner_radius: u32,
    pub border_style: BorderStyle,
    pub selection_style: SelectionStyle,
}

pub const THEME_PRESETS: [ThemePreset; 8] = [
    ThemePreset {
        id: "midnight_glass",
        name: "Midnight Glass",
        bg_hex: "#16161C",
        accent_hex: "#63B3ED",
        opacity: 242,
        corner_radius: 12,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Pill,
    },
    ThemePreset {
        id: "oled_pitch",
        name: "OLED Pitch",
        bg_hex: "#09090C",
        accent_hex: "#A78BFA",
        opacity: 252,
        corner_radius: 12,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Pill,
    },
    ThemePreset {
        id: "linear_slate",
        name: "Linear Slate",
        bg_hex: "#181920",
        accent_hex: "#818CF8",
        opacity: 248,
        corner_radius: 10,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Outline,
    },
    ThemePreset {
        id: "nord_frost",
        name: "Nord Frost",
        bg_hex: "#2E3440",
        accent_hex: "#88C0D0",
        opacity: 244,
        corner_radius: 12,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Pill,
    },
    ThemePreset {
        id: "catppuccin_mocha",
        name: "Catppuccin Mocha",
        bg_hex: "#1E1E2E",
        accent_hex: "#B4BEFE",
        opacity: 245,
        corner_radius: 14,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Pill,
    },
    ThemePreset {
        id: "rose_pine",
        name: "Rose Pine",
        bg_hex: "#191724",
        accent_hex: "#EBBCBA",
        opacity: 248,
        corner_radius: 12,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Tint,
    },
    ThemePreset {
        id: "emerald_carbon",
        name: "Emerald Carbon",
        bg_hex: "#141819",
        accent_hex: "#34D399",
        opacity: 248,
        corner_radius: 10,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Stripe,
    },
    ThemePreset {
        id: "minimal_paper",
        name: "Minimal Paper",
        bg_hex: "#F4F5F7",
        accent_hex: "#2563EB",
        opacity: 250,
        corner_radius: 12,
        border_style: BorderStyle::Subtle,
        selection_style: SelectionStyle::Pill,
    },
];

pub fn find_preset(id_or_name: &str) -> Option<&'static ThemePreset> {
    let key = id_or_name.trim().to_ascii_lowercase();
    THEME_PRESETS
        .iter()
        .find(|p| p.id == key || p.name.to_ascii_lowercase() == key)
}

/// Complete resolved Direct2D color palette computed from user appearance settings.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedTheme {
    pub is_light: bool,
    pub bg: Rgba,
    pub bg_solid: Rgba,
    pub surface_elevated: Rgba,
    pub divider: Rgba,
    pub border: Rgba,
    pub specular_hairline: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub accent_fg: Rgba,
    pub selection_bg: Rgba,
    pub selection_border: Rgba,
    pub hover_bg: Rgba,
    pub chip_bg: Rgba,
    pub chip_border: Rgba,
    pub code_bg: Rgba,
    pub scrim: Rgba,
}

impl ResolvedTheme {
    pub fn resolve(
        bg_hex: &str,
        accent_hex: &str,
        custom_text_hex: Option<&str>,
        opacity: u8,
        border_style: BorderStyle,
    ) -> Self {
        let base_bg = Rgba::from_hex(bg_hex).unwrap_or(Rgba::rgb(0x16, 0x16, 0x1C));
        let accent = Rgba::from_hex(accent_hex).unwrap_or(Rgba::rgb(0x63, 0xB3, 0xED));
        let is_light = base_bg.is_light();

        let auto_text = if is_light {
            Rgba::rgb(0x14, 0x16, 0x1A)
        } else {
            Rgba::rgb(0xF1, 0xF5, 0xF9)
        };
        let text_primary = custom_text_hex
            .and_then(|s| (!s.trim().is_empty()).then_some(s))
            .and_then(Rgba::from_hex)
            .unwrap_or(auto_text);

        let text_secondary = text_primary.mix(base_bg, if is_light { 0.36 } else { 0.32 });
        let text_muted = text_primary.mix(base_bg, if is_light { 0.56 } else { 0.52 });

        let surface_elevated = if is_light {
            base_bg.mix(Rgba::rgb(255, 255, 255), 0.72)
        } else {
            base_bg.mix(Rgba::rgb(255, 255, 255), 0.065)
        };

        let divider = if is_light {
            Rgba::new(0, 0, 0, 26)
        } else {
            Rgba::new(255, 255, 255, 24)
        };

        let border = match border_style {
            BorderStyle::None => Rgba::new(0, 0, 0, 0),
            BorderStyle::Subtle => {
                if is_light {
                    Rgba::new(15, 23, 42, 42)
                } else {
                    Rgba::new(255, 255, 255, 36)
                }
            }
            BorderStyle::Accent => accent.with_alpha(190),
        };

        let specular_hairline = if is_light {
            Rgba::new(255, 255, 255, 170)
        } else {
            Rgba::new(255, 255, 255, 44)
        };

        let accent_fg = if accent.is_light() {
            Rgba::rgb(0x11, 0x13, 0x18)
        } else {
            Rgba::rgb(0xFF, 0xFF, 0xFF)
        };

        let selection_bg = if is_light {
            accent.with_alpha(34)
        } else {
            accent.with_alpha(44)
        };
        let selection_border = accent.with_alpha(if is_light { 165 } else { 185 });
        let hover_bg = if is_light {
            Rgba::new(0, 0, 0, 14)
        } else {
            Rgba::new(255, 255, 255, 16)
        };

        let chip_bg = accent.with_alpha(if is_light { 34 } else { 42 });
        let chip_border = accent.with_alpha(if is_light { 120 } else { 130 });
        let code_bg = if is_light {
            base_bg.mix(Rgba::rgb(0, 0, 0), 0.055)
        } else {
            base_bg.mix(Rgba::rgb(0, 0, 0), 0.34)
        };

        let scrim = if is_light {
            Rgba::new(15, 23, 42, 85)
        } else {
            Rgba::new(0, 0, 0, 145)
        };

        Self {
            is_light,
            bg: base_bg.with_alpha(opacity.max(120)),
            bg_solid: base_bg.with_alpha(255),
            surface_elevated: surface_elevated.with_alpha(255),
            divider,
            border,
            specular_hairline,
            text_primary,
            text_secondary,
            text_muted,
            accent,
            accent_fg,
            selection_bg,
            selection_border,
            hover_bg,
            chip_bg,
            chip_border,
            code_bg,
            scrim,
        }
    }
}
