//! Theme roles and the intermediate shades used for panels and dividers.

use ratatui::style::Color;

#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("theme is not valid TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("theme key `{0}` is not a valid hex color like \"#7aa2f7\"")]
    BadColor(String),
    #[error("theme key `preset` names no built-in theme: {0:?} (try one of: {1})")]
    UnknownPreset(String, String),
}

pub fn parse_hex(s: &str) -> Option<Color> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(Color::Rgb(
        u8::from_str_radix(&h[0..2], 16).ok()?,
        u8::from_str_radix(&h[2..4], 16).ok()?,
        u8::from_str_radix(&h[4..6], 16).ok()?,
    ))
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub accent: Color,
    pub fg: Color,
    pub fg_dim: Color,
    pub fg_bright: Color,
    pub bg: Color,
    pub bg_sel: Color,
    pub error: Color,
    pub success: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::preset(DEFAULT_PRESET).expect("default theme must be a built-in preset")
    }
}

#[derive(serde::Deserialize)]
struct ThemeFile {
    /// Start from a built-in theme; individual keys below still override it.
    preset: Option<String>,
    accent: Option<String>,
    fg: Option<String>,
    fg_dim: Option<String>,
    fg_bright: Option<String>,
    bg: Option<String>,
    bg_sel: Option<String>,
    error: Option<String>,
    success: Option<String>,
}

pub const DEFAULT_PRESET: &str = "neutral";

/// Keep existing configs and theme files usable without offering retired presets.
pub fn configured_preset_name(name: &str) -> &str {
    match name {
        "midnight" => DEFAULT_PRESET,
        _ => name,
    }
}

const NEUTRAL_SPEC: ThemeSpec = ThemeSpec {
    accent: 0xe1dfe2,
    fg: 0xdedce0,
    fg_dim: 0xaca6b0,
    fg_bright: 0xfafafa,
    bg: Some(0x1a181b),
    bg_sel: 0x3d383f,
    error: 0xff9a9e,
    success: 0xf2f1f2,
};

const PRESETS: [(&str, ThemeSpec); 8] = [
    (DEFAULT_PRESET, NEUTRAL_SPEC),
    (
        "tokyonight",
        ThemeSpec {
            accent: 0x7aa2f7,
            fg: 0xc0caf5,
            fg_dim: 0x565f89,
            fg_bright: 0xffffff,
            bg: None,
            bg_sel: 0x2a2f41,
            error: 0xf7768e,
            success: 0x9ece6a,
        },
    ),
    (
        "gruvbox",
        ThemeSpec {
            accent: 0xfabd2f,
            fg: 0xebdbb2,
            fg_dim: 0x928374,
            fg_bright: 0xfbf1c7,
            bg: None,
            bg_sel: 0x3c3836,
            error: 0xfb4934,
            success: 0xb8bb26,
        },
    ),
    (
        "nord",
        ThemeSpec {
            accent: 0x88c0d0,
            fg: 0xd8dee9,
            fg_dim: 0x616e88,
            fg_bright: 0xeceff4,
            bg: None,
            bg_sel: 0x3b4252,
            error: 0xbf616a,
            success: 0xa3be8c,
        },
    ),
    (
        "dracula",
        ThemeSpec {
            accent: 0xbd93f9,
            fg: 0xf8f8f2,
            fg_dim: 0x6272a4,
            fg_bright: 0xffffff,
            bg: None,
            bg_sel: 0x44475a,
            error: 0xff5555,
            success: 0x50fa7b,
        },
    ),
    ("adaptive", NEUTRAL_SPEC),
    (
        "dawn",
        ThemeSpec {
            accent: 0x286983,
            fg: 0x575279,
            fg_dim: 0x9893a5,
            fg_bright: 0x1f1d2e,
            bg: Some(0xfaf4ed),
            bg_sel: 0xdfdad9,
            error: 0xb4637a,
            success: 0x286983,
        },
    ),
    (
        "paper",
        ThemeSpec {
            accent: 0x1c6b8c,
            fg: 0x33322e,
            fg_dim: 0x8a8778,
            fg_bright: 0x111110,
            bg: Some(0xfffef7),
            bg_sel: 0xe8e5d8,
            error: 0xa32b3a,
            success: 0x2c6b32,
        },
    ),
];

