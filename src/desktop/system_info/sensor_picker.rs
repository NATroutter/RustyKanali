//! The sensor picker: common metrics first, then every sensor by hardware.

use eframe::egui::{self, Align, RichText, Ui};

use crate::desktop::app::view::MUTED;
use crate::overlay::model::UnitMode;
use crate::overlay::text::format_value;
use crate::sensors::{Reading, Sensor, common};

/// The raw sensors grouped by hardware name, both sorted by name. Common
/// metrics are left out because the picker lists them on their own.
pub fn picker_groups(sensors: &[Sensor]) -> Vec<(String, Vec<&Sensor>)> {
    let mut groups: Vec<(String, Vec<&Sensor>)> = Vec::new();
    for sensor in sensors {
        if common::METRICS.iter().any(|(id, _)| *id == sensor.id) {
            continue;
        }
        match groups
            .iter_mut()
            .find(|(hardware, _)| *hardware == sensor.hardware_name)
        {
            Some((_, list)) => list.push(sensor),
            None => groups.push((sensor.hardware_name.clone(), vec![sensor])),
        }
    }
    groups.sort_by(|(a, _), (b, _)| a.cmp(b));
    for (_, list) in &mut groups {
        list.sort_by(|a, b| a.name.cmp(&b.name));
    }
    groups
}

/// Whether the metric is a raw sensor id that this PC does not have.
pub fn missing(metric: &str, sensors: &[Sensor]) -> bool {
    !sensors.is_empty()
        && !common::METRICS.iter().any(|(id, _)| *id == metric)
        && !sensors.iter().any(|sensor| sensor.id == metric)
}

/// The name of a metric as the picker shows it.
pub fn metric_label(metric: &str, sensors: &[Sensor]) -> String {
    if let Some((_, label)) = common::METRICS.iter().find(|(id, _)| *id == metric) {
        return (*label).to_owned();
    }
    sensors
        .iter()
        .find(|sensor| sensor.id == metric)
        .map_or_else(
            || metric.to_owned(),
            |sensor| format!("{} · {}", sensor.hardware_name, sensor.name),
        )
}

fn value_text(sensor: &Sensor) -> Option<String> {
    let reading = Reading {
        value: sensor.value?,
        unit: sensor.unit,
    };
    let (value, unit) = format_value(Some(&reading), 1, UnitMode::Auto);
    Some(if unit.is_empty() {
        value
    } else {
        format!("{value} {unit}")
    })
}

/// Shows the picker. Returns whether the metric changed.
pub fn show(ui: &mut Ui, metric: &mut String, filter: &mut String, sensors: &[Sensor]) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt("system-info-sensor")
        .width(ui.available_width())
        .height(420.0)
        .selected_text(metric_label(metric, sensors))
        .show_ui(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("Search sensors")
                    .desired_width(f32::INFINITY),
            );
            let needle = filter.to_lowercase();
            let matches = |text: &str| needle.is_empty() || text.to_lowercase().contains(&needle);
            ui.label(RichText::new("Common").size(12.0).strong().color(MUTED));
            for (id, label) in common::METRICS {
                if !matches(label) {
                    continue;
                }
                let sensor = sensors.iter().find(|sensor| sensor.id == *id);
                if row(ui, label, sensor, metric == id) {
                    *metric = (*id).to_owned();
                    changed = true;
                }
            }
            let groups = picker_groups(sensors);
            if !groups.is_empty() {
                ui.separator();
                ui.label(
                    RichText::new("All sensors")
                        .size(12.0)
                        .strong()
                        .color(MUTED),
                );
            }
            for (hardware, list) in groups {
                let shown: Vec<_> = list
                    .into_iter()
                    .filter(|sensor| matches(&sensor.name) || matches(&hardware))
                    .collect();
                if shown.is_empty() {
                    continue;
                }
                ui.label(RichText::new(&hardware).size(12.0).color(MUTED));
                for sensor in shown {
                    if row(ui, &sensor.name, Some(sensor), *metric == sensor.id) {
                        metric.clone_from(&sensor.id);
                        changed = true;
                    }
                }
            }
        });
    changed
}

fn row(ui: &mut Ui, label: &str, sensor: Option<&Sensor>, selected: bool) -> bool {
    ui.horizontal(|ui| {
        let clicked = ui.add(egui::Button::selectable(selected, label)).clicked();
        if let Some(value) = sensor.and_then(value_text) {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(value).monospace().color(MUTED));
            });
        }
        clicked
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{Hardware, Kind, Unit};

    fn sensor(id: &str, name: &str, hardware: &str) -> Sensor {
        Sensor {
            id: id.into(),
            name: name.into(),
            hardware_name: hardware.into(),
            hardware: Hardware::Cpu,
            kind: Kind::Temperature,
            unit: Unit::Celsius,
            value: Some(40.0),
        }
    }

    #[test]
    fn groups_sort_by_hardware_then_sensor_name_without_common_metrics() {
        let sensors = [
            sensor("/cpu/0/load/0", "Total", "Ryzen 9"),
            sensor("cpu.temperature", "CPU temperature", "Common"),
            sensor("/gpu/1/temperature/0", "GPU Core", "RTX 4080"),
            sensor("/cpu/0/temperature/0", "Core", "Ryzen 9"),
        ];
        let grouped = picker_groups(&sensors);
        let groups: Vec<(&str, Vec<&str>)> = grouped
            .iter()
            .map(|(hardware, list)| {
                (
                    hardware.as_str(),
                    list.iter().map(|sensor| sensor.id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            [
                ("RTX 4080", vec!["/gpu/1/temperature/0"]),
                ("Ryzen 9", vec!["/cpu/0/temperature/0", "/cpu/0/load/0"]),
            ]
        );
    }

    #[test]
    fn raw_ids_missing_on_this_pc_are_reported() {
        let sensors = [sensor("/cpu/0/load/0", "Total", "Ryzen 9")];
        assert!(missing("/gpu/1/load/0", &sensors));
        assert!(!missing("/cpu/0/load/0", &sensors));
        assert!(!missing("gpu.load", &sensors));
        assert!(!missing("/gpu/1/load/0", &[]));
    }
}
