//! The texts that the overlay labels show.

use std::collections::HashMap;

use chrono::NaiveDateTime;

use super::firmware::{LabelText, Slot, group_id, label_id, slots};
use super::model::{ClockFormat, Layout, TextKind, UnitMode};
use super::web_template;
use crate::sensors::{Reading, Unit, common};

/// What a sensor label shows when its sensor gives no value.
pub const MISSING: &str = "--";
/// What a sensor label shows in the editor's fixed preview.
pub const PLACEHOLDER: &str = "88";

/// Where sensor values come from.
#[derive(Clone, Copy)]
pub enum Values<'a> {
    Live(&'a HashMap<String, Reading>),
    /// Every sensor shows [`PLACEHOLDER`] with its usual unit.
    Placeholder,
}

/// The last good response of each web source, by source name.
pub type WebValues = HashMap<String, serde_json::Value>;

/// The response of the source named `name`. Names match without regard to
/// case or surrounding spaces, as web source names are unique that way.
pub fn web_body<'a>(web: &'a WebValues, name: &str) -> Option<&'a serde_json::Value> {
    let name = name.trim();
    web.get(name).or_else(|| {
        web.iter()
            .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
            .map(|(_, body)| body)
    })
}

/// The text of every label of `layout`, in element order.
pub fn label_texts(
    layout: &Layout,
    values: Values<'_>,
    web: &WebValues,
    now: NaiveDateTime,
) -> Vec<LabelText> {
    let mut texts = Vec::new();
    for (index, element) in layout.texts.iter().enumerate() {
        let group = group_id(index);
        let (value, unit) = match &element.kind {
            TextKind::Sensor {
                metric,
                decimals,
                unit,
                ..
            } => match values {
                Values::Live(readings) => format_value(readings.get(metric), *decimals, *unit),
                Values::Placeholder => {
                    let usual = Reading {
                        value: 0.0,
                        unit: common::default_unit(metric),
                    };
                    (PLACEHOLDER.into(), format_value(Some(&usual), 0, *unit).1)
                }
            },
            TextKind::Static { text } => (text.clone(), String::new()),
            TextKind::Clock { format } => (clock(*format, now), String::new()),
            TextKind::Web {
                source,
                template,
                decimals,
                fallback,
            } => {
                // Before the first good response the whole label is the
                // fallback, not the template around it.
                let shown = web_body(web, source).map_or_else(
                    || fallback.clone(),
                    |body| web_template::render(template, Some(body), *decimals, fallback),
                );
                (shown, String::new())
            }
        };
        for (slot, _, _) in slots(element) {
            let text = match (slot, &element.kind) {
                (Slot::Title, TextKind::Sensor { title, .. }) => title
                    .as_ref()
                    .map(|title| title.text.clone())
                    .unwrap_or_default(),
                (Slot::Title, _) => String::new(),
                (Slot::Value, _) => value.clone(),
                (Slot::Unit, _) => unit.clone(),
            };
            texts.push(LabelText {
                group,
                label: label_id(group, slot),
                text,
            });
        }
    }
    texts
}

/// The value and unit texts of one reading.
pub fn format_value(reading: Option<&Reading>, decimals: u8, unit: UnitMode) -> (String, String) {
    let Some(reading) = reading else {
        return (MISSING.into(), String::new());
    };
    let (value, suffix) = match (unit, reading.unit) {
        (UnitMode::Fahrenheit, Unit::Celsius) => (reading.value * 9.0 / 5.0 + 32.0, "°F"),
        (UnitMode::Hidden, _) => (reading.value, ""),
        _ => (reading.value, reading.unit.suffix()),
    };
    (round(value, decimals), suffix.into())
}

/// Rounds half away from zero, unlike `format!`, and never prints "-0".
fn round(value: f64, decimals: u8) -> String {
    let decimals = usize::from(decimals);
    let scale = 10_f64.powi(i32::try_from(decimals).unwrap_or(0));
    let mut rounded = (value * scale).round() / scale;
    if rounded == 0.0 {
        rounded = 0.0;
    }
    format!("{rounded:.decimals$}")
}

