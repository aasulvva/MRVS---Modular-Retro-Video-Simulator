//! The real app, driven by clicks and keys through `egui_kittest` (no window).
//!
//! Tests run in `crates/mrvs-gui`, not the repository root, which is how a relative
//! `examples/…` argument goes missing.

use std::path::PathBuf;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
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

/// Steps the app (in real time: the live check and renders run on threads) until `done`.
fn wait_until(harness: &mut Harness<'_, MrvsApp>, what: &str, done: impl Fn(&MrvsApp) -> bool) {
    let start = std::time::Instant::now();
    while !done(harness.state()) {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(120),
            "timed out waiting for {what}"
        );
        harness.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    harness.run_steps(2);
}

/// A scratch directory for this test process.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mrvs-gui-app-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The text field in the row labelled `label`: the nearest one to its right.
fn field_rect(harness: &Harness<'_, MrvsApp>, label: &str) -> egui::Rect {
    let row = harness.get_by_label(label).rect();
    harness
        .get_all_by_role(egui::accesskit::Role::TextInput)
        .map(|f| f.rect())
        .filter(|r| (r.center().y - row.center().y).abs() < row.height() && r.left() > row.right())
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap_or_else(|| panic!("no field in the row {label}"))
}

/// Clicks the text field in the row labelled `label` and types `text` into it.
fn type_into(harness: &mut Harness<'_, MrvsApp>, label: &str, text: &str) {
    let rect = field_rect(harness, label);
    click_at(harness, rect.center());
    harness.event(egui::Event::Text(text.to_string()));
    harness.run_steps(2);
}

#[test]
fn the_live_check_finds_what_only_a_build_finds() {
    // Complete as a graph, but its input file isn't set: only building it finds that.
    let mut harness = app(Some("examples/vhs-sp-x264.json"));
    wait_until(&mut harness, "the check", |app| app.live_check().is_some());
    let error = harness.state().live_check().unwrap().error.clone();
    assert!(
        error
            .as_deref()
            .unwrap_or_default()
            .contains("no input file"),
        "{error:?}"
    );
    harness.get_by_label_contains("Can't render:");

    // The bars need no input; with an output file set, it's ready.
    let dir = scratch("check");
    let examples = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/bars-x264.json");
    let json = std::fs::read_to_string(examples)
        .unwrap()
        .replace(r#""path": """#, r#""path": "bars.mkv""#);
    std::fs::write(dir.join("bars.json"), json).unwrap();
    let mut harness = app(Some(dir.join("bars.json").to_str().unwrap()));
    wait_until(&mut harness, "the check", |app| app.live_check().is_some());
    assert_eq!(harness.state().live_check().unwrap().error, None);
    harness.get_by_label("✔ Ready to render");
    assert!(!dir.join("bars.mkv").exists(), "checking writes nothing");
}

/// The render window's Render button (the menu and the window's title say "Render" too).
fn click_render(harness: &mut Harness<'_, MrvsApp>) {
    let rect = harness
        .get_all_by_label("Render")
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("a Render button");
    click_at(harness, rect.center());
}

#[test]
fn rendering_from_the_render_window() {
    let output = scratch("render").join("bars.mkv");
    let _ = std::fs::remove_file(&output);

    let bars = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/bars-x264.json");
    let mut harness = app(Some(bars));
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::R);
    harness.run_steps(3);
    assert!(harness.state().render_dialog().open);

    // The output field edits the document (so a save keeps it).
    type_into(
        &mut harness,
        "Output: Output",
        &output.display().to_string(),
    );
    type_into(&mut harness, "Range", "0..0.2");
    let stored = |app: &MrvsApp| {
        let graph = app.document().graph();
        let (_, out) = graph
            .nodes()
            .find(|(_, n)| n.type_id == "output.video_file")
            .unwrap();
        out.params.path("path").map(|p| p.to_path_buf())
    };
    assert_eq!(stored(harness.state()), Some(output.clone()));

    // Render is enabled once the check has seen the output file.
    wait_until(&mut harness, "the check", |app| {
        app.live_check().is_some_and(|c| c.error.is_none())
    });
    click_render(&mut harness);
    wait_until(&mut harness, "the render", |app| {
        app.render_dialog().outcome().is_some()
    });
    let (lines, error) = harness.state().render_dialog().outcome().unwrap();
    assert!(!error, "{lines:?}");
    assert!(lines[0].starts_with("Rendered 5 frames to "), "{lines:?}");
    assert!(output.exists());
    // Its Details: what each module cost.
    let costs = harness.state().render_dialog().costs();
    let labels: Vec<&str> = costs.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels.len(), 2, "{labels:?}");
    assert!(costs.iter().all(|c| c.calls > 0));
    harness.get_by_label("Details").click();
    harness.run_steps(3);
    harness.get_by_label_contains("Bottleneck: ");

    // Again: it asks before overwriting.
    click_render(&mut harness);
    harness.get_by_label("These files exist and will be overwritten:");
    harness.get_by_label("Cancel").click();
    harness.run_steps(2);
    assert!(
        harness
            .query_by_label("These files exist and will be overwritten:")
            .is_none()
    );

    // A new seed from the window's dice is the pipeline's, and the side panel's field shows it.
    let before = harness.state().document().graph().seed();
    let dice = harness
        .get_all_by_label("🎲")
        .map(|n| n.rect())
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .expect("the window's dice");
    click_at(&mut harness, dice.center());
    let seed = harness.state().document().graph().seed();
    assert_ne!(seed, before);
    let panel_label = harness
        .get_all_by_label("Seed")
        .map(|n| n.rect())
        .max_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap();
    let shown: Vec<String> = harness
        .get_all_by_role(egui::accesskit::Role::TextInput)
        .filter(|f| (f.rect().center().y - panel_label.center().y).abs() < panel_label.height())
        .filter(|f| f.rect().left() > panel_label.right())
        .filter_map(|f| f.value())
        .collect();
    assert_eq!(shown, vec![seed.to_string()]);
}

