//! The real app, driven by clicks and keys through `egui_kittest` (no window).
//!
//! Tests run in `crates/mrvs-gui`, not the repository root, which is how a relative
//! `examples/…` argument goes missing.

use std::path::PathBuf;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mrvs_core::graph::NodeId;
use mrvs_gui::app::MrvsApp;

fn app(file: Option<&str>) -> Harness<'static, MrvsApp> {
    let file = file.map(PathBuf::from);
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .build_eframe(move |cc| MrvsApp::new(cc, file));
    harness.run_steps(4);
    harness
}

/// The node labelled `label` in the graph (not the palette entry of the same name).
fn node_id(harness: &Harness<'_, MrvsApp>, label: &str) -> NodeId {
    harness
        .state()
        .document()
        .graph()
        .nodes()
        .find(|(_, n)| n.label == label)
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no node {label}"))
}

/// The node editor's layer (`graph_view::SNARL_ID`).
fn editor_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Background, egui::Id::new("mrvs-pipeline"))
}

/// Clicks at a screen position.
fn click_at(harness: &mut Harness<'_, MrvsApp>, pos: egui::Pos2) {
    harness.hover_at(pos);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    harness.run_steps(3);
}

/// The screen rect of the header label of the graph node labelled `label`. Accesskit reports
/// the editor's widgets in graph coordinates, before snarl's pan and zoom, so of the labels
/// with that text (the palette has some too) it's the one at the node's stored position, mapped
/// to the screen through the editor layer's transform.
fn node_header(harness: &Harness<'_, MrvsApp>, label: &str) -> egui::Rect {
    let id = node_id(harness, label);
    let [x, y] = harness
        .state()
        .document()
        .graph()
        .node(id)
        .unwrap()
        .position
        .expect("placed");
    let at = egui::pos2(x, y);
    let to_screen = harness
        .ctx
        .layer_transform_to_global(editor_layer())
        .expect("the editor has a transform");
    let rect = harness
        .get_all_by_label(label)
        .map(|n| n.rect())
        .min_by(|a, b| a.min.distance(at).total_cmp(&b.min.distance(at)))
        .unwrap_or_else(|| panic!("no label {label}"));
    assert!(
        rect.min.distance(at) < 80.0,
        "{label}'s header isn't near its node"
    );
    to_screen * rect
}

/// Clicks the header of the graph node labelled `label`.
fn click_node(harness: &mut Harness<'_, MrvsApp>, label: &str) {
    let pos = node_header(harness, label).center();
    click_at(harness, pos);
}

#[test]
fn an_example_opens_from_any_directory() {
    assert!(!PathBuf::from("examples/vhs-sp-x264.json").exists());
    let harness = app(Some("examples/vhs-sp-x264.json"));
    assert_eq!(harness.state().document().graph().nodes().count(), 5);
}

#[test]
fn a_missing_file_says_so() {
    let harness = app(Some("no/such/pipeline.json"));
    assert_eq!(harness.state().document().graph().nodes().count(), 0);
    harness.get_by_label("Couldn't open the pipeline");
    let full = std::path::absolute("no/such/pipeline.json").unwrap();
    let shown = harness
        .get_all_by_label_contains(&full.display().to_string())
        .count();
    assert!(shown > 0, "the dialog names the full path");
}

#[test]
fn clicking_a_node_shows_its_parameters() {
    let examples = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/vhs-sp-x264.json"
    );
    let mut harness = app(Some(examples));
    assert!(harness.query_by_label("Tape speed").is_none());

    click_node(&mut harness, "VHS");
    let vhs = node_id(&harness, "VHS");
    assert_eq!(harness.state().selection(), vec![vhs]);
    harness.get_by_label("Tape speed");

    // Change a setting through the panel, then undo it.
    let hq = |h: &Harness<'_, MrvsApp>| {
        h.state()
            .document()
            .graph()
            .node(vhs)
            .unwrap()
            .params
            .bool("hq")
    };
    assert!(!hq(&harness));
    let row = harness.get_by_label("VHS HQ").rect();
    harness
        .get_all_by_role(egui::accesskit::Role::CheckBox)
        .find(|c| (c.rect().center().y - row.center().y).abs() < row.height())
        .expect("the HQ checkbox, in the label's row")
        .click();
    harness.run_steps(3);
    assert!(hq(&harness), "the checkbox sets the parameter");
    assert!(harness.state().document().is_dirty());
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    harness.run_steps(3);
    assert!(!hq(&harness), "Ctrl+Z undoes it");

    // Until the view is panned or zoomed, it's fitted again when the editor's area changes,
    // here by the window shrinking: every node stays on screen.
    harness.set_size(egui::vec2(1000.0, 700.0));
    harness.run_steps(3);
    let panel = harness.get_by_label("Tape speed").rect().left();
    for label in ["Source", "Encoder", "VHS", "ADC", "Output"] {
        let header = node_header(&harness, label);
        assert!(
            header.right() < panel,
            "{label} at {header:?} is under the panel at {panel}"
        );
    }

    // Another node, then the empty background.
    click_node(&mut harness, "Encoder");
    let encoder = node_id(&harness, "Encoder");
    assert_eq!(harness.state().selection(), vec![encoder]);
    let above = node_header(&harness, "Encoder").center() - egui::vec2(0.0, 100.0);
    click_at(&mut harness, above);
    assert!(harness.state().selection().is_empty());
    assert!(harness.query_by_label("Tape speed").is_none());
}

#[test]
fn the_examples_menu_opens_an_example() {
    let mut harness = app(None);
    harness.get_by_label("File").click();
    harness.run_steps(2);
    // A submenu's label ends in an arrow.
    harness.get_by_label_contains("Examples").hover();
    harness.run_steps(2);
    harness.get_by_label("VHS SP, PAL composite").click();
    harness.run_steps(3);
    assert_eq!(harness.state().document().graph().nodes().count(), 5);
}
