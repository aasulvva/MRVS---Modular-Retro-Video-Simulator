//! The GUI's preview of any node (#25): a background run of what the node depends on, tapped at
//! the node's output, filling a cache of frames that the GUI shows and scrubs through.
//!
//! - **What runs:** [`Graph::build_tapped`] keeps only the nodes upstream of the target, so the
//!   outputs downstream never open their files. An `[ANALOG-VIDEO]` target gets a default ADC after
//!   it (labelled "Preview ADC") for its picture; its raw fields are tapped too.
//! - **Audio:** the audio ports [`Target::audio_for`] lists are tapped beside the picture, their
//!   blocks filed under the frame they go with, for the GUI's meters ([`Preview::audio`]). An
//!   audio port can be the target itself: then a frame is one block, and there is no picture.
//! - **Where it starts:** a run starts a frame ([`PREROLL_FRAMES`]) before the frame
//!   wanted, as a render range, so loops and filters have settled by then; sources number their
//!   units from the start of the file, so the frames match a whole render's. It stops a few
//!   frames ([`LOOKAHEAD_FRAMES`]) past the one wanted, and carries on when the GUI asks for
//!   the next ones before it gets there, so stepping forward doesn't restart it.
//! - **When it reruns:** the cache belongs to a [`Key`]: the nodes the target depends on (type,
//!   parameters and connections, not positions or names), the seed, the target and the
//!   quality. Any other edit, a node moved or a change downstream, keeps it. A change clears it
//!   and, after [`DEBOUNCE`] without another, starts a new run; a run that is no longer wanted
//!   is cancelled and left to stop on its own.
//! - **Where it ends:** a source's length is an estimate, and can promise a frame or two it
//!   doesn't have. A run that reaches the end of the source marks it, and the frame count stops
//!   there; a run that starts too near the end to deliver anything is tried again from further
//!   back, so the preview settles on the last frame there is.
//!
//! Frames are counted from the start of the source at the target's frame rate (an audio
//! target's block rate). Nothing here knows about egui: pictures are 8-bit RGBA, for the GUI to
//! put in a texture.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mrvs_core::Rational;
use mrvs_core::graph::{
    BuildOptions, CancelToken, Edge, ExecMode, Graph, NodeCost, NodeId, Quality, RunError,
    RunOptions, RunStats, TapFn,
};
use mrvs_core::module::{AudioLimit, Params, Ports, Registry, TimeRange};
use mrvs_core::signal::{AnalogField, ColorModel, Frame, Scan, Signal, SignalFormat, SignalKind};
use mrvs_video::colour::Matrix;

use crate::audio_level::{MOMENTARY_SECONDS, Reading, Scale};

/// How long the graph must stay unchanged before a new run starts (a slider drag is many
/// changes).
pub const DEBOUNCE: Duration = Duration::from_millis(100);
/// Frames run before the one wanted. One is enough for a VHS deck's frame to be the whole
/// run's, bit for bit; a dub (two decks) differs on a few lines at the top by a few percent,
/// which two frames would settle at the cost of half again the time to the first picture.
pub const PREROLL_FRAMES: u64 = 1;
/// Frames run past the one wanted.
pub const LOOKAHEAD_FRAMES: u64 = 4;

/// How far from the end of what a source promises a start it refuses counts as past its end
/// rather than a fault: a source's length is an estimate, off by a frame or two.
const END_SLACK_FRAMES: u64 = 4;

/// How much further back a run may start (the preview's `reach`) before it gives up on a frame.
const MAX_REACH_FRAMES: u64 = 16;
/// What the cache may hold before it drops the frames furthest from the one wanted.
pub const CACHE_BYTES: usize = 512 << 20;

const ADC: &str = mrvs_video::modules::adc::TYPE_ID;

/// The output port a preview shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Target {
    pub node: NodeId,
    pub port: usize,
}

impl Target {
    /// What previewing `node` shows: its first output, or for a sink (no outputs) what feeds
    /// its first input. `None` for a node that isn't in the graph, or a sink with nothing
    /// connected.
    pub fn for_node(graph: &Graph, registry: &Registry, node: NodeId) -> Option<Target> {
        let n = graph.node(node)?;
        let ports = registry.instantiate(&n.type_id, &n.params).ok()?.ports();
        if !ports.outputs.is_empty() {
            return Some(Target { node, port: 0 });
        }
        graph
            .edges()
            .iter()
            .find(|e| e.to == node && e.to_port == 0)
            .map(|e| Target {
                node: e.from,
                port: e.from_port,
            })
    }

    /// The audio ports a preview of `node` meters: its audio outputs, or for a sink (no
    /// outputs) what feeds its audio inputs. Labelled "‹node›: ‹port›".
    pub fn audio_for(graph: &Graph, registry: &Registry, node: NodeId) -> Vec<AudioTap> {
        let Some(n) = graph.node(node) else {
            return Vec::new();
        };
        match registry.instantiate(&n.type_id, &n.params) {
            Ok(module) => Target::audio_of(graph, node, &module.ports()),
            Err(_) => Vec::new(),
        }
    }

