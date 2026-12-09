//! The sensor picker: common metrics first, then every sensor by hardware.

use eframe::egui::{RichText, Ui};

use super::dropdown::{Look, dropdown, heading, list, option, search};
use crate::desktop::app::view::MUTED;
use crate::overlay::model::UnitMode;
use crate::overlay::text::format_value;
use crate::sensors::{Reading, Sensor, common};

/// The open list is wider than the field, so names and values fit.
const LIST_WIDTH: f32 = 340.0;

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
    let width = ui.available_width();
    let current = metric_label(metric, sensors);
    dropdown(
        ui,
        "system-info-sensor",
        current,
        width,
        LIST_WIDTH,
        Look::Field,
        |ui| {
            search(ui, filter, "Search sensors");
            let needle = filter.to_lowercase();
            let matches = |text: &str| needle.is_empty() || text.to_lowercase().contains(&needle);
            let mut found = false;
            list(ui, |ui| {
                let common: Vec<_> = common::METRICS
                    .iter()
                    .filter(|(_, label)| matches(label))
                    .collect();
                if !common.is_empty() {
                    heading(ui, "Common");
                }
                for (id, label) in common {
                    found = true;
                    let value = sensors
                        .iter()
                        .find(|sensor| sensor.id == *id)
                        .and_then(value_text);
                    if option(ui, metric == id, label, value.as_deref()) {
                        *metric = (*id).to_owned();
                        changed = true;
                    }
                }
                for (hardware, group) in picker_groups(sensors) {
                    let shown: Vec<_> = group
                        .into_iter()
                        .filter(|sensor| matches(&sensor.name) || matches(&hardware))
                        .collect();
                    if shown.is_empty() {
                        continue;
                    }
                    heading(ui, &hardware);
                    for sensor in shown {
                        found = true;
                        let value = value_text(sensor);
                        if option(ui, *metric == sensor.id, &sensor.name, value.as_deref()) {
                            metric.clone_from(&sensor.id);
                            changed = true;
                        }
                    }
                }
                if !found {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new("No sensor matches the search.").color(MUTED));
                    });
                }
            });
        },
    );
    changed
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
