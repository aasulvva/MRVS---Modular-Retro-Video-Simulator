//! `mrvs render`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use indicatif::{ProgressBar, ProgressStyle};
use mrvs_core::graph::{BuildOptions, Progress, RunOptions};
use mrvs_core::module::{PathRole, TimeRange};

use crate::PipelineArgs;
use crate::pipeline::{paths, prepare};
use crate::registry::registry;

pub struct RenderArgs {
    pub range: Option<TimeRange>,
    pub threads: Option<usize>,
    pub overwrite: bool,
}

pub fn render(args: &PipelineArgs, render: &RenderArgs) -> Result<(), String> {
    let registry = registry();
    let graph = prepare(args, &registry)?;
    let inputs = paths(&graph, &registry, PathRole::Input);
    // Configuring creates no files, so the outputs can be checked against what the modules will
    // write (an audio sidecar included).
    let pipeline = graph
        .build_with(
            &registry,
            &BuildOptions {
                range: render.range,
            },
        )
        .map_err(|e| e.to_string())?;
    for notice in pipeline.notices() {
        eprintln!("warning: {notice}");
    }
    let outputs = pipeline.output_files();
    let mut before = Vec::new();
    for output in &outputs {
        if inputs.iter().any(|input| same_file(input, output)) {
            return Err(format!(
                "{} is also the input; write to another file",
                output.display()
            ));
        }
        let modified = std::fs::metadata(output).and_then(|m| m.modified()).ok();
        if output.exists() && !render.overwrite {
            return Err(format!(
                "{} already exists; pass -y to overwrite it",
                output.display()
            ));
        }
        before.push((output.clone(), output.exists(), modified));
    }

    let bar = ProgressBar::new_spinner();
    bar.set_style(spinner_style());
    let progress_bar = bar.clone();
    let mut options = RunOptions {
        progress: Some(Arc::new(move |p: Progress| {
            if let Some(total) = p.source_total {
                if progress_bar.length() != Some(total) {
                    progress_bar.set_length(total);
                    progress_bar.set_style(bar_style());
                }
            }
            progress_bar.set_position(p.sink_units);
        })),
        ..RunOptions::default()
    };
    if let Some(threads) = render.threads {
        options.threads = threads;
    }
    let started = Instant::now();
    let result = pipeline.run(&options);
    bar.finish_and_clear();
    let report = match result {
        Ok(report) => report,
        Err(err) => {
            remove_partial(&before);
            return Err(err.to_string());
        }
    };
    let secs = started.elapsed().as_secs_f64();
    let names: Vec<String> = outputs.iter().map(|p| p.display().to_string()).collect();
    println!(
        "Rendered {} frame{} to {} in {secs:.1} s ({:.1} fps)",
        report.source_units,
        if report.source_units == 1 { "" } else { "s" },
        if names.is_empty() {
            "the pipeline's outputs".to_string()
        } else {
            names.join(", ")
        },
        report.source_units as f64 / secs.max(1e-9)
    );
    Ok(())
}

/// Deletes outputs a failed run created or started rewriting, so no truncated file is left
/// looking like a result.
fn remove_partial(before: &[(PathBuf, bool, Option<SystemTime>)]) {
    for (path, existed, modified) in before {
        let now = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if path.exists() && (!existed || now != *modified) {
            match std::fs::remove_file(path) {
                Ok(()) => eprintln!("removed the incomplete {}", path.display()),
                Err(e) => eprintln!("warning: couldn't remove {}: {e}", path.display()),
            }
        }
    }
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn bar_style() -> ProgressStyle {
    ProgressStyle::with_template(
        "{spinner} [{elapsed_precise}] {wide_bar} {pos}/{len} frames  {per_sec}  ETA {eta}",
    )
    .expect("valid template")
}

fn spinner_style() -> ProgressStyle {
    ProgressStyle::with_template("{spinner} [{elapsed_precise}] {pos} frames  {per_sec}")
        .expect("valid template")
}