    /// [`Target::audio_for`] with the node's ports already at hand.
    pub fn audio_of(graph: &Graph, node: NodeId, ports: &Ports) -> Vec<AudioTap> {
        let Some(n) = graph.node(node) else {
            return Vec::new();
        };
        let audio =
            |kind: SignalKind| matches!(kind, SignalKind::DigitalAudio | SignalKind::AnalogAudio);
        let label = |name: &str| format!("{}: {name}", n.label);
        if !ports.outputs.is_empty() {
            return ports
                .outputs
                .iter()
                .enumerate()
                .filter(|(_, p)| audio(p.kind))
                .map(|(i, p)| AudioTap {
                    node,
                    port: i,
                    label: label(p.name),
                })
                .collect();
        }
        ports
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, p)| audio(p.kind))
            .filter_map(|(i, p)| {
                let e = graph
                    .edges()
                    .iter()
                    .find(|e| e.to == node && e.to_port == i)?;
                Some(AudioTap {
                    node: e.from,
                    port: e.from_port,
                    label: label(p.name),
                })
            })
            .collect()
    }
}

/// An audio port a preview meters, and what to call it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTap {
    pub node: NodeId,
    pub port: usize,
    pub label: String,
}

/// One metered audio port's share of a frame.
#[derive(Debug, Clone)]
pub struct AudioView {
    pub node: NodeId,
    pub port: usize,
    pub label: String,
    pub scale: Scale,
    /// The frame's blocks, in order.
    pub blocks: Vec<Arc<Signal>>,
    /// The blocks just before them, unbroken and in order, up to 400 ms: for the peak hold
    /// and the momentary loudness.
    pub history: Vec<Arc<Signal>>,
}

impl AudioView {
    /// The meter's reading, watching `limits` (see [`crate::audio_level::limits_for`]).
    pub fn reading(&self, limits: &[AudioLimit]) -> Reading {
        let history: Vec<&Signal> = self.history.iter().map(|s| &**s).collect();
        let frame: Vec<&Signal> = self.blocks.iter().map(|s| &**s).collect();
        Reading::of(self.scale, &history, &frame, limits)
    }
}

/// An 8-bit RGBA picture, rows top to bottom, ready for a texture.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// The display aspect ratio (width over height), from the pixel aspect ratio.
    pub aspect: f64,
}

impl Picture {
    /// A frame as R'G'B', converted with its own matrix. Values outside black to white clip;
    /// chroma is repeated (nearest), field by field for interlaced 4:2:0.
    pub fn of(frame: &Frame) -> Picture {
        let f = frame.format();
        let (w, h) = (f.width as usize, f.height as usize);
        let pixels = Pixels::new(frame);
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut rgba = vec![255u8; w * h * 4];
        for y in 0..h {
            let out = &mut rgba[y * w * 4..(y + 1) * w * 4];
            for x in 0..w {
                let [r, g, b] = pixels.rgb(x, y);
                out[x * 4] = byte(r);
                out[x * 4 + 1] = byte(g);
                out[x * 4 + 2] = byte(b);
            }
        }
        Picture {
            width: w,
            height: h,
            rgba,
            aspect: w as f64 * f.par.to_f64() / h.max(1) as f64,
        }
    }

    /// One field of an interlaced picture (rows `offset`, `offset + 2`, …), each row shown
    /// twice, so it keeps the frame's size.
    pub fn field(&self, offset: usize) -> Picture {
        let row = self.width * 4;
        let mut rgba = vec![0u8; self.rgba.len()];
        for y in 0..self.height {
            let src = ((y / 2) * 2 + offset).min(self.height.saturating_sub(1));
            rgba[y * row..(y + 1) * row].copy_from_slice(&self.rgba[src * row..(src + 1) * row]);
        }
        Picture {
            rgba,
            ..self.clone()
        }
    }
}

/// A frame's pixels, with chroma repeated (nearest), field by field for interlaced 4:2:0: what
/// the picture and the scopes read.
pub(crate) struct Pixels<'a> {
    frame: &'a Frame,
    pub(crate) matrix: Matrix,
    pub(crate) rgb: bool,
    fx: usize,
    fy: usize,
    interlaced: bool,
}

impl<'a> Pixels<'a> {
    pub(crate) fn new(frame: &'a Frame) -> Pixels<'a> {
        let f = frame.format();
        let (fx, fy) = f.subsampling.factors();
        Pixels {
            frame,
            matrix: Matrix::of(f.colorimetry),
            rgb: f.color_model == ColorModel::Rgb,
            fx: fx as usize,
            fy: fy as usize,
            interlaced: matches!(f.scan, Scan::Interlaced(_)),
        }
    }

    /// The chroma row that goes with picture row `y`.
    pub(crate) fn chroma_row(&self, y: usize) -> usize {
        let rows = self.frame.plane(1).height() as usize;
        if self.rgb {
            y
        } else if self.interlaced && self.fy == 2 {
            // Each field has its own chroma rows.
            (y / 4) * 2 + y % 2
        } else {
            y / self.fy
        }
        .min(rows.saturating_sub(1))
    }

    /// The pixel's three values as stored: R'G'B', or Y'PbPr (Pb and Pr ±0.5).
    pub(crate) fn raw(&self, x: usize, y: usize) -> [f64; 3] {
        let [p0, p1, p2] = self.frame.planes();
        let cy = self.chroma_row(y);
        let (r1, r2) = (p1.row(cy), p2.row(cy));
        let cx = if self.rgb {
            x
        } else {
            (x / self.fx).min(r1.len() - 1)
        };
        [
            f64::from(p0.row(y)[x]),
            f64::from(r1[cx]),
            f64::from(r2[cx]),
        ]
    }

    pub(crate) fn rgb(&self, x: usize, y: usize) -> [f64; 3] {
        let v = self.raw(x, y);
        if self.rgb { v } else { self.matrix.to_rgb(v) }
    }

    pub(crate) fn ypbpr(&self, x: usize, y: usize) -> [f64; 3] {
        let v = self.raw(x, y);
        if self.rgb { self.matrix.to_ypbpr(v) } else { v }
    }
}

/// One previewed frame.
#[derive(Debug)]
pub struct Entry {
    unit: Arc<Signal>,
    /// The whole frame as a picture.
    pub picture: Arc<Picture>,
}

impl Entry {
    /// The `[DIGITAL-VIDEO]` frame: the target's own, or the preview ADC's for an `[ANALOG-VIDEO]` target.
    pub fn frame(&self) -> &Frame {
        match &*self.unit {
            Signal::DigitalVideo(frame) => frame,
            _ => unreachable!("entries hold digital frames"),
        }
    }

