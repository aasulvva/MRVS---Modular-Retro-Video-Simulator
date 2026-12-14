//! `mrvs render`.

use std::sync::Arc;

use indicatif::{ProgressBar, ProgressStyle};
use mrvs_core::graph::{CancelToken, Progress};
use mrvs_core::module::TimeRange;
use mrvs_frontend::registry;
use mrvs_frontend::render::{RenderOptions, prepare as build};

use crate::PipelineArgs;
use crate::pipeline::prepare;

pub struct RenderArgs {
    pub range: Option<TimeRange>,
    pub threads: Option<usize>,
    pub overwrite: bool,
}

pub fn render(args: &PipelineArgs, render: &RenderArgs) -> Result<(), String> {
    let registry = registry();
    let graph = prepare(args, &registry)?;
    // Configuring creates no files, so the outputs can be checked against what the modules will
    // write (an audio sidecar included).
    let prepared = build(
        &graph,
        &registry,
        &RenderOptions {
            range: render.range,
            threads: render.threads,
        },
    )?;
    for notice in &prepared.notices {
        eprintln!("warning: {notice}");
    }
    if let Some(existing) = prepared.existing().first().filter(|_| !render.overwrite) {
        return Err(format!(
            "{} already exists; pass -y to overwrite it",
            existing.display()
        ));
    }

    let bar = ProgressBar::new_spinner();
    bar.set_style(spinner_style());
    let progress_bar = bar.clone();
    let progress = Arc::new(move |p: Progress| {
        if let Some(total) = p.source_total
            && progress_bar.length() != Some(total)
        {
            progress_bar.set_length(total);
            progress_bar.set_style(bar_style());
        }
        progress_bar.set_position(p.sink_units);
    });
    let result = prepared.run(Some(progress), CancelToken::new());
    bar.finish_and_clear();
    match result {
        Ok(rendered) => {
            println!("{}", rendered.summary());
            for line in rendered.audio_lines() {
                println!("{line}");
            }
            Ok(())
        }
        Err(failed) => {
            for line in failed.cleanup_messages() {
                eprintln!("{line}");
            }
            Err(failed.error)
        }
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
