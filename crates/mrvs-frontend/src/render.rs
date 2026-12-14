//! Rendering a pipeline the same way from both front ends: build it, check the files it will
//! write, run it, and remove what a failed run left behind.
//!
//! [`prepare`] builds the pipeline (configuring creates no files), so the caller can show its
//! notices and the files it will write before anything happens; [`Prepared::run`] runs it. Stored
//! relative paths must already be resolved ([`crate::paths::resolve_relative`]).
//!
//! The audio the sinks receive is measured on the way ([`crate::audio_level`]): a render reports
//! each output's peak, samples at full scale and loudness ([`Rendered::audio_lines`]). Audio an
//! output copies from a file is outside the graph and isn't measured.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use mrvs_core::graph::exec::ProgressFn;
use mrvs_core::graph::{
    BuildOptions, CancelToken, Graph, NodeId, Notice, Pipeline, RunError, RunOptions, RunReport,
    RunStats, TapFn,
};
use mrvs_core::module::{PathRole, Registry, TimeRange};
use mrvs_core::signal::{Signal, SignalKind};

use crate::audio_level::{LevelMeter, LevelSummary, Scale, Verdict, limits_for};
use crate::paths::paths;

/// How to render.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    /// Render only this part of the input.
    pub range: Option<TimeRange>,
    /// Worker threads for the modules (`None`: one per CPU).
    pub threads: Option<usize>,
}

/// A built pipeline, checked and ready to run.
pub struct Prepared {
    pipeline: Pipeline,
    threads: Option<usize>,
    /// What the modules will convert that their parameters didn't spell out.
    pub notices: Vec<Notice>,
    /// Every file the run will write.
    pub outputs: Vec<PathBuf>,
    /// Each output: whether it existed, and when it was last modified, before the run.
    before: Vec<(PathBuf, bool, Option<SystemTime>)>,
    /// The audio going into the sinks: each tap's label and meter.
    audio: Vec<(String, Arc<Mutex<LevelMeter>>)>,
}

/// The audio ports the sinks read (nodes with no outputs, on their audio inputs), each once,
/// labelled by the first sink that reads it: `Output audio`.
fn sink_audio(graph: &Graph, registry: &Registry) -> Vec<((NodeId, usize), String)> {
    let mut taps: Vec<((NodeId, usize), String)> = Vec::new();
    for (id, node) in graph.nodes() {
        let Ok(module) = registry.instantiate(&node.type_id, &node.params) else {
            continue;
        };
        let ports = module.ports();
        if !ports.outputs.is_empty() {
            continue;
        }
        for e in graph.edges().iter().filter(|e| e.to == id) {
            let Some(port) = ports.inputs.get(e.to_port) else {
                continue;
            };
            let audio = matches!(
                port.kind,
                SignalKind::DigitalAudio | SignalKind::AnalogAudio
            );
            if audio && !taps.iter().any(|(t, _)| *t == (e.from, e.from_port)) {
                taps.push((
                    (e.from, e.from_port),
                    format!("{} {}", node.label, port.name),
                ));
            }
        }
    }
    taps
}

/// Builds `graph` and checks that none of its output files is one of its inputs. Nothing is
/// written. Whether outputs already exist is the caller's to check ([`Prepared::existing`]).
pub fn prepare(
    graph: &Graph,
    registry: &Registry,
    options: &RenderOptions,
) -> Result<Prepared, String> {
    let inputs = paths(graph, registry, PathRole::Input);
    let taps = sink_audio(graph, registry);
    let ports: Vec<(NodeId, usize)> = taps.iter().map(|(t, _)| *t).collect();
    // The meters are made once the formats are known; units only arrive when the run starts.
    let meters: Arc<Vec<OnceLock<Arc<Mutex<LevelMeter>>>>> =
        Arc::new(ports.iter().map(|_| OnceLock::new()).collect());
    let into = Arc::clone(&meters);
    let tap: TapFn = Arc::new(move |index: usize, unit: Arc<Signal>| {
        if let Some(meter) = into[index].get() {
            meter.lock().expect("meter").push(&unit);
        }
    });
    let (pipeline, formats) = graph
        .build_with_taps(
            registry,
            &BuildOptions {
                range: options.range,
                ..BuildOptions::default()
            },
            &ports,
            tap,
        )
        .map_err(|e| e.to_string())?;
    let limits = pipeline.audio_limits();
    let mut audio = Vec::new();
    for (i, ((node, port), label)) in taps.into_iter().enumerate() {
        let Some(scale) = Scale::of(&formats[i]) else {
            continue;
        };
        let meter = Arc::new(Mutex::new(LevelMeter::new(
            scale,
            &limits_for(graph, &limits, node, port),
        )));
        let _ = meters[i].set(Arc::clone(&meter));
        audio.push((label, meter));
    }
    let notices = pipeline.notices();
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
        before.push((output.clone(), output.exists(), modified));
    }
    Ok(Prepared {
        pipeline,
        threads: options.threads,
        notices,
        outputs,
        before,
        audio,
    })
}