    /// The picture of field `nth` (0 or 1) in the order they were captured, or of the whole
    /// frame if it's progressive.
    pub fn field_picture(&self, nth: usize) -> Picture {
        match self.frame().fields_in_temporal_order() {
            Some(fields) => self.picture.field(fields[nth.min(1)].parity().offset()),
            None => (*self.picture).clone(),
        }
    }

    fn bytes(&self) -> usize {
        let planes: usize = self.frame().planes().iter().map(|p| p.data().len()).sum();
        planes * 4 + self.picture.rgba.len()
    }
}

/// What a preview found out about its target.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// The target port's format.
    pub format: SignalFormat,
    /// Frames per second (on `[ANALOG-VIDEO]`, a frame is two fields when interlaced).
    pub frame_rate: Rational,
    /// 2 for interlaced material, else 1.
    pub fields_per_frame: u32,
    /// How many frames the source has, if it says.
    pub frames: Option<u64>,
}

impl Info {
    fn of(format: SignalFormat, seconds: Option<f64>) -> Info {
        let (frame_rate, interlaced) = match &format {
            SignalFormat::DigitalVideo(f) => (f.frame_rate, matches!(f.scan, Scan::Interlaced(_))),
            SignalFormat::AnalogVideo(f) => (
                f.line_standard.frame_rate(),
                f.line_standard.is_interlaced(),
            ),
            SignalFormat::RawVideo(r) => (
                r.coded_format.frame_rate,
                matches!(r.coded_format.scan, Scan::Interlaced(_)),
            ),
            // An audio target: a frame is a block.
            SignalFormat::DigitalAudio(_) | SignalFormat::AnalogAudio(_) => {
                (format.unit_rate(), false)
            }
        };
        let frames = seconds.map(|s| (s * frame_rate.to_f64() + 1e-6).floor() as u64);
        Info {
            format,
            frame_rate,
            fields_per_frame: if interlaced { 2 } else { 1 },
            frames,
        }
    }

    /// Seconds from the start of the source to frame `n`.
    pub fn time_of(&self, n: u64) -> f64 {
        n as f64 / self.frame_rate.to_f64()
    }
}

/// What a preview's cache belongs to: everything about the graph that changes what the target
/// shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    nodes: Vec<(NodeId, String, Params)>,
    edges: Vec<Edge>,
    seed: u64,
    target: Target,
    audio: Vec<(NodeId, usize)>,
    quality: Quality,
}

impl Key {
    pub fn new(graph: &Graph, target: Target, audio: &[AudioTap], quality: Quality) -> Key {
        let mut keep = std::collections::BTreeSet::new();
        let mut stack = vec![target.node];
        stack.extend(audio.iter().map(|a| a.node));
        while let Some(id) = stack.pop() {
            if keep.insert(id) {
                stack.extend(graph.edges().iter().filter(|e| e.to == id).map(|e| e.from));
            }
        }
        Key {
            nodes: graph
                .nodes()
                .filter(|(id, _)| keep.contains(id))
                .map(|(id, n)| (id, n.type_id.clone(), n.params.clone()))
                .collect(),
            edges: graph
                .edges()
                .iter()
                .filter(|e| keep.contains(&e.to))
                .copied()
                .collect(),
            seed: graph.seed(),
            target,
            audio: audio.iter().map(|a| (a.node, a.port)).collect(),
            quality,
        }
    }
}

#[derive(Debug, Default)]
struct Cache {
    /// Bumped whenever the key changes, so a cancelled run's late units are dropped.
    generation: u64,
    entries: BTreeMap<u64, Arc<Entry>>,
    /// An `[ANALOG-VIDEO]` target's raw fields, by field index.
    fields: BTreeMap<u64, Arc<Signal>>,
    /// The metered audio blocks, by frame, slot (in `audio_slots`) and block index.
    audio: BTreeMap<(u64, usize, u64), Arc<Signal>>,
    /// The metered audio ports and their formats.
    audio_slots: Vec<((NodeId, usize), SignalFormat)>,
    /// Whether the target is an audio port (slot 0), so frames are its blocks.
    audio_target: bool,
    bytes: usize,
    /// The frame wanted last: what is furthest from it goes first.
    focus: u64,
    fields_per_frame: u64,
}

impl Cache {
    fn clear(&mut self) {
        self.generation += 1;
        self.entries.clear();
        self.fields.clear();
        self.audio.clear();
        self.audio_slots.clear();
        self.audio_target = false;
        self.bytes = 0;
    }

