//! Rendering from the GUI: the same steps as `mrvs render` (`mrvs_frontend::render`), run on a
//! background thread so the window stays responsive, with progress and cancelling.
//!
//! The pipeline rendered is the document's graph with its relative paths resolved the way
//! `mrvs render` resolves them for the saved file ([`resolved`]), so a pipeline renders the same
//! from either front end.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mrvs_core::graph::exec::ProgressFn;
use mrvs_core::graph::{CancelToken, Graph, NodeCost, Progress, RunStats};
use mrvs_frontend::paths::resolve_relative;
use mrvs_frontend::render::{Failed, Prepared, Rendered};

use crate::document::Document;

/// The directory a pipeline's relative paths are relative to: its file's directory, or for an
/// unsaved pipeline the working directory.
pub fn base_dir(doc: &Document) -> PathBuf {
    doc.path()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

/// The document's graph as `mrvs render` would run its file: relative paths resolved against
/// [`base_dir`].
pub fn resolved(doc: &Document) -> Graph {
    let mut graph = doc.graph().clone();
    resolve_relative(&mut graph, &base_dir(doc));
    graph
}

#[derive(Default)]
struct Shared {
    progress: Option<Progress>,
    result: Option<Result<Rendered, Failed>>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A render running on its own thread. Dropping it cancels the render and waits for it, so
/// quitting never leaves a half-written file behind.
pub struct RenderJob {
    shared: Arc<Mutex<Shared>>,
    cancel: CancelToken,
    thread: Option<JoinHandle<()>>,
    started: Instant,
    outputs: Vec<PathBuf>,
    stats: Arc<RunStats>,
}

impl RenderJob {
    /// Starts rendering `prepared`; `repaint` is called (from the render's threads) whenever
    /// there is progress to show, and when it ends.
    pub fn start(prepared: Prepared, repaint: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let cancel = CancelToken::new();
        let outputs = prepared.outputs.clone();
        let stats = Arc::new(RunStats::new());
        let repaint = Arc::new(repaint);
        let progress: ProgressFn = {
            let (shared, repaint) = (shared.clone(), repaint.clone());
            Arc::new(move |p: Progress| {
                lock(&shared).progress = Some(p);
                repaint();
            })
        };
        let thread = std::thread::Builder::new()
            .name("mrvs-render".into())
            .spawn({
                let (shared, cancel, stats) = (shared.clone(), cancel.clone(), stats.clone());
                move || {
                    let result = prepared.run_with(Some(progress), cancel, Some(stats));
                    lock(&shared).result = Some(result);
                    repaint();
                }
            })
            .expect("the render thread starts");
        RenderJob {
            shared,
            cancel,
            thread: Some(thread),
            started: Instant::now(),
            outputs,
            stats,
        }
    }

    /// What each node has cost so far, in run order.
    pub fn costs(&self) -> Vec<NodeCost> {
        self.stats.snapshot()
    }

    /// The latest progress, once the render has produced anything.
    pub fn progress(&self) -> Option<Progress> {
        lock(&self.shared).progress
    }

    /// The files the render writes.
    pub fn outputs(&self) -> &[PathBuf] {
        &self.outputs
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Asks the render to stop; it ends (and removes its partial output) shortly after.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn is_cancelling(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// The result, once the render has ended (returned once).
    pub fn finished(&mut self) -> Option<Result<Rendered, Failed>> {
        let thread = self.thread.as_ref()?;
        let result = lock(&self.shared).result.take();
        if result.is_none() && !thread.is_finished() {
            return None;
        }
        let _ = self.thread.take().map(JoinHandle::join);
        Some(result.unwrap_or_else(|| Err(stopped())))
    }

    /// Waits for the render to end.
    pub fn wait(mut self) -> Result<Rendered, Failed> {
        let _ = self.thread.take().map(JoinHandle::join);
        lock(&self.shared)
            .result
            .take()
            .unwrap_or_else(|| Err(stopped()))
    }
}

/// The result of a render thread that ended without one (it panicked).
fn stopped() -> Failed {
    Failed {
        error: "the render stopped unexpectedly (this is a bug in MRVS)".into(),
        cancelled: false,
        removed: Vec::new(),
        not_removed: Vec::new(),
    }
}

impl Drop for RenderJob {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.cancel.cancel();
            let _ = thread.join();
        }
    }
}

/// How far a render is: the fraction done (when the total is known) and a line such as
/// `120 / 500 frames · 24.0 fps · 0:16 left`.
pub fn describe(progress: Option<Progress>, elapsed: Duration) -> (Option<f32>, String) {
    let Some(p) = progress else {
        return (None, "Starting…".into());
    };
    let frames = p.sink_units;
    let seconds = elapsed.as_secs_f64();
    let fps = if seconds > 0.0 {
        frames as f64 / seconds
    } else {
        0.0
    };
    match p.source_total.filter(|&t| t > 0) {
        Some(total) => {
            let done = frames.min(total);
            let mut text = format!("{done} / {total} frames · {fps:.1} fps");
            if fps > 0.0 && done < total {
                let left = ((total - done) as f64 / fps).round() as u64;
                text.push_str(&format!(" · {} left", clock(left)));
            }
            (Some(done as f32 / total as f32), text)
        }
        None => (None, format!("{frames} frames · {fps:.1} fps")),
    }
}

/// `m:ss`, or `h:mm:ss` from an hour.
fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(sink_units: u64, source_total: Option<u64>) -> Option<Progress> {
        Some(Progress {
            source_units: sink_units,
            source_total,
            sink_units,
        })
    }

    #[test]
    fn progress_lines() {
        let ten = Duration::from_secs(10);
        assert_eq!(describe(None, ten), (None, "Starting…".into()));
        assert_eq!(
            describe(at(250, Some(1000)), ten),
            (
                Some(0.25),
                "250 / 1000 frames · 25.0 fps · 0:30 left".into()
            )
        );
        assert_eq!(
            describe(at(1000, Some(1000)), ten),
            (Some(1.0), "1000 / 1000 frames · 100.0 fps".into())
        );
        assert_eq!(
            describe(at(40, None), ten),
            (None, "40 frames · 4.0 fps".into())
        );
        assert_eq!(clock(3725), "1:02:05");
    }
}
