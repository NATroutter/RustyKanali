//! The layout of live text and shapes on a display.
//!
//! Positions and sizes are display pixels. Text elements become firmware
//! label groups. Shapes are drawn on the PC and baked into the media.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::playback::media::Format;

pub const MAX_TEXTS: usize = 64;
pub const MAX_SHAPES: usize = 64;
pub const MAX_STATIC_CHARS: usize = 64;
/// Longest metric id. Real ids are far shorter.
pub const MAX_METRIC_CHARS: usize = 128;
/// Smallest width and height of an element.
pub const MIN_SIZE: u32 = 10;
pub const MIN_TEXT_SIZE: u16 = 10;
pub const MAX_TEXT_SIZE: u16 = 300;
pub const MAX_DECIMALS: u8 = 3;
pub const MAX_CORNER_RADIUS: u16 = 300;
pub const MAX_OUTLINE: u16 = 50;
pub const MAX_LINE_THICKNESS: u16 = 200;
pub const MAX_PERCENT: u8 = 100;
pub const MAX_ANGLE: u16 = 359;
/// The update intervals the user can choose, in seconds.
pub const INTERVALS: [u8; 4] = [1, 2, 5, 10];
pub const DEFAULT_INTERVAL: u8 = 2;

/// A color as 0xRRGGBB. Stored as "#rrggbb".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb(pub u32);

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("#{:06x}", self.0 & 0x00FF_FFFF))
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(Rgb)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid color {text:?}")))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Keeps the size between [`MIN_SIZE`] and the display and moves the
    /// rect fully inside the display.
    fn sanitize(&mut self, (width, height): (u32, u32)) {
        self.width = self.width.clamp(MIN_SIZE, width.max(MIN_SIZE));
        self.height = self.height.clamp(MIN_SIZE, height.max(MIN_SIZE));
        let max_x = i32::try_from(width.saturating_sub(self.width)).unwrap_or(i32::MAX);
        let max_y = i32::try_from(height.saturating_sub(self.height)).unwrap_or(i32::MAX);
        self.x = self.x.clamp(0, max_x);
        self.y = self.y.clamp(0, max_y);
    }

    pub fn contains(&self, (x, y): (i32, i32)) -> bool {
        let right = i64::from(self.x) + i64::from(self.width);
        let bottom = i64::from(self.y) + i64::from(self.height);
        x >= self.x && y >= self.y && i64::from(x) < right && i64::from(y) < bottom
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Layout {
    pub texts: Vec<TextElement>,
    pub shapes: Vec<ShapeElement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct TextElement {
    pub id: u32,
    pub rect: Rect,
    pub kind: TextKind,
    pub style: TextStyle,
    pub background: TextBackground,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TextKind {
    #[serde(rename_all = "kebab-case")]
    Sensor {
        metric: String,
        decimals: u8,
        unit: UnitMode,
        title: Option<Title>,
    },
    Static {
        text: String,
    },
    Clock {
        format: ClockFormat,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Title {
    pub text: String,
    pub size: u16,
    pub color: Rgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnitMode {
    Auto,
    Hidden,
    Celsius,
    Fahrenheit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClockFormat {
    Time24,
    Time24Seconds,
    Time12,
    DateIso,
    DateDayMonthYear,
    DateMonthDayYear,
    Weekday,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct TextStyle {
    pub font: Font,
    pub size: u16,
    pub color: Rgb,
    pub align: Align,
}

/// The fonts that the firmware has. Others are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Font {
    Regular,
    Bold,
    Medium,
    Light,
}

impl Font {
    pub const ALL: [Self; 4] = [Self::Regular, Self::Bold, Self::Medium, Self::Light];

    pub fn firmware_name(self) -> &'static str {
        match self {
            Self::Regular => "roboto-regular",
            Self::Bold => "roboto-bold",
            Self::Medium => "roboto-medium",
            Self::Light => "roboto-light",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Align {
    /// The firmware's `text_align` value.
    pub fn wire(self) -> u64 {
        match self {
            Self::Left => 1,
            Self::Center => 2,
            Self::Right => 3,
        }
    }
}

/// Label background. The firmware supports one color or a two-color
/// gradient, horizontal or vertical.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TextBackground {
    None,
    Solid {
        color: Rgb,
    },
    Gradient {
        start: Rgb,
        end: Rgb,
        direction: Direction,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ShapeElement {
    pub id: u32,
    pub rect: Rect,
    /// Opacity of the whole shape, 0 to 100.
    pub opacity: u8,
    pub kind: ShapeKind,
    pub fill: Fill,
    pub outline: Outline,
}

/// A line is horizontal. Its length is the rect width and its color is the
/// solid fill color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ShapeKind {
    #[serde(rename_all = "kebab-case")]
    Rectangle {
        corner_radius: u16,
    },
    Ellipse,
    Line {
        thickness: u16,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Fill {
    None,
    Solid {
        color: Rgb,
        opacity: u8,
    },
    /// Angle 0 points right and 90 points down.
    Linear {
        start: Stop,
        end: Stop,
        angle: u16,
    },
    Radial {
        start: Stop,
        end: Stop,
        center: Anchor,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Stop {
    pub color: Rgb,
    /// Place along the gradient, 0 to 100.
    pub position: u8,
    /// 0 to 100.
    pub opacity: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Left,
        Self::Center,
        Self::Right,
        Self::BottomLeft,
        Self::Bottom,
        Self::BottomRight,
    ];

    /// The anchor as fractions of the width and height.
    pub fn fraction(self) -> (f32, f32) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::Left => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::Right => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::Bottom => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Outline {
    pub width: u16,
    pub color: Rgb,
}

/// System info settings of the desktop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct SystemInfo {
    /// "Show on display".
    pub enabled: bool,
    pub interval_seconds: u8,
    /// The LibreHardwareMonitor web server address. Used on Windows only.
    pub sensor_source: String,
    /// One layout per display format, keyed by [`format_key`].
    pub layouts: BTreeMap<String, Layout>,
    /// Shapes hash of the last bake per display format.
    pub baked_hashes: BTreeMap<String, u64>,
}

impl Default for SystemInfo {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_seconds: DEFAULT_INTERVAL,
            sensor_source: crate::sensors::DEFAULT_SOURCE.into(),
            layouts: BTreeMap::new(),
            baked_hashes: BTreeMap::new(),
        }
    }
}

impl SystemInfo {
    /// Snaps the interval to the nearest allowed value and sanitizes every
    /// layout for its display. Layouts of unknown formats are dropped.
    pub fn sanitize(&mut self) {
        self.interval_seconds = nearest_interval(self.interval_seconds);
        if crate::sensors::check_source(&self.sensor_source).is_err() {
            self.sensor_source = crate::sensors::DEFAULT_SOURCE.into();
        }
        self.layouts
            .retain(|key, layout| match format_from_key(key) {
                Some(format) => {
                    layout.sanitize(format.dimensions());
                    true
                }
                None => false,
            });
    }
}

/// The allowed interval nearest to `seconds`. Ties go to the shorter one.
pub fn nearest_interval(seconds: u8) -> u8 {
    INTERVALS
        .into_iter()
        .min_by_key(|allowed| allowed.abs_diff(seconds))
        .unwrap_or(DEFAULT_INTERVAL)
}

pub fn format_key(format: Format) -> &'static str {
    match format {
        Format::Panorama => "panorama",
        Format::Stage => "stage",
        Format::Holo => "holo",
        Format::Turris => "turris",
    }
}

pub fn format_from_key(key: &str) -> Option<Format> {
    [
        Format::Panorama,
        Format::Stage,
        Format::Holo,
        Format::Turris,
    ]
    .into_iter()
    .find(|format| format_key(*format) == key)
}

fn clamp_percent(value: &mut u8) {
    *value = (*value).min(MAX_PERCENT);
}

fn clamp_text_size(size: &mut u16) {
    *size = (*size).clamp(MIN_TEXT_SIZE, MAX_TEXT_SIZE);
}

impl Stop {
    fn sanitize(&mut self) {
        clamp_percent(&mut self.position);
        clamp_percent(&mut self.opacity);
    }
}

impl TextElement {
    fn sanitize(&mut self, display: (u32, u32)) {
        self.rect.sanitize(display);
        clamp_text_size(&mut self.style.size);
        if let TextKind::Sensor {
            decimals, title, ..
        } = &mut self.kind
        {
            *decimals = (*decimals).min(MAX_DECIMALS);
            if let Some(title) = title {
                clamp_text_size(&mut title.size);
            }
        }
    }
}

impl ShapeElement {
    fn sanitize(&mut self, display: (u32, u32)) {
        self.rect.sanitize(display);
        clamp_percent(&mut self.opacity);
        self.outline.width = self.outline.width.min(MAX_OUTLINE);
        match &mut self.kind {
            ShapeKind::Rectangle { corner_radius } => {
                *corner_radius = (*corner_radius).min(MAX_CORNER_RADIUS);
            }
            ShapeKind::Ellipse => {}
            ShapeKind::Line { thickness } => {
                *thickness = (*thickness).clamp(1, MAX_LINE_THICKNESS);
            }
        }
        match &mut self.fill {
            Fill::None => {}
            Fill::Solid { opacity, .. } => clamp_percent(opacity),
            Fill::Linear { start, end, angle } => {
                start.sanitize();
                end.sanitize();
                *angle = (*angle).min(MAX_ANGLE);
            }
            Fill::Radial { start, end, .. } => {
                start.sanitize();
                end.sanitize();
            }
        }
    }
}

impl Layout {
    /// Clamps every value into its allowed range for a display of the given
    /// size, so the firmware and the renderer never see an invalid value.
    pub fn sanitize(&mut self, display: (u32, u32)) {
        for text in &mut self.texts {
            text.sanitize(display);
        }
        for shape in &mut self.shapes {
            shape.sanitize(display);
        }
    }

    /// Checks the limits that sanitizing cannot fix.
    pub fn validate(&self) -> Result<(), String> {
        if self.texts.len() > MAX_TEXTS {
            return Err(format!("A layout holds at most {MAX_TEXTS} text elements."));
        }
        if self.shapes.len() > MAX_SHAPES {
            return Err(format!("A layout holds at most {MAX_SHAPES} shapes."));
        }
        let too_long = |text: &str| text.chars().count() > MAX_STATIC_CHARS;
        for text in &self.texts {
            match &text.kind {
                TextKind::Static { text } if too_long(text) => {
                    return Err(format!(
                        "A text element holds at most {MAX_STATIC_CHARS} characters."
                    ));
                }
                TextKind::Sensor { metric, title, .. } => {
                    if metric.is_empty() || metric.chars().count() > MAX_METRIC_CHARS {
                        return Err("A sensor element has an invalid sensor.".into());
                    }
                    if title.as_ref().is_some_and(|title| too_long(&title.text)) {
                        return Err(format!(
                            "A title holds at most {MAX_STATIC_CHARS} characters."
                        ));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn uses_sensors(&self) -> bool {
        self.texts
            .iter()
            .any(|text| matches!(text.kind, TextKind::Sensor { .. }))
    }

    /// The sensor ids that the text elements show, sorted and unique.
    pub fn metrics(&self) -> Vec<String> {
        self.texts
            .iter()
            .filter_map(|text| match &text.kind {
                TextKind::Sensor { metric, .. } => Some(metric.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// A stable hash of the shapes, used to name and find baked media.
    pub fn shapes_hash(&self) -> u64 {
        let json = serde_json::to_vec(&self.shapes).unwrap_or_default();
        let digest = Sha256::digest(&json);
        let mut bytes = [0; 8];
        bytes.copy_from_slice(&digest[..8]);
        u64::from_le_bytes(bytes)
    }

    pub fn text_only(&self) -> Layout {
        Layout {
            texts: self.texts.clone(),
            shapes: Vec::new(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn text(id: u32, kind: TextKind) -> TextElement {
        TextElement {
            id,
            rect: Rect {
                x: 100,
                y: 100,
                width: 400,
                height: 100,
            },
            kind,
            style: TextStyle {
                font: Font::Regular,
                size: 72,
                color: Rgb(0xFFFFFF),
                align: Align::Left,
            },
            background: TextBackground::None,
        }
    }

    pub(crate) fn sensor(id: u32, metric: &str) -> TextElement {
        text(
            id,
            TextKind::Sensor {
                metric: metric.into(),
                decimals: 1,
                unit: UnitMode::Auto,
                title: None,
            },
        )
    }

    fn stop(color: u32) -> Stop {
        Stop {
            color: Rgb(color),
            position: 0,
            opacity: 100,
        }
    }

    pub(crate) fn shape(id: u32, kind: ShapeKind, fill: Fill) -> ShapeElement {
        ShapeElement {
            id,
            rect: Rect {
                x: 0,
                y: 0,
                width: 200,
                height: 100,
            },
            opacity: 100,
            kind,
            fill,
            outline: Outline {
                width: 0,
                color: Rgb(0),
            },
        }
    }

    fn full_layout() -> Layout {
        Layout {
            texts: vec![
                text(
                    1,
                    TextKind::Sensor {
                        metric: "cpu.temperature".into(),
                        decimals: 1,
                        unit: UnitMode::Celsius,
                        title: Some(Title {
                            text: "CPU".into(),
                            size: 40,
                            color: Rgb(0x9DA4B2),
                        }),
                    },
                ),
                TextElement {
                    background: TextBackground::Gradient {
                        start: Rgb(0x112233),
                        end: Rgb(0x445566),
                        direction: Direction::Vertical,
                    },
                    ..text(2, TextKind::Static { text: "Hi".into() })
                },
                TextElement {
                    background: TextBackground::Solid {
                        color: Rgb(0x101010),
                    },
                    ..text(
                        3,
                        TextKind::Clock {
                            format: ClockFormat::Time24Seconds,
                        },
                    )
                },
            ],
            shapes: vec![
                shape(
                    1,
                    ShapeKind::Rectangle { corner_radius: 24 },
                    Fill::Linear {
                        start: stop(0xFF0000),
                        end: stop(0x0000FF),
                        angle: 45,
                    },
                ),
                shape(
                    2,
                    ShapeKind::Ellipse,
                    Fill::Radial {
                        start: stop(0xFFFFFF),
                        end: stop(0),
                        center: Anchor::BottomRight,
                    },
                ),
                shape(
                    3,
                    ShapeKind::Line { thickness: 4 },
                    Fill::Solid {
                        color: Rgb(0xFFFFFF),
                        opacity: 80,
                    },
                ),
                shape(4, ShapeKind::Ellipse, Fill::None),
            ],
        }
    }

    #[test]
    fn rgb_serializes_as_hex() {
        assert_eq!(
            serde_json::to_string(&Rgb(0x3FA9F5)).unwrap(),
            "\"#3fa9f5\""
        );
    }

    #[test]
    fn rgb_rejects_bad_hex() {
        assert!(serde_json::from_str::<Rgb>("\"#12345\"").is_err());
        assert!(serde_json::from_str::<Rgb>("\"123456\"").is_err());
        assert!(serde_json::from_str::<Rgb>("\"#12345g\"").is_err());
    }

    #[test]
    fn layout_round_trips() {
        let layout = full_layout();
        let json = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<Layout>(&json).unwrap(), layout);
    }

    #[test]
    fn sanitize_clamps_ranges() {
        let mut layout = full_layout();
        layout.texts[0].style.size = 500;
        layout.texts[1].style.size = 2;
        if let TextKind::Sensor {
            decimals, title, ..
        } = &mut layout.texts[0].kind
        {
            *decimals = 9;
            title.as_mut().unwrap().size = 1000;
        }
        layout.shapes[0].kind = ShapeKind::Rectangle { corner_radius: 900 };
        layout.shapes[0].outline.width = 80;
        layout.shapes[0].opacity = 150;
        layout.shapes[0].fill = Fill::Linear {
            start: Stop {
                color: Rgb(0),
                position: 120,
                opacity: 200,
            },
            end: stop(0),
            angle: 400,
        };
        layout.shapes[2].kind = ShapeKind::Line { thickness: 0 };
        layout.shapes[2].fill = Fill::Solid {
            color: Rgb(0),
            opacity: 101,
        };
        layout.sanitize((2240, 1080));

        assert_eq!(layout.texts[0].style.size, 300);
        assert_eq!(layout.texts[1].style.size, 10);
        let TextKind::Sensor {
            decimals, title, ..
        } = &layout.texts[0].kind
        else {
            unreachable!()
        };
        assert_eq!(*decimals, 3);
        assert_eq!(title.as_ref().unwrap().size, 300);
        assert_eq!(
            layout.shapes[0].kind,
            ShapeKind::Rectangle { corner_radius: 300 }
        );
        assert_eq!(layout.shapes[0].outline.width, 50);
        assert_eq!(layout.shapes[0].opacity, 100);
        let Fill::Linear { start, angle, .. } = &layout.shapes[0].fill else {
            unreachable!()
        };
        assert_eq!((start.position, start.opacity, *angle), (100, 100, 359));
        assert_eq!(layout.shapes[2].kind, ShapeKind::Line { thickness: 1 });
        assert_eq!(
            layout.shapes[2].fill,
            Fill::Solid {
                color: Rgb(0),
                opacity: 100
            }
        );
    }

    #[test]
    fn sanitize_pulls_rect_inside_display() {
        let mut layout = Layout {
            texts: vec![sensor(1, "cpu.load")],
            shapes: vec![shape(1, ShapeKind::Ellipse, Fill::None)],
        };
        layout.texts[0].rect = Rect {
            x: 2200,
            y: -50,
            width: 400,
            height: 100,
        };
        layout.shapes[0].rect = Rect {
            x: -10,
            y: 0,
            width: 5000,
            height: 2000,
        };
        layout.sanitize((2240, 1080));
        assert_eq!(
            layout.texts[0].rect,
            Rect {
                x: 1840,
                y: 0,
                width: 400,
                height: 100
            }
        );
        assert_eq!(
            layout.shapes[0].rect,
            Rect {
                x: 0,
                y: 0,
                width: 2240,
                height: 1080
            }
        );
    }

    #[test]
    fn sanitize_keeps_minimum_size() {
        let mut layout = Layout {
            texts: vec![sensor(1, "cpu.load")],
            shapes: Vec::new(),
        };
        layout.texts[0].rect.width = 0;
        layout.texts[0].rect.height = 0;
        layout.sanitize((640, 480));
        assert_eq!(
            (layout.texts[0].rect.width, layout.texts[0].rect.height),
            (MIN_SIZE, MIN_SIZE)
        );
    }

    #[test]
    fn validate_accepts_64_texts() {
        let layout = Layout {
            texts: (1..=64).map(|id| sensor(id, "cpu.load")).collect(),
            shapes: Vec::new(),
        };
        assert!(layout.validate().is_ok());
    }

    #[test]
    fn validate_rejects_65_texts() {
        let layout = Layout {
            texts: (1..=65).map(|id| sensor(id, "cpu.load")).collect(),
            shapes: Vec::new(),
        };
        assert!(layout.validate().is_err());
    }

    #[test]
    fn validate_rejects_65_shapes() {
        let layout = Layout {
            texts: Vec::new(),
            shapes: (1..=65)
                .map(|id| shape(id, ShapeKind::Ellipse, Fill::None))
                .collect(),
        };
        assert!(layout.validate().is_err());
    }

    #[test]
    fn validate_counts_chars_not_bytes() {
        let at_limit = Layout {
            texts: vec![text(
                1,
                TextKind::Static {
                    text: "ä".repeat(64),
                },
            )],
            shapes: Vec::new(),
        };
        assert!(at_limit.validate().is_ok());
        let over = Layout {
            texts: vec![text(
                1,
                TextKind::Static {
                    text: "ä".repeat(65),
                },
            )],
            shapes: Vec::new(),
        };
        assert!(over.validate().is_err());
    }

    #[test]
    fn validate_rejects_long_title() {
        let mut layout = Layout {
            texts: vec![sensor(1, "cpu.load")],
            shapes: Vec::new(),
        };
        if let TextKind::Sensor { title, .. } = &mut layout.texts[0].kind {
            *title = Some(Title {
                text: "x".repeat(65),
                size: 40,
                color: Rgb(0),
            });
        }
        assert!(layout.validate().is_err());
    }

    #[test]
    fn metrics_are_sorted_and_unique() {
        let layout = Layout {
            texts: vec![
                sensor(1, "gpu.load"),
                sensor(2, "cpu.load"),
                sensor(3, "cpu.load"),
                text(4, TextKind::Static { text: "x".into() }),
            ],
            shapes: Vec::new(),
        };
        assert_eq!(layout.metrics(), vec!["cpu.load", "gpu.load"]);
    }

    #[test]
    fn shapes_hash_ignores_texts() {
        let layout = full_layout();
        let mut texts_changed = layout.clone();
        texts_changed.texts[0].rect.x += 10;
        assert_eq!(layout.shapes_hash(), texts_changed.shapes_hash());
        let mut shapes_changed = layout.clone();
        shapes_changed.shapes[0].outline.color = Rgb(0x123456);
        assert_ne!(layout.shapes_hash(), shapes_changed.shapes_hash());
    }

    #[test]
    fn uses_sensors_false_for_clock_only() {
        let clock = Layout {
            texts: vec![text(
                1,
                TextKind::Clock {
                    format: ClockFormat::Time24,
                },
            )],
            shapes: Vec::new(),
        };
        assert!(!clock.uses_sensors());
        assert!(full_layout().uses_sensors());
    }

    #[test]
    fn text_only_removes_shapes() {
        let layout = full_layout().text_only();
        assert!(layout.shapes.is_empty());
        assert_eq!(layout.texts.len(), 3);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let json = r##"{"texts":[],"shapes":[],"future":1}"##;
        assert_eq!(
            serde_json::from_str::<Layout>(json).unwrap(),
            Layout::default()
        );
    }

    #[test]
    fn missing_fields_use_defaults() {
        let info: SystemInfo = serde_json::from_str("{}").unwrap();
        assert_eq!(info, SystemInfo::default());
        assert!(!info.enabled);
        assert_eq!(info.interval_seconds, 2);
    }

    #[test]
    fn format_keys() {
        assert_eq!(format_key(Format::Panorama), "panorama");
        assert_eq!(format_key(Format::Stage), "stage");
        assert_eq!(format_key(Format::Holo), "holo");
        assert_eq!(format_key(Format::Turris), "turris");
    }

    #[test]
    fn fonts_and_alignment_on_the_wire() {
        assert_eq!(Font::Regular.firmware_name(), "roboto-regular");
        assert_eq!(Font::Bold.firmware_name(), "roboto-bold");
        assert_eq!(Font::Medium.firmware_name(), "roboto-medium");
        assert_eq!(Font::Light.firmware_name(), "roboto-light");
        assert_eq!(
            [
                Align::Left.wire(),
                Align::Center.wire(),
                Align::Right.wire()
            ],
            [1, 2, 3]
        );
    }

    #[test]
    fn interval_is_clamped_to_allowed_values() {
        let mut info = SystemInfo {
            interval_seconds: 3,
            ..SystemInfo::default()
        };
        info.sanitize();
        assert_eq!(info.interval_seconds, 2);
        info.interval_seconds = 60;
        info.sanitize();
        assert_eq!(info.interval_seconds, 10);
        info.interval_seconds = 0;
        info.sanitize();
        assert_eq!(info.interval_seconds, 1);
    }
}