    /// Whether frame `n` is there: its picture, or an audio target's block.
    fn has(&self, n: u64) -> bool {
        if self.audio_target {
            self.audio.range((n, 0, 0)..(n + 1, 0, 0)).next().is_some()
        } else {
            self.entries.contains_key(&n)
        }
    }

    fn insert_audio(&mut self, generation: u64, frame: u64, slot: usize, unit: Arc<Signal>) {
        if generation != self.generation {
            return;
        }
        let Some(block) = block_index(&unit) else {
            return;
        };
        self.bytes += audio_bytes(&unit);
        if let Some(old) = self.audio.insert((frame, slot, block), unit) {
            self.bytes -= audio_bytes(&old);
        }
        self.evict();
    }

    fn insert(&mut self, generation: u64, frame: u64, entry: Entry) {
        if generation != self.generation {
            return;
        }
        self.bytes += entry.bytes();
        if let Some(old) = self.entries.insert(frame, Arc::new(entry)) {
            self.bytes -= old.bytes();
        }
        self.evict();
    }

    fn insert_field(&mut self, generation: u64, unit: Arc<Signal>) {
        let Signal::AnalogVideo(field) = &*unit else {
            return;
        };
        if generation != self.generation {
            return;
        }
        self.bytes += field_bytes(field);
        if let Some(old) = self.fields.insert(field.field_index(), Arc::clone(&unit))
            && let Signal::AnalogVideo(f) = &*old
        {
            self.bytes -= field_bytes(f);
        }
        self.evict();
    }

    fn evict(&mut self) {
        let per_frame = self.fields_per_frame.max(1);
        while self.bytes > CACHE_BYTES {
            let distance = |f: u64| f.abs_diff(self.focus);
            // Audio is ordered by frame: the furthest is at one end. It goes first when it is
            // at least as far as any picture or field.
            let audio = [self.audio.keys().next(), self.audio.keys().next_back()]
                .into_iter()
                .flatten()
                .copied()
                .max_by_key(|k| distance(k.0));
            let furthest_picture = self
                .entries
                .keys()
                .map(|&f| distance(f))
                .chain(self.fields.keys().map(|&i| distance(i / per_frame)))
                .max();
            if let Some(k) = audio
                && furthest_picture.is_none_or(|p| distance(k.0) >= p)
            {
                if let Some(old) = self.audio.remove(&k) {
                    self.bytes -= audio_bytes(&old);
                }
                continue;
            }
            let entry = self.entries.keys().copied().max_by_key(|&f| distance(f));
            let field = self
                .fields
                .keys()
                .copied()
                .max_by_key(|&i| distance(i / per_frame));
            match (entry, field) {
                (Some(e), Some(i)) if distance(i / per_frame) > distance(e) => self.drop_field(i),
                (Some(e), _) => {
                    let old = self.entries.remove(&e).expect("a key");
                    self.bytes -= old.bytes();
                }
                (None, Some(i)) => self.drop_field(i),
                (None, None) => break,
            }
        }
    }

    fn drop_field(&mut self, index: u64) {
        if let Some(old) = self.fields.remove(&index)
            && let Signal::AnalogVideo(f) = &*old
        {
            self.bytes -= field_bytes(f);
        }
    }
}

fn block_seconds(unit: &Signal) -> f64 {
    let (len, rate) = match unit {
        Signal::DigitalAudio(b) => (b.len(), b.clock().sample_rate),
        Signal::AnalogAudio(b) => (b.len(), b.clock().sample_rate),
        _ => return 0.0,
    };
    len as f64 / f64::from(rate.max(1))
}

fn block_rate(unit: &Signal) -> Option<Rational> {
    match unit {
        Signal::DigitalAudio(b) => Some(b.clock().block_rate),
        Signal::AnalogAudio(b) => Some(b.clock().block_rate),
        _ => None,
    }
}

fn block_index(unit: &Signal) -> Option<u64> {
    match unit {
        Signal::DigitalAudio(b) => Some(b.block_index()),
        Signal::AnalogAudio(b) => Some(b.block_index()),
        _ => None,
    }
}

fn audio_bytes(unit: &Signal) -> usize {
    match unit {
        Signal::DigitalAudio(b) => b.channels().iter().map(Vec::len).sum::<usize>() * 4,
        Signal::AnalogAudio(b) => b.channels().iter().map(Vec::len).sum::<usize>() * 4,
        _ => 0,
    }
}

fn field_bytes(field: &AnalogField) -> usize {
    (0..field.format().channel_count())
        .map(|c| field.channel(c).len())
        .sum::<usize>()
        * 4
}

/// What a run tells the preview, shared with its thread.
#[derive(Debug, Default)]
struct JobState {
    info: Option<Info>,
    /// The next frame the run will deliver.
    next: u64,
    /// How long the run took to deliver the frame it was started for.
    reached: Option<Duration>,
    error: Option<String>,
    finished: bool,
    /// The run reached the end of the source (it wasn't stopped).
    ended: bool,
}