pub fn clock(format: ClockFormat, now: NaiveDateTime) -> String {
    let pattern = match format {
        ClockFormat::Time24 => "%H:%M",
        ClockFormat::Time24Seconds => "%H:%M:%S",
        ClockFormat::Time12 => "%-I:%M %p",
        ClockFormat::DateIso => "%Y-%m-%d",
        ClockFormat::DateDayMonthYear => "%d.%m.%Y",
        ClockFormat::DateMonthDayYear => "%m/%d/%Y",
        ClockFormat::Weekday => "%A",
    };
    now.format(pattern).to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chrono::NaiveDate;

    use super::*;
    use crate::overlay::firmware::{LabelText, Slot, label_id};
    use crate::overlay::model::{
        Align, ClockFormat, Font, Layout, Rect, Rgb, TextBackground, TextElement, TextKind,
        TextStyle, Title, UnitMode,
    };
    use crate::sensors::{Reading, Unit};

    fn now() -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 8)
            .unwrap()
            .and_hms_opt(7, 5, 9)
            .unwrap()
    }

    fn reading(value: f64, unit: Unit) -> Reading {
        Reading { value, unit }
    }

    fn element(kind: TextKind) -> TextElement {
        TextElement {
            id: 1,
            rect: Rect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            kind,
            style: TextStyle {
                font: Font::Regular,
                size: 40,
                color: Rgb(0xFFFFFF),
                align: Align::Left,
            },
            background: TextBackground::None,
        }
    }

    fn sensor(metric: &str, title: Option<&str>) -> TextElement {
        element(TextKind::Sensor {
            metric: metric.into(),
            decimals: 1,
            unit: UnitMode::Auto,
            title: title.map(|text| Title {
                text: text.into(),
                size: 30,
                color: Rgb(0),
            }),
        })
    }

    fn texts(layout: &Layout, values: Values<'_>) -> Vec<(u32, String)> {
        label_texts(layout, values, &WebValues::new(), now())
            .into_iter()
            .map(|LabelText { label, text, .. }| (label, text))
            .collect()
    }

    #[test]
    fn web_text_renders_from_its_source() {
        let layout = Layout {
            texts: vec![element(TextKind::Web {
                source: "weather".into(),
                template: "{t} C".into(),
                decimals: Some(0),
                fallback: "–".into(),
            })],
            shapes: Vec::new(),
        };
        let web = WebValues::from([("weather".to_owned(), serde_json::json!({"t": 21.4}))]);
        let shown = |web: &WebValues| {
            label_texts(&layout, Values::Placeholder, web, now())
                .into_iter()
                .map(|text| text.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&web), ["21 C"]);
        assert_eq!(shown(&WebValues::new()), ["–"]);
    }

    #[test]
    fn missing_reading_shows_dashes() {
        assert_eq!(
            format_value(None, 1, UnitMode::Auto),
            ("--".into(), "".into())
        );
    }

    #[test]
    fn decimals_round() {
        let value = reading(45.25, Unit::Celsius);
        assert_eq!(
            format_value(Some(&value), 1, UnitMode::Auto),
            ("45.3".into(), "°C".into())
        );
        assert_eq!(format_value(Some(&value), 0, UnitMode::Auto).0, "45");
        assert_eq!(format_value(Some(&value), 3, UnitMode::Auto).0, "45.250");
    }

    #[test]
    fn negative_zero_prints_zero() {
        let value = reading(-0.04, Unit::Celsius);
        assert_eq!(format_value(Some(&value), 1, UnitMode::Auto).0, "0.0");
    }

    #[test]
    fn fahrenheit_converts_celsius_only() {
        assert_eq!(
            format_value(Some(&reading(20.0, Unit::Celsius)), 0, UnitMode::Fahrenheit),
            ("68".into(), "°F".into())
        );
        assert_eq!(
            format_value(Some(&reading(50.0, Unit::Percent)), 0, UnitMode::Fahrenheit),
            ("50".into(), "%".into())
        );
        assert_eq!(
            format_value(Some(&reading(50.0, Unit::Percent)), 0, UnitMode::Celsius),
            ("50".into(), "%".into())
        );
    }

    #[test]
    fn hidden_unit_is_empty() {
        assert_eq!(
            format_value(Some(&reading(5.0, Unit::Watts)), 0, UnitMode::Hidden).1,
            ""
        );
    }

    #[test]
    fn units_suffixes() {
        for (unit, suffix) in [
            (Unit::Percent, "%"),
            (Unit::Megahertz, "MHz"),
            (Unit::Watts, "W"),
            (Unit::Rpm, "RPM"),
            (Unit::Megabytes, "MB"),
            (Unit::MegabytesPerSecond, "MB/s"),
            (Unit::Volts, "V"),
        ] {
            assert_eq!(
                format_value(Some(&reading(1.0, unit)), 0, UnitMode::Auto).1,
                suffix
            );
        }
    }

    #[test]
    fn clock_formats() {
        for (format, expected) in [
            (ClockFormat::Time24, "07:05"),
            (ClockFormat::Time24Seconds, "07:05:09"),
            (ClockFormat::Time12, "7:05 AM"),
            (ClockFormat::DateIso, "2026-12-08"),
            (ClockFormat::DateDayMonthYear, "08.12.2026"),
            (ClockFormat::DateMonthDayYear, "12/08/2026"),
            (ClockFormat::Weekday, "Tuesday"),
        ] {
            let layout = Layout {
                texts: vec![element(TextKind::Clock { format })],
                shapes: Vec::new(),
            };
            assert_eq!(
                texts(&layout, Values::Placeholder),
                [(label_id(1, Slot::Value), expected.to_owned())],
                "{format:?}"
            );
        }
    }

    #[test]
    fn static_text_is_unchanged() {
        let layout = Layout {
            texts: vec![element(TextKind::Static {
                text: "Hello ✓".into(),
            })],
            shapes: Vec::new(),
        };
        assert_eq!(
            texts(&layout, Values::Placeholder),
            [(12, "Hello ✓".to_owned())]
        );
    }

    #[test]
    fn placeholder_values_fill_every_sensor() {
        let layout = Layout {
            texts: vec![sensor("cpu.temperature", None), sensor("/raw/id", None)],
            shapes: Vec::new(),
        };
        assert_eq!(
            texts(&layout, Values::Placeholder),
            [
                (12, "88".to_owned()),
                (13, "°C".to_owned()),
                (22, "88".to_owned()),
                (23, String::new()),
            ]
        );
    }

    #[test]
    fn live_values_use_readings() {
        let layout = Layout {
            texts: vec![sensor("cpu.load", None), sensor("gpu.load", None)],
            shapes: Vec::new(),
        };
        let readings = HashMap::from([("cpu.load".to_owned(), reading(12.34, Unit::Percent))]);
        assert_eq!(
            texts(&layout, Values::Live(&readings)),
            [
                (12, "12.3".to_owned()),
                (13, "%".to_owned()),
                (22, "--".to_owned()),
                (23, String::new()),
            ]
        );
    }

    #[test]
    fn title_label_uses_title_text() {
        let layout = Layout {
            texts: vec![sensor("cpu.load", Some("CPU"))],
            shapes: Vec::new(),
        };
        let texts = texts(&layout, Values::Placeholder);
        assert_eq!(texts[0], (11, "CPU".to_owned()));
        assert_eq!(texts.len(), 3);
    }

    #[test]
    fn groups_follow_element_order() {
        let layout = Layout {
            texts: vec![
                element(TextKind::Static { text: "a".into() }),
                element(TextKind::Static { text: "b".into() }),
            ],
            shapes: Vec::new(),
        };
        let groups: Vec<_> = label_texts(&layout, Values::Placeholder, &WebValues::new(), now())
            .into_iter()
            .map(|text| text.group)
            .collect();
        assert_eq!(groups, [1, 2]);
    }
}
