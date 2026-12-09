//! Encodes layouts and text updates for the firmware's text overlay.
//!
//! Each text element is one label group. A sensor element has a title line
//! (when shown) and a value line, where the unit label follows the value.

use std::collections::BTreeMap;

use super::model::{Direction, Layout, TextBackground, TextElement, TextKind, UnitMode};
use crate::playback::protocol::{put_integer, put_message, put_sint};

/// Display pixels between the value and its unit.
pub const UNIT_GAP: i32 = 8;

/// The labels of one text element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    Title = 1,
    Value = 2,
    Unit = 3,
}

/// The text of one label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelText {
    pub group: u32,
    pub label: u32,
    pub text: String,
}

pub fn group_id(index: usize) -> u32 {
    u32::try_from(index).map_or(u32::MAX, |index| index.saturating_add(1))
}

pub fn label_id(group: u32, slot: Slot) -> u32 {
    group.saturating_mul(10).saturating_add(slot as u32)
}

/// The labels that a text element has, with their line and order.
pub fn slots(text: &TextElement) -> Vec<(Slot, u64, u64)> {
    match &text.kind {
        TextKind::Sensor { unit, title, .. } => {
            let line = u64::from(title.is_some());
            let mut slots = Vec::with_capacity(3);
            if title.is_some() {
                slots.push((Slot::Title, 0, 0));
            }
            slots.push((Slot::Value, line, 0));
            if *unit != UnitMode::Hidden {
                slots.push((Slot::Unit, line, 1));
            }
            slots
        }
        TextKind::Static { .. } | TextKind::Clock { .. } | TextKind::Web { .. } => {
            vec![(Slot::Value, 0, 0)]
        }
    }
}

/// The `OverlayLayout` body for request 201. `texts` gives the starting
/// text of each label. A label without one starts empty.
pub fn layout_body(layout: &Layout, texts: &[LabelText]) -> Vec<u8> {
    let texts: BTreeMap<(u32, u32), &str> = texts
        .iter()
        .map(|text| ((text.group, text.label), text.text.as_str()))
        .collect();
    let mut out = Vec::new();
    for (index, element) in layout.texts.iter().enumerate() {
        let group = group_id(index);
        put_message(&mut out, 1, &group_message(group, element, &texts));
    }
    out
}

fn group_message(group: u32, element: &TextElement, texts: &BTreeMap<(u32, u32), &str>) -> Vec<u8> {
    let rect = element.rect;
    let mut out = Vec::new();
    put_integer(&mut out, 1, u64::from(group));
    put_integer(&mut out, 2, u64::try_from(rect.x).unwrap_or(0));
    put_integer(&mut out, 3, u64::try_from(rect.y).unwrap_or(0));
    put_integer(&mut out, 4, u64::from(rect.width));
    if rect.height != 0 {
        put_integer(&mut out, 5, u64::from(rect.height));
    }
    put_integer(&mut out, 6, element.style.align.wire());
    for (slot, line, order) in slots(element) {
        let label = label_id(group, slot);
        let text = texts.get(&(group, label)).copied().unwrap_or_default();
        put_message(
            &mut out,
            8,
            &label_message(label, slot, line, order, element, text),
        );
    }
    out
}

fn label_message(
    label: u32,
    slot: Slot,
    line: u64,
    order: u64,
    element: &TextElement,
    text: &str,
) -> Vec<u8> {
    let (size, color) = match (&element.kind, slot) {
        (
            TextKind::Sensor {
                title: Some(title), ..
            },
            Slot::Title,
        ) => (title.size, title.color),
        _ => (element.style.size, element.style.color),
    };
    let mut out = Vec::new();
    put_integer(&mut out, 1, u64::from(label));
    if line != 0 {
        put_integer(&mut out, 2, line);
    }
    if order != 0 {
        put_integer(&mut out, 3, order);
    }
    if slot == Slot::Unit {
        put_sint(&mut out, 4, UNIT_GAP);
    }
    match element.background {
        TextBackground::None => {}
        TextBackground::Solid { color } => {
            put_integer(&mut out, 5, 1);
            put_integer(&mut out, 6, u64::from(color.0));
        }
        TextBackground::Gradient {
            start,
            end,
            direction,
        } => {
            let kind = match direction {
                Direction::Vertical => 2,
                Direction::Horizontal => 3,
            };
            put_integer(&mut out, 5, kind);
            put_integer(&mut out, 6, u64::from(start.0));
            put_integer(&mut out, 7, u64::from(end.0));
        }
    }
    put_message(&mut out, 8, element.style.font.firmware_name().as_bytes());
    put_integer(&mut out, 9, u64::from(size));
    if color.0 != 0 {
        put_integer(&mut out, 10, u64::from(color.0));
    }
    put_message(&mut out, 11, text.as_bytes());
    out
}