/// A run in the background. Dropping it cancels it without waiting.
struct Job {
    cancel: CancelToken,
    /// The run stops once it has delivered this frame.
    goal: Arc<AtomicU64>,
    first: u64,
    /// The frame it was started for.
    wanted: u64,
    state: Arc<Mutex<JobState>>,
    stats: Arc<RunStats>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the GUI calls back when a frame arrives or a run ends (to repaint).
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// A node's preview: see the [module docs](self).
pub struct Preview {
    registry: Arc<Registry>,
    notify: Notify,
    key: Option<Key>,
    /// The metered audio ports, with their labels as last given.
    audio: Vec<AudioTap>,
    graph: Graph,
    changed_at: Instant,
    cache: Arc<Mutex<Cache>>,
    job: Option<Job>,
    info: Option<Info>,
    /// Where a run found the source to end: past its last frame. A source's length is an
    /// estimate (the container's duration), and it can promise a frame or two more than it
    /// has; without this, the preview would ask for one of them for ever.
    end: Option<u64>,
    /// How much further back than [`PREROLL_FRAMES`] runs start: a run that starts very near
    /// the end can find nothing to deliver (the source starts at its next frame), so after
    /// one reaches the end without the frame wanted, the next starts earlier.
    reach: u64,
    error: Option<String>,
    costs: Vec<NodeCost>,
    updated_in: Option<Duration>,
}

impl Preview {
    pub fn new(registry: Arc<Registry>, notify: Notify) -> Preview {
        Preview {
            registry,
            notify,
            key: None,
            audio: Vec::new(),
            graph: Graph::new(),
            changed_at: Instant::now(),
            cache: Arc::default(),
            job: None,
            info: None,
            end: None,
            reach: 0,
            error: None,
            costs: Vec::new(),
            updated_in: None,
        }
    }

    /// Call on every GUI frame with the graph (its paths resolved), what to show, the audio
    /// ports to meter beside it ([`Target::audio_for`]) and the frame wanted. Starts, extends or
    /// cancels runs as needed. Returns how soon to call again if nothing else wakes the GUI
    /// first (a run that delivers calls [`Notify`]).
    pub fn update(
        &mut self,
        graph: &Graph,
        target: Option<Target>,
        audio: &[AudioTap],
        quality: Quality,
        wanted: u64,
    ) -> Option<Duration> {
        self.audio = audio.to_vec();
        let key = target.map(|t| Key::new(graph, t, audio, quality));
        if key != self.key {
            let target_changed =
                key.as_ref().map(|k| k.target) != self.key.as_ref().map(|k| k.target);
            self.key = key;
            self.graph = graph.clone();
            self.job = None;
            lock(&self.cache).clear();
            self.changed_at = Instant::now();
            self.error = None;
            self.end = None;
            self.reach = 0;
            if target_changed {
                self.info = None;
                self.costs.clear();
                self.updated_in = None;
            }
        }
        let target = self.key.as_ref()?.target;
        let ended = self.poll();
        if let (Some(end), Some(info)) = (self.end, self.info.as_mut()) {
            info.frames = Some(info.frames.map_or(end, |f| f.min(end)));
        }
        if self.error.is_some() {
            return None;
        }
        let wanted = match self.info.as_ref().and_then(|i| i.frames) {
            Some(frames) => wanted.min(frames.saturating_sub(1)),
            None => wanted,
        };
        let cached = {
            let mut cache = lock(&self.cache);
            cache.focus = wanted;
            cache.has(wanted)
        };
        if cached {
            self.reach = 0;
        } else if ended {
            // The source ended without the frame wanted: start further back.
            if self.reach >= MAX_REACH_FRAMES {
                self.error = Some(format!("the source ends before frame {wanted}"));
                return None;
            }
            self.reach = (self.reach * 2).max(END_SLACK_FRAMES);
        }
        if let Some(job) = &self.job {
            let next = lock(&job.state).next;
            if cached || (job.first..=next.max(job.wanted) + LOOKAHEAD_FRAMES).contains(&wanted) {
                job.goal
                    .fetch_max(wanted + LOOKAHEAD_FRAMES, Ordering::SeqCst);
                return None;
            }
        }
        if cached {
            return None;
        }
        let waited = self.changed_at.elapsed();
        if waited < DEBOUNCE {
            return Some(DEBOUNCE - waited);
        }
        self.start(target, quality, wanted);
        None
    }

    /// Frame `n`, if it is in the cache.
    pub fn entry(&self, n: u64) -> Option<Arc<Entry>> {
        lock(&self.cache).entries.get(&n).cloned()
    }

    /// Whether frame `n` is in the cache: its picture, or for an audio target its block.
    pub fn has(&self, n: u64) -> bool {
        lock(&self.cache).has(n)
    }

    /// Whether the target is an audio port, with no picture (known once a run has built).
    pub fn audio_target(&self) -> bool {
        lock(&self.cache).audio_target
    }

    /// The metered audio of frame `n`, one view per port (an audio target's own first), with
    /// whatever of its blocks are cached.
    pub fn audio(&self, n: u64) -> Vec<AudioView> {
        let cache = lock(&self.cache);
        cache
            .audio_slots
            .iter()
            .enumerate()
            .filter_map(|(slot, ((node, port), format))| {
                let scale = Scale::of(format)?;
                let label = self
                    .audio
                    .iter()
                    .find(|a| (a.node, a.port) == (*node, *port))
                    .map_or_else(|| format!("output {port}"), |a| a.label.clone());
                let blocks = cache
                    .audio
                    .range((n, slot, 0)..=(n, slot, u64::MAX))
                    .map(|(_, b)| Arc::clone(b))
                    .collect();
                // Back from the frame while the blocks run on, up to 400 ms.
                let mut history = Vec::new();
                let mut seconds = 0.0;
                let mut next = cache
                    .audio
                    .range((n, slot, 0)..)
                    .find(|(k, _)| k.1 == slot)
                    .map(|(k, _)| k.2);
                for (&(_, s, block), unit) in cache.audio.range(..(n, 0, 0)).rev() {
                    if s != slot {
                        continue;
                    }
                    if seconds >= MOMENTARY_SECONDS || next.is_some_and(|b| b != block + 1) {
                        break;
                    }
                    seconds += block_seconds(unit);
                    next = Some(block);
                    history.push(Arc::clone(unit));
                }
                history.reverse();
                Some(AudioView {
                    node: *node,
                    port: *port,
                    label,
                    scale,
                    blocks,
                    history,
                })
            })
            .collect()
    }