/// Picks `option` in the drop-down of the parameter named `name`.
fn choose(harness: &mut Harness<'_, MrvsApp>, name: &str, option: &str) {
    harness
        .get_all_by_label(name)
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::ComboBox)
        .unwrap_or_else(|| panic!("no drop-down {name}"))
        .click();
    harness.run_steps(2);
    harness.get_by_label(option).click();
    harness.run_steps(3);
}

#[test]
fn settings_follow_the_modes() {
    let examples = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/vhs-sp-x264.json"
    );
    let mut harness = app(Some(examples));

    // The DAC's settings show only in DAC mode, and the mode shows on the node.
    click_node(&mut harness, "Source");
    assert!(
        harness.query_by_label("DAC pixels").is_none(),
        "pure analog"
    );
    let modes = |h: &Harness<'_, MrvsApp>| {
        h.get_all_by_label_contains(" · ")
            .filter_map(|n| n.accesskit_node().value())
            .collect::<Vec<_>>()
    };
    assert!(
        modes(&harness).iter().any(|m| m.contains("Pure analog")),
        "{:?}",
        modes(&harness)
    );
    choose(&mut harness, "Horizontal", "DAC (pixels at a dot clock)");
    harness.get_by_label("DAC pixels");
    assert!(harness.query_by_label("Custom DAC width").is_none());
    assert!(
        modes(&harness)
            .iter()
            .any(|m| m.contains("DAC (pixels at a dot clock) · 320 px")),
        "{:?}",
        modes(&harness)
    );

    // ProRes's settings show with ProRes; an x264 profile is reset when the codec changes,
    // with a note, in the same undo step.
    click_node(&mut harness, "Output");
    assert!(harness.query_by_label("Quantiser scale").is_none());
    choose(&mut harness, "Profile", "H.264 High (4:2:0 8-bit)");
    harness.run_steps(3);
    choose(&mut harness, "Codec", "Apple ProRes (prores_ks)");
    harness.get_by_label("Quantiser scale");
    let output = node_id(&harness, "Output");
    let value = |h: &Harness<'_, MrvsApp>, id: &str| {
        h.state()
            .document()
            .graph()
            .node(output)
            .unwrap()
            .params
            .enum_id(id)
            .to_string()
    };
    assert_eq!(value(&harness, "profile"), "auto");
    let note = harness
        .state()
        .status_message()
        .unwrap_or_default()
        .to_string();
    assert!(note.contains("Profile reset to"), "{note}");
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    harness.run_steps(3);
    assert_eq!(value(&harness, "codec"), "x264");
    assert_eq!(value(&harness, "profile"), "h264_high");
}