/// A preset as plain hex, so the table above stays readable and `const`.
struct ThemeSpec {
    accent: u32,
    fg: u32,
    fg_dim: u32,
    fg_bright: u32,
    /// `None` inherits the terminal background; `Some` paints it.
    bg: Option<u32>,
    bg_sel: u32,
    error: u32,
    success: u32,
}

fn rgb(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Interpolate two theme roles. Indexed terminal colors have no known RGB value.
pub(crate) fn blend(from: Color, to: Color, amount: f32) -> Color {
    match (from, to) {
        (Color::Rgb(r, g, b), Color::Rgb(x, y, z)) => {
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * amount).round() as u8;
            Color::Rgb(mix(r, x), mix(g, y), mix(b, z))
        }
        _ => from,
    }
}

impl Theme {
    pub(crate) fn surface(&self) -> Color {
        blend(self.bg, self.bg_sel, 0.32)
    }

    pub(crate) fn divider(&self) -> Color {
        if self.bg == Color::Reset {
            self.bg_sel
        } else {
            blend(self.bg, self.fg_dim, 0.3)
        }
    }

    /// Names of the built-in themes, in the order the toggle cycles them.
    pub fn preset_names() -> &'static [&'static str] {
        const NAMES: [&str; PRESETS.len()] = {
            let mut n = [""; PRESETS.len()];
            let mut i = 0;
            while i < PRESETS.len() {
                n[i] = PRESETS[i].0;
                i += 1;
            }
            n
        };
        &NAMES
    }

    /// One built-in theme by name, or `None` — a typo should be reported, not
    /// silently swapped for the default.
    pub fn preset(name: &str) -> Option<Self> {
        let (_, spec) = PRESETS.iter().find(|(n, _)| *n == name)?;
        Some(Self {
            accent: rgb(spec.accent),
            fg: rgb(spec.fg),
            fg_dim: rgb(spec.fg_dim),
            fg_bright: rgb(spec.fg_bright),
            bg: spec.bg.map(rgb).unwrap_or(Color::Reset),
            bg_sel: rgb(spec.bg_sel),
            error: rgb(spec.error),
            success: rgb(spec.success),
        })
    }

    /// The next theme in the cycle. An unknown name starts the cycle over
    /// rather than dead-ending, so a stale config value cannot wedge the key.
    pub fn next_preset(current: &str) -> &'static str {
        let names = Self::preset_names();
        match names.iter().position(|n| *n == current) {
            Some(i) => names[(i + 1) % names.len()],
            None => names[0],
        }
    }

    /// The next theme in the cycle, optionally including "custom" in the rotation.
    pub fn next_preset_with_custom(current: &str, has_custom: bool) -> &'static str {
        if !has_custom {
            return Self::next_preset(current);
        }
        let names = Self::preset_names();
        if current == "custom" {
            return names[0];
        }
        match names.iter().position(|n| *n == current) {
            Some(i) if i + 1 < names.len() => names[i + 1],
            Some(_) => "custom",
            None => "custom",
        }
    }

    /// Whether this theme is meant for a light terminal. Measured from `fg` luminance
    /// rather than stored: a light theme is one whose text is dark, and that stays
    /// true for a hand-written theme file.
    pub fn is_light(&self) -> bool {
        match self.fg {
            // Rec. 601 luma, the usual cheap approximation.
            Color::Rgb(r, g, b) => (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) < 128.0,
            _ => false,
        }
    }

    /// Every role except `bg`, which some presets inherit from the terminal.
    pub fn roles(&self) -> [(&'static str, Color); 7] {
        [
            ("accent", self.accent),
            ("fg", self.fg),
            ("fg_dim", self.fg_dim),
            ("fg_bright", self.fg_bright),
            ("bg_sel", self.bg_sel),
            ("error", self.error),
            ("success", self.success),
        ]
    }

    pub fn from_toml_str(s: &str) -> Result<Self, ThemeError> {
        let f: ThemeFile = toml::from_str(s)?;
        // A preset is the starting point; the explicit keys below still win, so
        // "gruvbox but a different accent" is one line plus one override.
        let mut t = match &f.preset {
            Some(name) => Self::preset(configured_preset_name(name)).ok_or_else(|| {
                ThemeError::UnknownPreset(name.clone(), Self::preset_names().join(", "))
            })?,
            None => Self::default(),
        };
        let set = |key: &str, val: &Option<String>, slot: &mut Color| -> Result<(), ThemeError> {
            if let Some(v) = val {
                *slot = parse_hex(v).ok_or_else(|| ThemeError::BadColor(key.to_owned()))?;
            }
            Ok(())
        };
        set("accent", &f.accent, &mut t.accent)?;
        set("fg", &f.fg, &mut t.fg)?;
        set("fg_dim", &f.fg_dim, &mut t.fg_dim)?;
        set("fg_bright", &f.fg_bright, &mut t.fg_bright)?;
        set("bg", &f.bg, &mut t.bg)?;
        set("bg_sel", &f.bg_sel, &mut t.bg_sel)?;
        set("error", &f.error, &mut t.error)?;
        set("success", &f.success, &mut t.success)?;
        Ok(t)
    }

    pub fn adaptive_base(light: bool) -> Self {
        if light {
            Self::preset("dawn").unwrap_or_default()
        } else {
            Self::default()
        }
    }

    /// Use the cover's dominant hues, or its brightness and tint for muted art.
    pub fn adaptive_from_image(img: &image::DynamicImage, light: bool) -> Self {
        let mut base = Self::adaptive_base(light);
        let small = img.thumbnail(32, 32).to_rgba8();
        // 12 hue buckets (30 degrees each) summing weighted RGB + total weight.
        let mut buckets = [(0.0f64, 0.0f64, 0.0f64, 0.0f64); 12];
        let mut totals = [0.0; 3];
        let mut visible = 0.0;
        for p in small.pixels() {
            if p[3] < 128 {
                continue;
            }
            let (r, g, b) = (
                p[0] as f64 / 255.0,
                p[1] as f64 / 255.0,
                p[2] as f64 / 255.0,
            );
            visible += 1.0;
            totals[0] += r;
            totals[1] += g;
            totals[2] += b;
            let (h, s, l) = rgb_to_hsl(r, g, b);
            // Keep neutrals in the average, but out of the hue vote.
            if s < 0.18 || !(0.12..=0.88).contains(&l) {
                continue;
            }
            let bin = (((h / 30.0).floor() as usize) % 12).min(11);
            let weight = s * s * (1.0 - (l - 0.5).abs() * 1.4).max(0.15);
            buckets[bin].0 += r * weight;
            buckets[bin].1 += g * weight;
            buckets[bin].2 += b * weight;
            buckets[bin].3 += weight;
        }

        let best = buckets
            .iter()
            .max_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));

        let Some(&(sr, sg, sb, w)) = best else {
            return base;
        };
        if visible == 0.0 {
            return base;
        }
        let shade = |hue, sat, dark_l, light_l| {
            let (r, g, b) = hsl_to_rgb(hue, sat, if light { light_l } else { dark_l });
            Color::Rgb(r, g, b)
        };
        // A stray colored pixel on a monochrome sleeve shouldn't tint the UI.
        // Preserve a subtle cast and vary the contrast with the cover's tone.
        if w < visible * 0.001 {
            let [r, g, b] = totals.map(|sum| sum / visible);
            let (h, _, tone) = rgb_to_hsl(r, g, b);
            let chroma = r.max(g).max(b) - r.min(g).min(b);
            let tint = (chroma * 6.0).min(0.18);
            let neutral = |dark, day| shade(h, tint, dark, day);
            base.accent = neutral(0.68 + 0.22 * tone, 0.18 + 0.13 * tone);
            base.success = neutral(0.82 + 0.14 * tone, 0.10 + 0.12 * tone);
            base.bg = neutral(0.045 + 0.06 * tone, 0.93 + 0.05 * tone);
            base.bg_sel = neutral(0.16 + 0.08 * tone, 0.81 + 0.06 * tone);
            base.fg = neutral(0.87, 0.22);
            base.fg_dim = neutral(0.67, 0.36);
            base.fg_bright = neutral(0.98, 0.09);
            return base;
        }

        let (h, s, _) = rgb_to_hsl(sr / w, sg / w, sb / w);
        // Reject neighboring bins and tiny flecks. For a single-color sleeve,
        // use a lighter shade of the same hue for the playing track.
        let (second_h, second_s) = buckets
            .iter()
            .filter(|b| b.3 >= w * 0.12)
            .filter_map(|&(r, g, b, weight)| {
                let (hue, sat, _) = rgb_to_hsl(r / weight, g / weight, b / weight);
                let distance = (hue - h).abs();
                (45.0..=315.0)
                    .contains(&distance)
                    .then_some((hue, sat, weight))
            })
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map_or((h, s * 0.7), |(hue, sat, _)| (hue, sat));
        base.accent = shade(h, s.clamp(0.50, 0.85), 0.74, 0.25);
        base.success = shade(second_h, second_s.clamp(0.40, 0.85), 0.81, 0.21);
        base.bg = shade(h, 0.25, 0.075, 0.97);
        base.bg_sel = shade(h, 0.32, 0.19, 0.87);
        base.fg = shade(h, 0.20, 0.87, 0.22);
        base.fg_dim = shade(h, 0.14, 0.65, 0.38);
        base.fg_bright = shade(h, 0.18, 0.97, 0.09);
        base
    }
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let mut h = if (max - r).abs() < 1e-6 {
        ((g - b) / d) % 6.0
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn parses_six_digit_hex() {
        assert_eq!(parse_hex("#7aa2f7"), Some(Color::Rgb(0x7a, 0xa2, 0xf7)));
        assert_eq!(parse_hex("7aa2f7"), Some(Color::Rgb(0x7a, 0xa2, 0xf7)));
    }

    #[test]
    fn rejects_malformed_hex_instead_of_panicking() {
        assert_eq!(parse_hex("#xyz"), None);
        assert_eq!(parse_hex("#7aa2"), None);
        assert_eq!(parse_hex(""), None);
    }

    #[test]
    fn default_theme_defines_every_role() {
        let t = Theme::default();
        assert_eq!(t.bg, rgb(0x1a181b));
        assert_eq!(t.surface(), rgb(0x252227));
        assert_eq!(t.divider(), rgb(0x464348));
        assert_eq!(t.bg_sel, rgb(0x3d383f));
        assert_eq!(t.roles(), Theme::preset("neutral").unwrap().roles());
        // A None anywhere means a widget would render an invisible element.
        for (name, c) in t.roles() {
            assert!(
                !matches!(c, Color::Reset),
                "role {name} must be explicit, not Reset"
            );
        }
    }

    #[test]
    fn retired_preset_is_only_supported_in_old_theme_files() {
        assert!(Theme::preset("midnight").is_none());
        let old = Theme::from_toml_str("preset = \"midnight\"\naccent = \"#abcdef\"").unwrap();
        assert_eq!(old.bg, Theme::default().bg);
        assert_eq!(old.accent, rgb(0xabcdef));
    }

    #[test]
    fn accent_override_from_toml_wins() {
        // r##"…"## because the value contains `"#`, which would close r#"…"#.
        let t = Theme::from_toml_str(r##"accent = "#ff0000""##).unwrap();
        assert_eq!(t.accent, Color::Rgb(0xff, 0, 0));
        // Unspecified roles keep the defaults.
        assert_eq!(t.error, Theme::default().error);
    }

    #[test]
    fn invalid_color_in_toml_is_an_error_naming_the_key() {
        let e = Theme::from_toml_str(r#"accent = "not-a-color""#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("accent"), "got: {e}");
    }

    #[test]
    fn every_named_preset_resolves_and_defines_every_role() {
        // A preset with a Reset role renders an invisible element.
        for name in Theme::preset_names() {
            let t = Theme::preset(name).unwrap_or_else(|| panic!("{name} must resolve"));
            for (role, c) in t.roles() {
                assert!(
                    !matches!(c, Color::Reset),
                    "{name}: role {role} must be explicit"
                );
            }
        }
    }

    #[test]
    fn presets_include_both_dark_and_light_options() {
        // The toggle is only meaningful if the set spans both.
        let names = Theme::preset_names();
        assert!(names.iter().any(|n| Theme::preset(n).unwrap().is_light()));
        assert!(names.iter().any(|n| !Theme::preset(n).unwrap().is_light()));
    }

    #[test]
    fn an_unknown_preset_name_is_rejected_rather_than_silently_defaulted() {
        assert!(Theme::preset("mauve-dream").is_none());
    }

    #[test]
    fn cycling_visits_every_preset_and_returns_to_the_start() {
        let names = Theme::preset_names();
        let mut at = names[0].to_owned();
        let mut seen = vec![at.clone()];
        for _ in 1..names.len() {
            at = Theme::next_preset(&at).to_owned();
            assert!(!seen.contains(&at), "cycle repeated {at} early");
            seen.push(at.clone());
        }
        assert_eq!(
            Theme::next_preset(&at),
            names[0],
            "the cycle must wrap to the first"
        );
    }

    #[test]
    fn cycling_from_an_unknown_name_lands_somewhere_valid() {
        // A stale name in config must not wedge the toggle.
        let n = Theme::next_preset("not-a-theme");
        assert!(Theme::preset(n).is_some(), "got {n}");
    }

    #[test]
    fn a_light_preset_is_reported_light_and_a_dark_one_dark() {
        // The flag drives the auto choice, so it must reflect real luminance
        // rather than the name.
        assert!(Theme::preset("dawn").unwrap().is_light());
        assert!(!Theme::preset("tokyonight").unwrap().is_light());
    }

    #[test]
    fn a_theme_file_still_overrides_a_preset_role() {
        let t = Theme::from_toml_str(
            r##"preset = "dawn"
accent = "#ff0000""##,
        )
        .unwrap();
        assert_eq!(t.accent, Color::Rgb(0xff, 0, 0), "explicit key wins");
        assert_eq!(
            t.fg,
            Theme::preset("dawn").unwrap().fg,
            "unspecified roles come from the preset"
        );
    }

    #[test]
    fn a_bad_preset_name_in_a_theme_file_names_the_key() {
        let e = Theme::from_toml_str(r#"preset = "nope""#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("preset"), "got: {e}");
        assert!(e.contains("nope"), "name the bad value, got: {e}");
    }

    #[test]
    fn cycling_with_custom_includes_custom_in_the_loop() {
        let mut cur = "custom";
        cur = Theme::next_preset_with_custom(cur, true);
        assert_eq!(cur, "neutral");
        cur = Theme::next_preset_with_custom(cur, true);
        assert_eq!(cur, "tokyonight");
        cur = Theme::next_preset_with_custom(cur, true);
        assert_eq!(cur, "gruvbox");
        cur = Theme::next_preset_with_custom("paper", true);
        assert_eq!(cur, "custom");

        assert_eq!(Theme::next_preset_with_custom("paper", false), "neutral");
    }

    #[test]
    fn adaptive_theme_extracts_distinct_accents_and_handles_grayscale() {
        let red_img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32,
            32,
            image::Rgb([220, 40, 40]),
        ));
        let blue_img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32,
            32,
            image::Rgb([40, 90, 230]),
        ));
        let gray_img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32,
            32,
            image::Rgb([128, 128, 128]),
        ));

        let t_red = Theme::adaptive_from_image(&red_img, false);
        let t_blue = Theme::adaptive_from_image(&blue_img, false);
        let t_gray = Theme::adaptive_from_image(&gray_img, false);

        assert_ne!(t_red.accent, t_blue.accent);
        assert_ne!(t_red.bg, t_blue.bg);
        assert_ne!(t_red.success, t_blue.success);
        assert_ne!(t_red.bg_sel, t_blue.bg_sel);
        assert!(Theme::adaptive_from_image(&red_img, true).is_light());
        assert!(matches!(t_gray.accent, Color::Rgb(r, g, b) if r == g && g == b));
        assert!(matches!(t_gray.success, Color::Rgb(r, g, b) if r == g && g == b));
        if let Color::Rgb(r, _, b) = t_red.accent {
            assert!(r > b, "red art should produce reddish accent");
        }
        if let Color::Rgb(r, _, b) = t_blue.accent {
            assert!(b > r, "blue art should produce bluish accent");
        }
    }

    #[test]
    fn pale_covers_keep_their_tint_and_differ_from_dark_monochrome_art() {
        let cover = |color| {
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(32, 32, image::Rgb(color)))
        };
        let pale = cover([234, 232, 235]);
        let dark = cover([15, 15, 15]);
        for light in [false, true] {
            let silver = Theme::adaptive_from_image(&pale, light);
            let graphite = Theme::adaptive_from_image(&dark, light);
            assert_ne!(silver.accent, Theme::adaptive_base(light).accent);
            assert_ne!(silver.accent, graphite.accent);
            assert_ne!(silver.bg, graphite.bg);
            assert_eq!(silver.is_light(), light);
            assert!(matches!(silver.accent, Color::Rgb(_, g, b) if b > g && b - g < 20));
        }
    }

    #[test]
    fn adaptive_preset_and_dark_base_fall_back_to_neutral() {
        let neutral = Theme::preset("neutral").unwrap();
        let adaptive = Theme::preset("adaptive").unwrap();
        let dark_base = Theme::adaptive_base(false);
        let light_base = Theme::adaptive_base(true);
        let dawn = Theme::preset("dawn").unwrap();

        assert_eq!(adaptive.bg, neutral.bg);
        assert_eq!(adaptive.roles(), neutral.roles());
        assert_eq!(dark_base.bg, neutral.bg);
        assert_eq!(dark_base.roles(), neutral.roles());
        assert_eq!(light_base.bg, dawn.bg);
        assert_eq!(light_base.roles(), dawn.roles());
    }

    #[test]
    fn transparent_art_keeps_the_terminal_palette() {
        let empty = image::DynamicImage::new_rgba8(32, 32);
        for light in [false, true] {
            let theme = Theme::adaptive_from_image(&empty, light);
            assert_eq!(theme.roles(), Theme::adaptive_base(light).roles());
        }
    }

    #[test]
    fn a_second_cover_color_drives_playback_highlights() {
        let cover = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 32, |x, _| {
            image::Rgb(if x < 24 { [238, 60, 25] } else { [25, 60, 238] })
        }));
        let theme = Theme::adaptive_from_image(&cover, false);
        assert!(matches!(theme.accent, Color::Rgb(r, _, b) if r > b));
        assert!(matches!(theme.success, Color::Rgb(r, _, b) if b > r));
    }
}