    /// The raw fields of frame `n` of an `[ANALOG-VIDEO]` target that are in the cache, in order.
    pub fn fields(&self, n: u64) -> Vec<Arc<Signal>> {
        let cache = lock(&self.cache);
        let per = cache.fields_per_frame.max(1);
        cache
            .fields
            .range(n * per..(n + 1) * per)
            .map(|(_, f)| Arc::clone(f))
            .collect()
    }

    /// The runs of consecutive frames in the cache.
    pub fn cached(&self) -> Vec<Range<u64>> {
        let cache = lock(&self.cache);
        let frames: Vec<u64> = if cache.audio_target {
            let mut f: Vec<u64> = cache.audio.keys().map(|k| k.0).collect();
            f.dedup();
            f
        } else {
            cache.entries.keys().copied().collect()
        };
        let mut runs: Vec<Range<u64>> = Vec::new();
        for n in frames {
            match runs.last_mut() {
                Some(run) if run.end == n => run.end = n + 1,
                _ => runs.push(n..n + 1),
            }
        }
        runs
    }

    /// The target's format and length, once a run has started.
    pub fn info(&self) -> Option<&Info> {
        self.info.as_ref()
    }

    /// Why the preview can't show the target.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Each node's cost in the latest run (the preview ADC included, the taps left out).
    pub fn costs(&self) -> &[NodeCost] {
        &self.costs
    }

    /// How long the latest run took to deliver the frame it was started for.
    pub fn updated_in(&self) -> Option<Duration> {
        self.updated_in
    }

    /// Whether a run is going.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Takes in what the run has found. Whether it has just reached the end of the source.
    fn poll(&mut self) -> bool {
        let Some(job) = &self.job else {
            return false;
        };
        let (finished, ended) = {
            let state = lock(&job.state);
            if let Some(info) = &state.info {
                self.info = Some(info.clone());
            }
            if let Some(reached) = state.reached {
                self.updated_in = Some(reached);
            }
            if let Some(error) = &state.error {
                self.error = Some(error.clone());
            }
            // Only a run that delivered something knows where the source ends.
            if state.ended && state.next > job.first {
                self.end = Some(self.end.map_or(state.next, |e| e.min(state.next)));
            }
            (state.finished, state.ended)
        };
        self.costs = job
            .stats
            .snapshot()
            .into_iter()
            .filter(|c| !c.type_id.is_empty())
            .collect();
        if finished {
            self.job = None;
        }
        finished && ended
    }

    fn start(&mut self, target: Target, quality: Quality, wanted: u64) {
        let first = wanted.saturating_sub(PREROLL_FRAMES + self.reach);
        let job = Job {
            cancel: CancelToken::new(),
            goal: Arc::new(AtomicU64::new(wanted + LOOKAHEAD_FRAMES)),
            first,
            wanted,
            state: Arc::new(Mutex::new(JobState {
                next: first,
                ..JobState::default()
            })),
            stats: Arc::new(RunStats::new()),
        };
        let run = Run {
            registry: Arc::clone(&self.registry),
            graph: self.graph.clone(),
            target,
            audio: self.key.as_ref().map_or_else(Vec::new, |k| k.audio.clone()),
            quality,
            first,
            wanted,
            known: self.info.clone(),
            cancel: job.cancel.clone(),
            goal: Arc::clone(&job.goal),
            state: Arc::clone(&job.state),
            stats: Arc::clone(&job.stats),
            cache: Arc::clone(&self.cache),
            generation: lock(&self.cache).generation,
            notify: Arc::clone(&self.notify),
        };
        let spawned = std::thread::Builder::new()
            .name("mrvs-preview".into())
            .spawn(move || run.go());
        match spawned {
            Ok(_) => self.job = Some(job),
            Err(e) => self.error = Some(format!("couldn't start the preview: {e}")),
        }
    }
}

/// Everything a run's thread needs.
struct Run {
    registry: Arc<Registry>,
    graph: Graph,
    target: Target,
    /// The audio ports to meter.
    audio: Vec<(NodeId, usize)>,
    quality: Quality,
    first: u64,
    wanted: u64,
    /// What an earlier run of the same target found, if it's still right.
    known: Option<Info>,
    cancel: CancelToken,
    goal: Arc<AtomicU64>,
    state: Arc<Mutex<JobState>>,
    stats: Arc<RunStats>,
    cache: Arc<Mutex<Cache>>,
    generation: u64,
    notify: Notify,
}

impl Run {
    fn go(self) {
        let result = self.run();
        let mut state = lock(&self.state);
        match result {
            Ok(()) => state.ended = !self.cancel.is_cancelled(),
            Err(RunFailed::PastEnd) => state.ended = true,
            Err(RunFailed::Run(RunError::Cancelled)) => {}
            Err(RunFailed::Run(e)) => state.error = Some(e.to_string()),
            Err(RunFailed::Other(e)) => state.error = Some(e),
        }
        state.finished = true;
        drop(state);
        (self.notify)();
    }

