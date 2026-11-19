//! What each module costs in a run: the table in the render window's Details and the
//! preview's Cost popup.

use std::time::Duration;

use egui::{RichText, Ui};
use mrvs_core::graph::{NodeCost, bottleneck};
use mrvs_core::module::Registry;

/// A table of `costs` (run order), the busiest node marked as the bottleneck.
pub fn cost_table(ui: &mut Ui, id: &str, costs: &[NodeCost], registry: &Registry) {
    let costs: Vec<&NodeCost> = costs.iter().filter(|c| !c.type_id.is_empty()).collect();
    let owned: Vec<NodeCost> = costs.iter().map(|c| (*c).clone()).collect();
    let Some((top, share)) = bottleneck(&owned) else {
        ui.weak("Nothing has run yet.");
        return;
    };
    let total: Duration = owned.iter().map(|c| c.busy).sum();
    ui.label(
        RichText::new(format!(
            "Bottleneck: {} ({:.0}% of the modules' time)",
            top.label,
            share * 100.0
        ))
        .strong(),
    );
    let warn = ui.visuals().warn_fg_color;
    egui::Grid::new(id)
        .num_columns(5)
        .striped(true)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for heading in ["Module", "Units", "Time", "Share", "Per unit"] {
                ui.label(RichText::new(heading).weak());
            }
            ui.end_row();
            for cost in &costs {
                let is_top = cost.node == top.node;
                let name = registry
                    .get(&cost.type_id)
                    .map_or(cost.type_id.as_str(), |d| d.name);
                let label = if name == cost.label {
                    cost.label.clone()
                } else {
                    format!("{} ({name})", cost.label)
                };
                if is_top {
                    ui.label(RichText::new(label).color(warn).strong());
                } else {
                    ui.label(label);
                }
                ui.label(units(cost));
                ui.label(duration(cost.busy));
                let fraction = if total > Duration::ZERO {
                    (cost.busy.as_secs_f64() / total.as_secs_f64()) as f32
                } else {
                    0.0
                };
                let bar = egui::ProgressBar::new(fraction)
                    .desired_width(90.0)
                    .text(format!("{:.0}%", fraction * 100.0));
                ui.add(if is_top { bar.fill(warn) } else { bar });
                ui.label(cost.per_unit().map_or_else(|| "–".into(), duration));
                ui.end_row();
            }
        });
    ui.weak(
        "Time spent inside each module, its line-parallel work included. The modules run at \
         the same time, so their times add up to more than the run took; the busiest one sets \
         the pace.",
    );
}

fn units(cost: &NodeCost) -> String {
    match (cost.units_in, cost.units_out) {
        (0, out) => format!("{out} out"),
        (n, 0) => format!("{n} in"),
        (n, out) if n == out => n.to_string(),
        (n, out) => format!("{n} → {out}"),
    }
}

/// `850 µs`, `12.3 ms`, `4.56 s`, `2:05`.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 1e-3 {
        format!("{:.0} µs", s * 1e6)
    } else if s < 1.0 {
        format!("{:.1} ms", s * 1e3)
    } else if s < 60.0 {
        format!("{s:.2} s")
    } else {
        let s = s.round() as u64;
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(Duration::from_micros(850)), "850 µs");
        assert_eq!(duration(Duration::from_micros(12_340)), "12.3 ms");
        assert_eq!(duration(Duration::from_millis(4_560)), "4.56 s");
        assert_eq!(duration(Duration::from_secs(125)), "2:05");
    }
}