/// What one output's audio measured.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioReport {
    /// The sink and port: `Output audio`.
    pub label: String,
    pub summary: LevelSummary,
}

impl AudioReport {
    pub fn verdict(&self) -> Verdict {
        self.summary.verdict()
    }

    /// `Output audio: peak -0.3 dBFS, -23.1 LUFS integrated, max momentary -20.2 LUFS. Fine.`
    pub fn line(&self) -> String {
        format!("{}: {}", self.label, self.summary.line())
    }
}

/// A finished render.
#[derive(Debug, Clone)]
pub struct Rendered {
    pub report: RunReport,
    /// The files written.
    pub outputs: Vec<PathBuf>,
    /// Wall-clock time of the run, in seconds.
    pub seconds: f64,
    /// The audio each sink received.
    pub audio: Vec<AudioReport>,
}

impl Rendered {
    /// `Rendered 50 frames to out.mkv in 2.0 s (25.0 fps)`.
    pub fn summary(&self) -> String {
        let names: Vec<String> = self
            .outputs
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        let frames = self.report.source_units;
        format!(
            "Rendered {frames} frame{} to {} in {:.1} s ({:.1} fps)",
            if frames == 1 { "" } else { "s" },
            if names.is_empty() {
                "the pipeline's outputs".to_string()
            } else {
                names.join(", ")
            },
            self.seconds,
            frames as f64 / self.seconds.max(1e-9)
        )
    }

    /// One line per audio port the sinks read ([`AudioReport::line`]).
    pub fn audio_lines(&self) -> Vec<String> {
        self.audio.iter().map(AudioReport::line).collect()
    }
}

/// A failed (or cancelled) render, and the cleanup after it.
#[derive(Debug, Clone)]
pub struct Failed {
    pub error: String,
    /// Whether the run was cancelled rather than failing.
    pub cancelled: bool,
    /// Outputs the run created or started rewriting, removed so no truncated file is left
    /// looking like a result.
    pub removed: Vec<PathBuf>,
    /// Outputs that should have been removed but couldn't be, with why.
    pub not_removed: Vec<(PathBuf, String)>,
}

impl Failed {
    /// One line per cleanup step, for printing after the error.
    pub fn cleanup_messages(&self) -> Vec<String> {
        self.removed
            .iter()
            .map(|p| format!("removed the incomplete {}", p.display()))
            .chain(
                self.not_removed
                    .iter()
                    .map(|(p, e)| format!("warning: couldn't remove {}: {e}", p.display())),
            )
            .collect()
    }
}

impl Prepared {
    /// The output files that exist already (and a run would overwrite).
    pub fn existing(&self) -> Vec<&Path> {
        self.before
            .iter()
            .filter(|(_, existed, _)| *existed)
            .map(|(path, _, _)| path.as_path())
            .collect()
    }

    /// Runs the pipeline, reporting progress to `progress` and stopping when `cancel` is set.
    /// On failure, removes the outputs the run created or changed.
    pub fn run(
        self,
        progress: Option<ProgressFn>,
        cancel: CancelToken,
    ) -> Result<Rendered, Failed> {
        self.run_with(progress, cancel, None)
    }

    /// [`Prepared::run`], keeping each node's cost in `stats` as it goes.
    pub fn run_with(
        self,
        progress: Option<ProgressFn>,
        cancel: CancelToken,
        stats: Option<Arc<RunStats>>,
    ) -> Result<Rendered, Failed> {
        let mut options = RunOptions {
            progress,
            cancel,
            stats,
            ..RunOptions::default()
        };
        if let Some(threads) = self.threads {
            options.threads = threads.max(1);
        }
        let started = Instant::now();
        match self.pipeline.run(&options) {
            Ok(report) => Ok(Rendered {
                report,
                outputs: self.outputs,
                seconds: started.elapsed().as_secs_f64(),
                audio: self
                    .audio
                    .iter()
                    .map(|(label, meter)| AudioReport {
                        label: label.clone(),
                        summary: meter.lock().expect("meter").summary(),
                    })
                    .collect(),
            }),
            Err(err) => {
                let (removed, not_removed) = remove_partial(&self.before);
                Err(Failed {
                    cancelled: matches!(err, RunError::Cancelled),
                    error: err.to_string(),
                    removed,
                    not_removed,
                })
            }
        }
    }
}

/// Deletes outputs a failed run created or started rewriting.
#[allow(clippy::type_complexity)]
fn remove_partial(
    before: &[(PathBuf, bool, Option<SystemTime>)],
) -> (Vec<PathBuf>, Vec<(PathBuf, String)>) {
    let (mut removed, mut not_removed) = (Vec::new(), Vec::new());
    for (path, existed, modified) in before {
        let now = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if path.exists() && (!existed || now != *modified) {
            match std::fs::remove_file(path) {
                Ok(()) => removed.push(path.clone()),
                Err(e) => not_removed.push((path.clone(), e.to_string())),
            }
        }
    }
    (removed, not_removed)
}

/// Whether two paths name the same file (by canonical path when both exist).
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}