    fn run(&self) -> Result<(), RunFailed> {
        let other = |e: &dyn std::fmt::Display| RunFailed::Other(e.to_string());
        let node = self
            .graph
            .node(self.target.node)
            .ok_or_else(|| RunFailed::Other("the node has gone".into()))?;
        let module = self
            .registry
            .instantiate(&node.type_id, &node.params)
            .map_err(|e| other(&e))?;
        let kind = module
            .ports()
            .outputs
            .get(self.target.port)
            .map(|p| p.kind)
            .ok_or_else(|| RunFailed::Other("the node has no such output".into()))?;
        let mut graph = self.graph.clone();
        let mut taps = vec![(self.target.node, self.target.port)];
        match kind {
            SignalKind::DigitalVideo => {}
            SignalKind::AnalogVideo => {
                let params = self
                    .registry
                    .params_for(ADC, None, &[])
                    .map_err(|e| other(&e))?;
                let adc = graph.add_node(ADC, "Preview ADC", params);
                graph
                    .connect(self.target.node, self.target.port, adc, 0)
                    .map_err(|e| other(&e))?;
                taps.push((adc, 0));
            }
            SignalKind::RawVideo => {
                return Err(RunFailed::Other(
                    "a [RAW-VIDEO] stream has no picture to show: preview the node that \
                     decodes it"
                        .into(),
                ));
            }
            // Its blocks are the frames.
            SignalKind::DigitalAudio | SignalKind::AnalogAudio => {}
        }
        let audio_target = matches!(kind, SignalKind::DigitalAudio | SignalKind::AnalogAudio);
        let picture_tap = taps.len() - 1;
        let video_taps = taps.len();
        // The metered ports, an audio target first, each tapped once.
        let mut slots: Vec<(NodeId, usize)> = Vec::new();
        if audio_target {
            slots.push((self.target.node, self.target.port));
        }
        for &a in &self.audio {
            if !slots.contains(&a) {
                slots.push(a);
            }
        }
        let mut slot_of_tap: Vec<Option<usize>> = vec![None; taps.len()];
        for (slot, &a) in slots.iter().enumerate() {
            match taps.iter().position(|&t| t == a) {
                Some(i) => slot_of_tap[i] = Some(slot),
                None => {
                    taps.push(a);
                    slot_of_tap.push(Some(slot));
                }
            }
        }
        let slot_of_tap = Arc::new(slot_of_tap);
        let build = |range: Option<TimeRange>, tap: TapFn, taps: &[(NodeId, usize)]| {
            let options = BuildOptions {
                range,
                quality: self.quality,
            };
            graph
                .build_tapped(&self.registry, &options, taps, tap)
                .map_err(|e| other(&e))
        };
        // Metering is extra: if a metered port won't build, the picture goes on without it.
        let build = |range: Option<TimeRange>,
                     tap: TapFn,
                     taps: &mut Vec<(NodeId, usize)>,
                     slots: &mut Vec<(NodeId, usize)>| {
            match build(range, Arc::clone(&tap), taps) {
                Err(_) if taps.len() > video_taps => {
                    taps.truncate(video_taps);
                    slots.truncate(usize::from(audio_target));
                    build(range, tap, taps)
                }
                result => result,
            }
        };

        // The run starts at a time, so it needs the frame rate: an earlier run's, or a build
        // without a range to find it; if the graph has changed it, it builds again.
        // And how many frames the source promises, to tell its end from a fault.
        let (mut rate, promised) = match &self.known {
            Some(info) => (info.frame_rate, info.frames),
            None => {
                let (pipeline, formats) = build(None, Arc::new(|_, _| {}), &mut taps, &mut slots)?;
                let info = Info::of(formats[0].clone(), pipeline.source_seconds());
                (info.frame_rate, info.frames)
            }
        };
        let started = Instant::now();
        let pipeline = loop {
            let range = (self.first > 0).then(|| TimeRange {
                start: self.first as f64 / rate.to_f64(),
                end: None,
            });
            let count = Arc::new(AtomicU64::new(range.map_or(0, |r| r.first_unit(rate))));
            let tap = self.tap(TapPlan {
                picture: picture_tap,
                slots: Arc::clone(&slot_of_tap),
                audio_target,
                rate,
                count,
                started,
            });
            let (pipeline, formats) = match build(range, tap, &mut taps, &mut slots) {
                // The source checks the start against its own estimate of its length, which
                // can end a frame before the one the preview was given: a start that near the
                // end and refused is past it.
                Err(_) if promised.is_some_and(|f| self.first + END_SLACK_FRAMES >= f) => {
                    return Err(RunFailed::PastEnd);
                }
                built => built?,
            };
            let seconds = pipeline
                .source_seconds()
                .map(|s| s + range.map_or(0.0, |r| r.start));
            let info = Info::of(formats[0].clone(), seconds);
            if info.frame_rate != rate {
                rate = info.frame_rate;
                continue;
            }
            {
                let mut cache = lock(&self.cache);
                if cache.generation == self.generation {
                    cache.fields_per_frame = u64::from(info.fields_per_frame);
                    cache.audio_target = audio_target;
                    cache.audio_slots = (0..slots.len())
                        .filter_map(|slot| {
                            let tap = slot_of_tap.iter().position(|&s| s == Some(slot))?;
                            Some((slots[slot], formats.get(tap)?.clone()))
                        })
                        .collect();
                }
            }
            lock(&self.state).info = Some(info);
            break pipeline;
        };
        if self.cancel.is_cancelled() {
            return Ok(());
        }
        let options = RunOptions {
            mode: ExecMode::Pipelined,
            cancel: self.cancel.clone(),
            stats: Some(Arc::clone(&self.stats)),
            ..RunOptions::default()
        };
        pipeline.run(&options).map(drop).map_err(RunFailed::Run)
    }
}

/// What a run's tap needs to know about the taps.
struct TapPlan {
    /// The tap that drives the run: the picture's, or an audio target's.
    picture: usize,
    /// Each tap's audio slot, for the metered ports.
    slots: Arc<Vec<Option<usize>>>,
    audio_target: bool,
    /// The frame rate, to file audio blocks under their frames.
    rate: Rational,
    /// The next frame, counted from the run's first.
    count: Arc<AtomicU64>,
    started: Instant,
}

impl Run {
    /// The tap that files each unit in the cache: frames on the picture tap, counted from
    /// `count`; audio blocks on the metered ports' taps; the raw fields of an `[ANALOG-VIDEO]`
    /// target on the other.
    fn tap(&self, plan: TapPlan) -> TapFn {
        let cache = Arc::clone(&self.cache);
        let state = Arc::clone(&self.state);
        let goal = Arc::clone(&self.goal);
        let cancel = self.cancel.clone();
        let notify = Arc::clone(&self.notify);
        let repaint = Arc::clone(&self.notify);
        let (generation, wanted) = (self.generation, self.wanted);
        let delivered = move |n: u64| {
            {
                let mut state = lock(&state);
                state.next = n + 1;
                if n == wanted {
                    state.reached = Some(plan.started.elapsed());
                }
            }
            notify();
            if n >= goal.load(Ordering::SeqCst) {
                cancel.cancel();
            }
        };
        Arc::new(move |tap, unit| {
            if let Some(slot) = plan.slots.get(tap).copied().flatten() {
                let (Some(block), Some(block_rate)) = (block_index(&unit), block_rate(&unit))
                else {
                    return;
                };
                let frame = if plan.audio_target {
                    block
                } else {
                    (block as f64 * plan.rate.to_f64() / block_rate.to_f64() + 1e-6).floor() as u64
                };
                lock(&cache).insert_audio(generation, frame, slot, unit);
                if tap == plan.picture {
                    delivered(block);
                } else {
                    repaint();
                }
                return;
            }
            if tap != plan.picture {
                lock(&cache).insert_field(generation, unit);
                return;
            }
            let Signal::DigitalVideo(frame) = &*unit else {
                return;
            };
            let n = plan.count.fetch_add(1, Ordering::SeqCst);
            let picture = Arc::new(Picture::of(frame));
            lock(&cache).insert(generation, n, Entry { unit, picture });
            delivered(n);
        })
    }
}

enum RunFailed {
    Run(RunError),
    Other(String),
    /// The run would start after the source's last frame.
    PastEnd,
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::signal::{Colorimetry, FrameFormat, Range as SignalRange, Subsampling};