#[test]
fn ports_show_the_negotiated_formats() {
    let dir = scratch("formats");
    let example = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/pal-to-ntsc-analog-x264.json"
    );
    let json = std::fs::read_to_string(example)
        .unwrap()
        .replace(r#""path": """#, r#""path": "out.mkv""#);
    std::fs::write(dir.join("p.json"), json).unwrap();
    let mut harness = app(Some(dir.join("p.json").to_str().unwrap()));
    wait_until(&mut harness, "the check", |app| app.live_check().is_some());
    assert_eq!(harness.state().live_check().unwrap().error, None);
    harness.run_steps(2);
    // The pattern's output and the converter's input, as they were negotiated.
    assert_eq!(harness.get_all_by_label("625 PAL composite").count(), 2);
    assert_eq!(harness.get_all_by_label("525 NTSC-M composite").count(), 2);

    // The side panel has them in full.
    click_node(&mut harness, "Converter");
    harness.get_by_label("Signals");
    assert!(harness.get_all_by_label("In: in").count() >= 1);

    // They can be turned off.
    harness.get_by_label("View").click();
    harness.run_steps(2);
    harness.get_by_label("Port formats").click();
    harness.run_steps(3);
    assert_eq!(
        harness.get_all_by_label("625 PAL composite").count(),
        1,
        "the panel's"
    );
}

/// The VHS SP example with a test pattern for its source, so it previews without a file. Its
/// audio is analog, as the analog video source's is.
fn pattern_pipeline() -> PathBuf {
    let example = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/vhs-sp-x264.json"
    );
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(example).unwrap()).unwrap();
    let source = &mut json["nodes"][0];
    source["type"] = "input.analog_test_pattern".into();
    source["params"] = serde_json::json!({ "standard": "625", "system": "pal", "duration_s": 1.0 });
    let path = scratch("preview").join("pattern.json");
    std::fs::write(&path, json.to_string()).unwrap();
    path
}

/// Clicking a node previews it; the keys step through its frames and fields.
#[test]
fn the_preview_shows_the_selected_node() {
    let file = pattern_pipeline();
    let mut harness = app(Some(file.to_str().unwrap()));
    click_node(&mut harness, "VHS");
    let vhs = node_id(&harness, "VHS");
    wait_until(&mut harness, "the VHS preview", |app| {
        let panel = app.preview_panel();
        assert!(
            panel.preview().error().is_none(),
            "{:?}",
            panel.preview().error()
        );
        panel.previewed() == Some(vhs) && panel.is_current()
    });
    let info = harness
        .state()
        .preview_panel()
        .preview()
        .info()
        .unwrap()
        .clone();
    assert_eq!(info.frames, Some(25));
    assert_eq!(info.fields_per_frame, 2);
    harness.get_by_label("Cost");

    // The keys, with the pointer over the picture: a frame on, then a field.
    let timeline = harness.get_by_label("⏮").rect();
    harness.hover_at(timeline.center() - egui::vec2(0.0, 80.0));
    harness.key_press(egui::Key::ArrowRight);
    harness.run_steps(2);
    assert_eq!(harness.state().preview_panel().frame(), (1, None));
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
    harness.run_steps(2);
    assert_eq!(harness.state().preview_panel().frame(), (1, Some(1)));
    wait_until(&mut harness, "frame 1's second field", |app| {
        app.preview_panel().is_current()
    });

    // The output shows what feeds it: the ADC's frames.
    click_node(&mut harness, "Output");
    wait_until(&mut harness, "the output's preview", |app| {
        app.preview_panel().is_current()
    });
    harness.get_by_label("Output (its input)");
}