/// The `MetricBatch` body for request 300. Labels of one group share one
/// group update, in the order they first appear.
pub fn batch_body(texts: &[LabelText]) -> Vec<u8> {
    let mut groups: Vec<(u32, Vec<u8>)> = Vec::new();
    for text in texts {
        let mut update = Vec::new();
        put_integer(&mut update, 1, u64::from(text.label));
        put_message(&mut update, 2, text.text.as_bytes());
        let index = match groups.iter().position(|(group, _)| *group == text.group) {
            Some(index) => index,
            None => {
                groups.push((text.group, Vec::new()));
                groups.len() - 1
            }
        };
        put_message(&mut groups[index].1, 2, &update);
    }
    let mut out = Vec::new();
    for (group, updates) in groups {
        let mut message = Vec::new();
        put_integer(&mut message, 1, u64::from(group));
        message.extend(updates);
        put_message(&mut out, 1, &message);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::model::{
        Align, Direction, Font, Rect, Rgb, TextBackground, TextElement, TextKind, TextStyle, Title,
        UnitMode,
    };
    use crate::playback::protocol::{self, fields};

    fn element(kind: TextKind) -> TextElement {
        TextElement {
            id: 1,
            rect: Rect {
                x: 40,
                y: 40,
                width: 960,
                height: 0,
            },
            kind,
            style: TextStyle {
                font: Font::Regular,
                size: 60,
                color: Rgb(0xFF4040),
                align: Align::Left,
            },
            background: TextBackground::None,
        }
    }

    fn sensor(title: Option<Title>, unit: UnitMode) -> TextElement {
        element(TextKind::Sensor {
            metric: "cpu.load".into(),
            decimals: 0,
            unit,
            title,
        })
    }

    fn label_texts(layout: &Layout) -> Vec<LabelText> {
        let mut texts = Vec::new();
        for index in 0..layout.texts.len() {
            let group = group_id(index);
            for slot in [Slot::Title, Slot::Value, Slot::Unit] {
                texts.push(LabelText {
                    group,
                    label: label_id(group, slot),
                    text: format!("{slot:?}"),
                });
            }
        }
        texts
    }

    /// Every message of `field` in `body`.
    fn messages(body: &[u8], field: u64) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        fields(body, |number, value| {
            if number == field {
                found.push(value.bytes()?.to_vec());
            }
            Ok(())
        })
        .unwrap();
        found
    }

    /// Every integer of `field` in `body`.
    fn integers(body: &[u8], field: u64) -> Vec<u64> {
        let mut found = Vec::new();
        fields(body, |number, value| {
            if number == field {
                found.push(value.integer()?);
            }
            Ok(())
        })
        .unwrap();
        found
    }

    fn with_len(mut prefix: Vec<u8>, body: &[u8]) -> Vec<u8> {
        prefix.push(u8::try_from(body.len()).unwrap());
        prefix.extend_from_slice(body);
        prefix
    }

    #[test]
    fn headerless_frame_bytes() {
        assert_eq!(
            protocol::headerless(300, &[0x0a, 0x00]),
            b"TRYX\x05\x00\x00\x00\xe2\x12\x02\x0a\x00".to_vec()
        );
    }

    #[test]
    fn sint_zigzag() {
        for (value, expected) in [(-1, 1), (1, 2), (-8, 15), (8, 16), (0, 0)] {
            let mut out = Vec::new();
            protocol::put_sint(&mut out, 4, value);
            assert_eq!(out, vec![0x20, expected], "value {value}");
        }
    }

    #[test]
    fn label_ids() {
        assert_eq!(group_id(0), 1);
        assert_eq!(label_id(group_id(0), Slot::Title), 11);
        assert_eq!(label_id(group_id(0), Slot::Value), 12);
        assert_eq!(label_id(group_id(0), Slot::Unit), 13);
        assert_eq!(label_id(group_id(63), Slot::Unit), 643);
    }

    #[test]
    fn static_text_group_bytes() {
        let layout = Layout {
            texts: vec![element(TextKind::Static { text: "Hi".into() })],
            shapes: Vec::new(),
        };
        let texts = [LabelText {
            group: 1,
            label: 12,
            text: "Hi".into(),
        }];
        let mut label = vec![0x08, 0x0c, 0x42, 0x0e];
        label.extend_from_slice(b"roboto-regular");
        label.extend_from_slice(&[0x48, 0x3c, 0x50, 0xc0, 0x80, 0xfd, 0x07, 0x5a, 0x02]);
        label.extend_from_slice(b"Hi");
        let group = with_len(
            vec![
                0x08, 0x01, 0x10, 0x28, 0x18, 0x28, 0x20, 0xc0, 0x07, 0x30, 0x01, 0x42,
            ],
            &label,
        );
        let expected = with_len(vec![0x0a], &group);
        assert_eq!(layout_body(&layout, &texts), expected);
    }

    #[test]
    fn sensor_with_title_has_three_labels_on_two_lines() {
        let layout = Layout {
            texts: vec![sensor(
                Some(Title {
                    text: "CPU".into(),
                    size: 40,
                    color: Rgb(0x9DA4B2),
                }),
                UnitMode::Auto,
            )],
            shapes: Vec::new(),
        };
        let body = layout_body(&layout, &label_texts(&layout));
        let group = &messages(&body, 1)[0];
        let labels = messages(group, 8);
        assert_eq!(labels.len(), 3);
        let ids: Vec<_> = labels.iter().map(|label| integers(label, 1)[0]).collect();
        assert_eq!(ids, [11, 12, 13]);
        let lines: Vec<_> = labels
            .iter()
            .map(|label| integers(label, 2).first().copied().unwrap_or(0))
            .collect();
        assert_eq!(lines, [0, 1, 1]);
        let orders: Vec<_> = labels
            .iter()
            .map(|label| integers(label, 3).first().copied().unwrap_or(0))
            .collect();
        assert_eq!(orders, [0, 0, 1]);
        // Zigzag of UNIT_GAP 8 is 16.
        assert_eq!(integers(&labels[2], 4), [16]);
        assert!(integers(&labels[1], 4).is_empty());
        // The title keeps its own size and color.
        assert_eq!(integers(&labels[0], 9), [40]);
        assert_eq!(integers(&labels[0], 10), [0x9DA4B2]);
        assert_eq!(messages(&labels[0], 11), [b"Title".to_vec()]);
    }

    #[test]
    fn sensor_without_title_starts_on_line_zero() {
        let layout = Layout {
            texts: vec![sensor(None, UnitMode::Auto)],
            shapes: Vec::new(),
        };
        let body = layout_body(&layout, &label_texts(&layout));
        let labels = messages(&messages(&body, 1)[0], 8);
        assert_eq!(labels.len(), 2);
        assert!(labels.iter().all(|label| integers(label, 2).is_empty()));
    }

    #[test]
    fn hidden_unit_has_no_unit_label() {
        let layout = Layout {
            texts: vec![sensor(None, UnitMode::Hidden)],
            shapes: Vec::new(),
        };
        let body = layout_body(&layout, &label_texts(&layout));
        let labels = messages(&messages(&body, 1)[0], 8);
        assert_eq!(labels.len(), 1);
        assert_eq!(integers(&labels[0], 1), [12]);
    }

    #[test]
    fn gradient_background_fields() {
        for (direction, wire) in [(Direction::Vertical, 2), (Direction::Horizontal, 3)] {
            let mut text = element(TextKind::Static { text: "x".into() });
            text.background = TextBackground::Gradient {
                start: Rgb(0x112233),
                end: Rgb(0x445566),
                direction,
            };
            let layout = Layout {
                texts: vec![text],
                shapes: Vec::new(),
            };
            let body = layout_body(&layout, &label_texts(&layout));
            let label = &messages(&messages(&body, 1)[0], 8)[0];
            assert_eq!(integers(label, 5), [wire]);
            assert_eq!(integers(label, 6), [0x112233]);
            assert_eq!(integers(label, 7), [0x445566]);
        }
    }

    #[test]
    fn solid_background_fields() {
        let mut text = element(TextKind::Static { text: "x".into() });
        text.background = TextBackground::Solid {
            color: Rgb(0x101010),
        };
        let layout = Layout {
            texts: vec![text],
            shapes: Vec::new(),
        };
        let body = layout_body(&layout, &label_texts(&layout));
        let label = &messages(&messages(&body, 1)[0], 8)[0];
        assert_eq!(integers(label, 5), [1]);
        assert_eq!(integers(label, 6), [0x101010]);
    }

    #[test]
    fn missing_text_sends_empty_string() {
        let layout = Layout {
            texts: vec![element(TextKind::Static { text: "Hi".into() })],
            shapes: Vec::new(),
        };
        let body = layout_body(&layout, &[]);
        let label = &messages(&messages(&body, 1)[0], 8)[0];
        assert_eq!(messages(label, 11), [Vec::<u8>::new()]);
    }

    #[test]
    fn batch_groups_labels_per_group() {
        let texts: Vec<_> = [(1, 11), (1, 12), (1, 13), (2, 22)]
            .into_iter()
            .map(|(group, label)| LabelText {
                group,
                label,
                text: format!("{label}"),
            })
            .collect();
        let body = batch_body(&texts);
        let groups = messages(&body, 1);
        assert_eq!(groups.len(), 2);
        assert_eq!(integers(&groups[0], 1), [1]);
        assert_eq!(messages(&groups[0], 2).len(), 3);
        assert_eq!(integers(&groups[1], 1), [2]);
        let update = &messages(&groups[1], 2)[0];
        assert_eq!(integers(update, 1), [22]);
        assert_eq!(messages(update, 2), [b"22".to_vec()]);
    }

    #[test]
    fn empty_layout_body_is_empty() {
        assert!(layout_body(&Layout::default(), &[]).is_empty());
        assert!(batch_body(&[]).is_empty());
    }
}