    fn format(subsampling: Subsampling, scan: Scan) -> FrameFormat {
        FrameFormat {
            width: 8,
            height: 8,
            color_model: ColorModel::YCbCr,
            subsampling,
            siting: mrvs_core::signal::ChromaSiting::Left,
            bit_depth: 8,
            range: SignalRange::Limited,
            colorimetry: Colorimetry::Bt601_625,
            scan,
            frame_rate: Rational::integer(25),
            par: Rational::new(16, 15),
        }
    }

    #[test]
    fn colours_convert_with_the_frames_matrix() {
        let mut frame = Frame::new(format(Subsampling::S422, Scan::Progressive)).unwrap();
        // 75% red in BT.601: Y' 0.2243, Pb −0.1267, Pr 0.375.
        let [r, g, b] = [0.75, 0.0, 0.0];
        let [y, pb, pr] = Matrix::BT601.to_ypbpr([r, g, b]);
        frame.plane_mut(0).data_mut().fill(y as f32);
        frame.plane_mut(1).data_mut().fill(pb as f32);
        frame.plane_mut(2).data_mut().fill(pr as f32);
        let p = Picture::of(&frame);
        assert_eq!((p.width, p.height), (8, 8));
        assert!((p.aspect - 16.0 / 15.0).abs() < 1e-9);
        for px in p.rgba.chunks(4) {
            assert_eq!(px, [191, 0, 0, 255]);
        }
    }

    #[test]
    fn a_field_repeats_its_rows() {
        let mut frame = Frame::new(format(
            Subsampling::S420,
            Scan::Interlaced(mrvs_core::signal::FieldOrder::Bff),
        ))
        .unwrap();
        for y in 0..8 {
            frame
                .plane_mut(0)
                .row_mut(y)
                .fill(if y % 2 == 0 { 1.0 } else { 0.0 });
        }
        let entry = Entry {
            picture: Arc::new(Picture::of(&frame)),
            unit: Arc::new(Signal::DigitalVideo(frame)),
        };
        // Bottom field first: field 0 is the odd rows (black), field 1 the even rows.
        let row = |p: &Picture, y: usize| p.rgba[y * p.width * 4];
        let first = entry.field_picture(0);
        let second = entry.field_picture(1);
        assert!((0..8).all(|y| row(&first, y) < 20));
        assert!((0..8).all(|y| row(&second, y) > 200));
    }
}