/// A node with audio gets meters beside its picture (#228), and an audio port can be previewed:
/// its waveform, a block a frame, no longer refused.
#[test]
fn the_preview_meters_audio_and_shows_an_audio_port() {
    let file = pattern_pipeline();
    let mut harness = app(Some(file.to_str().unwrap()));
    click_node(&mut harness, "VHS");
    wait_until(&mut harness, "the VHS preview with its audio", |app| {
        let panel = app.preview_panel();
        let (frame, _) = panel.frame();
        panel.is_current()
            && panel
                .preview()
                .audio(frame)
                .first()
                .is_some_and(|v| !v.blocks.is_empty())
    });
    harness.run_steps(2);
    harness.get_by_label("Audio levels");
    harness.get_by_label("VHS: audio");

    // The port drop-down has no label: it reads the port shown.
    harness
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| n.accesskit_node().value().as_deref() == Some("out"))
        .expect("the port drop-down")
        .click();
    harness.run_steps(2);
    // The port in the list, not the port of the same name on the node.
    harness
        .get_all_by_label("audio")
        .last()
        .expect("the audio port in the list")
        .click();
    harness.run_steps(3);
    wait_until(&mut harness, "the VHS audio port's preview", |app| {
        let preview = app.preview_panel().preview();
        assert!(preview.error().is_none(), "{:?}", preview.error());
        let (frame, _) = app.preview_panel().frame();
        preview.audio_target() && preview.has(frame)
    });
    harness.run_steps(2);
    assert!(harness.state().preview_panel().preview().error().is_none());
}

/// The scopes draw what the picture shows; a click on the picture picks their line; the full
/// raster shows the analog signal; A/B keeps one node and shows another beside it.
#[test]
fn the_scopes_raster_and_compare() {
    let file = pattern_pipeline();
    let mut harness = app(Some(file.to_str().unwrap()));
    click_node(&mut harness, "VHS");
    let vhs = node_id(&harness, "VHS");
    wait_until(&mut harness, "the VHS preview", |app| {
        app.preview_panel().is_current()
    });

    // Both scopes on.
    for label in ["Waveform", "Vectorscope"] {
        harness.get_by_label(label).click();
        harness.run_steps(2);
    }
    let drawn = |app: &MrvsApp| app.preview_panel().scopes.drawn();
    wait_until(&mut harness, "the scopes", |app| {
        let [w, v, _] = drawn(app);
        w.is_some() && v.is_some()
    });
    let [w, v, _] = drawn(harness.state());
    assert_eq!(w, Some(Ok(())));
    assert_eq!(v, Some(Ok(())), "PAL composite off the tape has vectors");
    harness.get_by_label("±V");

    // A click in the middle of the picture: a line of the first field's picture.
    let timeline = harness.get_by_label("⏮").rect();
    let toolbar = harness.get_by_label("Fields").rect();
    let column = harness
        .get_all_by_label("Waveform")
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap();
    let centre = egui::pos2(
        (timeline.left() + column.left()) / 2.0,
        (toolbar.bottom() + timeline.top()) / 2.0,
    );
    click_at(&mut harness, centre);
    let line = harness.state().preview_panel().scopes.line;
    assert!(
        line.is_some_and(|l| (100..=500).contains(&l)),
        "picked {line:?}"
    );
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert_eq!(harness.state().preview_panel().scopes.line, None);

    // The full raster.
    harness
        .get_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| n.value().as_deref() == Some("Picture"))
        .expect("the view drop-down")
        .click();
    harness.run_steps(2);
    harness.get_by_label("Full raster").click();
    harness.run_steps(2);
    wait_until(&mut harness, "the raster", |app| drawn(app)[2].is_some());
    assert_eq!(drawn(harness.state())[2], Some(Ok(())));
    click_at(&mut harness, centre);
    assert!(harness.state().preview_panel().scopes.line.is_some());

    // A/B: VHS kept as B, the encoder as A.
    harness.get_by_label("A/B").click();
    harness.run_steps(2);
    assert_eq!(harness.state().preview_panel().compared(), Some(vhs));
    click_node(&mut harness, "Encoder");
    let encoder = node_id(&harness, "Encoder");
    wait_until(&mut harness, "A and B", |app| {
        let p = app.preview_panel();
        p.previewed() == Some(encoder) && p.is_current() && p.compare_is_current()
    });
    harness.get_by_label("B: VHS");
}

