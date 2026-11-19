//! The module palette: every module type by category, searchable.

use egui::Ui;
use mrvs_core::module::{Category, ModuleDescriptor, Registry};

/// A category's heading.
pub fn category_name(category: Category) -> &'static str {
    match category {
        Category::Input => "Input",
        Category::Signal => "Signal",
        Category::Converter => "Converter",
        Category::Camera => "Camera",
        Category::Format => "Format",
        Category::Output => "Output",
        Category::Utility => "Utility",
    }
}

/// Whether a module type matches the search text (name, type id or description; every word).
pub fn matches(descriptor: &ModuleDescriptor, search: &str) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        descriptor.name,
        descriptor.type_id,
        category_name(descriptor.category),
        descriptor.description
    )
    .to_lowercase();
    search
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

/// The palette's state.
#[derive(Default)]
pub struct Palette {
    search: String,
}

impl Palette {
    /// Shows the palette; returns the type the user clicked.
    pub fn show(&mut self, ui: &mut Ui, registry: &Registry) -> Option<&'static str> {
        ui.heading("Modules");
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text("Search")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        let found: Vec<&ModuleDescriptor> = registry
            .iter()
            .filter(|d| matches(d, &self.search))
            .collect();
        let mut chosen = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            if found.is_empty() {
                ui.weak("No module matches.");
            }
            let mut rest = found.as_slice();
            while let Some(first) = rest.first() {
                let n = rest
                    .iter()
                    .take_while(|d| d.category == first.category)
                    .count();
                let (group, tail) = rest.split_at(n);
                rest = tail;
                egui::CollapsingHeader::new(category_name(first.category))
                    .default_open(true)
                    // Searching opens every category that has a match.
                    .open((!self.search.is_empty()).then_some(true))
                    .show(ui, |ui| {
                        for d in group {
                            let button = egui::Button::new(d.name)
                                .frame(false)
                                .min_size(egui::vec2(ui.available_width(), 0.0));
                            if ui
                                .add(button)
                                .on_hover_text(format!("{}\n\n{}", d.description, d.type_id))
                                .clicked()
                            {
                                chosen = Some(d.type_id);
                            }
                        }
                    });
            }
        });
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_every_word() {
        let r = mrvs_frontend::registry();
        let vhs = r.get("format.vhs").unwrap();
        assert!(matches(vhs, ""));
        assert!(matches(vhs, "vhs"));
        assert!(matches(vhs, "FORMAT vhs"));
        assert!(!matches(vhs, "vhs dvd"));
        let found: Vec<_> = r
            .iter()
            .filter(|d| matches(d, "output"))
            .map(|d| d.type_id)
            .collect();
        assert!(found.contains(&"output.video_file") && found.contains(&"output.raw_digital"));
    }
}