/// #142: a damage setting's tooltip says what it looks like and its cause, and its value guide
/// is a row of ticks under the slider: hovering one says what that value looks like, clicking
/// it sets the value.
#[test]
fn the_guide_shows_under_the_slider_and_in_the_tooltip() {
    let examples = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/vhs-sp-x264.json"
    );
    let mut harness = app(Some(examples));
    click_node(&mut harness, "VHS");
    let vhs = node_id(&harness, "VHS");
    assert_eq!(harness.state().selection(), vec![vhs]);
    // Tall enough for the whole panel.
    harness.set_size(egui::vec2(1600.0, 2400.0));
    harness.run_steps(3);

    // The name is in the first column of the slider's row (its text isn't its accessible label).
    let slider = harness
        .get_all_by_label("Head clog")
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Slider)
        .expect("the Head clog slider")
        .rect();
    harness.hover_at(egui::pos2(slider.left() - 140.0, slider.center().y));
    harness.run_steps(3);
    harness.get_by_label_contains("Looks like: Bursts of about half a second");
    harness.get_by_label_contains("Cause: Oxide shed from the tape");
    harness.get_by_label_contains("0.05: about every 10 s");

    // The ticks: the strip under the slider, labelled by the parameter's name too.
    let strip = harness
        .get_all_by_label("Head clog")
        .map(|n| n.rect())
        .find(|r| r.height() < 10.0)
        .expect("the guide's ticks under the Head clog slider");
    let radius = 18.0 / 2.5;
    let at = |v: f32| {
        egui::pos2(
            strip.left() + radius + (strip.width() - 2.0 * radius) * v,
            strip.center().y,
        )
    };
    harness.hover_at(at(0.3));
    harness.run_steps(3);
    harness.get_by_label_contains("every couple of seconds: snowy a third of the time");
    click_at(&mut harness, at(0.3));
    let clog = harness
        .state()
        .document()
        .graph()
        .node(vhs)
        .unwrap()
        .params
        .f64("clog");
    assert_eq!(clog, 0.3, "clicking a tick sets its value");
}

/// #142 part 2: Simple mode. A node with macros switches to Simple, where a level is one click
/// (one undo step) and the detailed parameters follow; switching back and forth changes nothing
/// in the document.
#[test]
fn simple_mode_sets_a_level() {
    let examples = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/vhs-sp-x264.json"
    );
    let mut harness = app(Some(examples));
    click_node(&mut harness, "VHS");
    let vhs = node_id(&harness, "VHS");
    assert_eq!(harness.state().selection(), vec![vhs]);
    harness.set_size(egui::vec2(1600.0, 1400.0));
    harness.run_steps(3);
    let saved = harness.state().document().graph().clone();
    let params = |h: &Harness<'_, MrvsApp>| {
        h.state()
            .document()
            .graph()
            .node(vhs)
            .unwrap()
            .params
            .clone()
    };

    harness.get_by_label("Simple").click();
    harness.run_steps(3);
    assert!(
        harness.query_by_label("Dropouts").is_none(),
        "Simple hides the detailed sliders"
    );
    harness.get_by_label("Tape speed");
    assert_eq!(
        harness.state().document().graph(),
        &saved,
        "switching changes nothing"
    );
    assert!(!harness.state().document().is_dirty());

    // Tape condition's buttons: the first "5" under its name.
    let name = harness.get_by_label("Tape condition").rect();
    let five = harness
        .get_all_by_label("5")
        .map(|n| n.rect())
        .filter(|r| r.top() > name.bottom())
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("Tape condition's level 5");
    click_at(&mut harness, five.center());
    let p = params(&harness);
    assert_eq!(
        (p.f64("dropouts"), p.f64("noise")),
        (25.0, 3.0),
        "level 5 sets the tape"
    );
    harness.get_by_label("5: Shedding");
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    harness.run_steps(3);
    assert_eq!(
        params(&harness),
        saved.node(vhs).unwrap().params,
        "one undo step"
    );

    harness.get_by_label("Detailed").click();
    harness.run_steps(3);
    assert!(
        harness.query_all_by_label("Dropouts").next().is_some(),
        "Detailed shows the sliders again"
    );
    assert_eq!(harness.state().document().graph(), &saved);
}
