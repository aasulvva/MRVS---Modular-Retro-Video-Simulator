//! Test-only modules and helpers shared by the integration tests.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use mrvs_core::Rational;
use mrvs_core::graph::{ExecMode, Graph, NodeId, RunOptions};
use mrvs_core::module::{
    AvPair, Category, Connections, Context, EnumOption, Flow, Module, ModuleDescriptor,
    ModuleError, Outputs, ParamHints, ParamKind, ParamSpec, ParamValue, Params, PathRole, PortSpec,
    Ports, Registry, Setup, Unit, check_av_formats,
};
use mrvs_core::signal::{
    AnalogField, AnalogFormat, AudioBlock, AudioClock, ChannelLayout, ChromaSiting, ColorModel,
    Colorimetry, DigitalAudioFormat, FieldOrder, Frame, FrameFormat, Range, Scan, Signal,
    SignalFormat, SignalKind, Subsampling,
};
use mrvs_core::standards::ColorSystem;
use rand::RngExt;
use rand_distr::{Distribution, Normal};
use rayon::prelude::*;

// ---------------------------------------------------------------------------------------------
// Test modules

pub fn int_param(id: &'static str, max: i64, default: i64) -> ParamSpec {
    ParamSpec {
        id,
        name: id,
        description: "",
        group: "",
        advanced: false,
        kind: ParamKind::Int {
            min: 0,
            max,
            unit: Unit::None,
        },
        default: ParamValue::Int(default),
        hints: ParamHints::default(),
    }
}

pub fn format() -> FrameFormat {
    FrameFormat {
        width: 720,
        height: 480,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S422,
        siting: ChromaSiting::Left,
        bit_depth: 10,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt601_525,
        scan: Scan::Interlaced(FieldOrder::Tff),
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::new(10, 11),
    }
}

/// Frames whose content depends only on the frame index.
pub struct Generator {
    frames: u64,
    next: u64,
}

impl Module for Generator {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("out", SignalKind::DigitalVideo)],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![SignalFormat::DigitalVideo(format())])
    }
    fn generate(&mut self, out: &mut Outputs, _: &Context) -> Result<Flow, ModuleError> {
        if self.next == self.frames {
            return Ok(Flow::Done);
        }
        let mut frame = Frame::new(format())?;
        let k = self.next as f32;
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            let w = plane.width() as usize;
            for (i, v) in plane.data_mut().iter_mut().enumerate() {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                // Exact arithmetic only (no `sin`), so the pattern is the same on every platform.
                let t = (x * 0.013 + y * 0.029 + k * 0.7 + p as f32).fract();
                *v = t * t * (3.0 - 2.0 * t);
            }
        }
        out.push(0, Signal::DigitalVideo(frame));
        self.next += 1;
        Ok(Flow::Continue)
    }
    fn expected_units(&self) -> Option<u64> {
        Some(self.frames)
    }
}

/// A source of analog fields, for kind-mismatch tests.
pub struct AnalogSource;

impl Module for AnalogSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![SignalFormat::AnalogVideo(AnalogFormat::composite(
            ColorSystem::NtscM,
            1,
        ))])
    }
    fn generate(&mut self, out: &mut Outputs, _: &Context) -> Result<Flow, ModuleError> {
        let field = AnalogField::new(AnalogFormat::composite(ColorSystem::NtscM, 1), 0)?;
        out.push(0, Signal::AnalogVideo(field));
        Ok(Flow::Done)
    }
}

/// Non-linear per-sample maths, row-parallel with rayon, modifying the frame in place.
pub struct Gain;

impl Module for Gain {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::DigitalVideo)],
        }
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::DigitalVideo(mut frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput("expected a frame".into()));
        };
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            let w = plane.width() as usize;
            plane.data_mut().par_chunks_mut(w).for_each(|row| {
                for v in row {
                    *v = (*v * 1.37 + 0.11).tanh().powf(1.3);
                }
            });
        }
        out.push(0, Signal::DigitalVideo(frame));
        Ok(())
    }
}

/// Emits each input, then an altered copy: two units per input.
pub struct Doubler;

impl Module for Doubler {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let mut copy = (*input).clone();
        if let Signal::DigitalVideo(frame) = &mut copy {
            frame
                .plane_mut(0)
                .data_mut()
                .iter_mut()
                .for_each(|v| *v = 1.0 - *v);
        }
        out.push_shared(0, input);
        out.push(0, copy);
        Ok(())
    }
}

pub struct Passthrough;

impl Module for Passthrough {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        out.push_shared(0, input);
        Ok(())
    }
}

/// Holds every input back and emits them one per [`Module::drain`] call, after the end.
pub struct Hoarder {
    held: std::collections::VecDeque<Arc<Signal>>,
}

impl Module for Hoarder {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        self.held.push_back(input);
        Ok(())
    }
    fn drain(&mut self, out: &mut Outputs, _: &Context) -> Result<Flow, ModuleError> {
        match self.held.pop_front() {
            Some(unit) => {
                out.push_shared(0, unit);
                Ok(Flow::Continue)
            }
            None => Ok(Flow::Done),
        }
    }
}

/// Fails (`mode` 0), panics (`mode` 1) or emits a wrong format (`mode` 2) at unit `at`.
pub struct Faulty {
    at: i64,
    mode: i64,
    seen: i64,
}

impl Module for Faulty {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        self.seen += 1;
        if self.seen == self.at {
            match self.mode {
                0 => return Err(ModuleError::Other("tape snapped".into())),
                1 => panic!("head clog"),
                _ => {
                    let wrong = Frame::new(FrameFormat {
                        width: 704,
                        ..format()
                    })?;
                    out.push(0, Signal::DigitalVideo(wrong));
                    return Ok(());
                }
            }
        }
        out.push_shared(0, input);
        Ok(())
    }
}

/// Seeded noise on luma: Gaussian or uniform, one generator per line from `ctx.seeder`, lines in
/// parallel. Has one parameter of every kind, for file round-trip tests.
pub struct Noise {
    amount: f32,
    gaussian: bool,
    enabled: bool,
    variation: u64,
    field: u64,
}

pub const DISTRIBUTIONS: &[EnumOption] = &[
    EnumOption {
        id: "gaussian",
        label: "Gaussian",
    },
    EnumOption {
        id: "uniform",
        label: "Uniform",
    },
];

pub fn noise_params() -> Vec<ParamSpec> {
    let spec = |id, kind, default| ParamSpec {
        id,
        name: id,
        description: "",
        group: "",
        advanced: false,
        kind,
        default,
        hints: ParamHints::default(),
    };
    vec![
        spec(
            "amount",
            ParamKind::Float {
                min: 0.0,
                max: 1.0,
                unit: Unit::None,
            },
            ParamValue::Float(0.05),
        ),
        spec(
            "distribution",
            ParamKind::Enum {
                options: DISTRIBUTIONS,
            },
            ParamValue::Enum("gaussian".into()),
        ),
        spec("enabled", ParamKind::Bool, ParamValue::Bool(true)),
        spec("variation", ParamKind::Seed, ParamValue::Seed(0)),
        int_param("unused", 10, 3),
    ]
}

impl Module for Noise {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let field = self.field;
        self.field += 1;
        if !self.enabled {
            out.push_shared(0, input);
            return Ok(());
        }
        let Signal::DigitalVideo(mut frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput("expected a frame".into()));
        };
        let seeder = ctx.seeder.stream(self.variation as u32);
        let (amount, gaussian) = (self.amount, self.gaussian);
        let normal = Normal::new(0.0f32, amount).map_err(|e| ModuleError::Other(e.to_string()))?;
        let plane = frame.plane_mut(0);
        let w = plane.width() as usize;
        plane
            .data_mut()
            .par_chunks_mut(w)
            .enumerate()
            .for_each(|(line, row)| {
                let mut rng = seeder.rng(field, line as u32);
                for v in row {
                    *v += if gaussian {
                        normal.sample(&mut rng)
                    } else {
                        (rng.random::<f32>() - 0.5) * amount
                    };
                }
            });
        out.push(0, Signal::DigitalVideo(frame));
        Ok(())
    }
}

/// Results of the hash sinks, keyed by the sink's `slot` parameter.
pub static RESULTS: Mutex<BTreeMap<i64, (u64, u64)>> = Mutex::new(BTreeMap::new());
pub static NEXT_SLOT: AtomicI64 = AtomicI64::new(1);

/// FNV-1a over every sample's bits, in arrival order.
pub struct HashSink {
    slot: i64,
    hash: u64,
    count: u64,
    /// The file it claims to write (`test.file-sink`), for `Pipeline::output_files`.
    file: Option<std::path::PathBuf>,
}

impl Module for HashSink {
    fn output_files(&self) -> Vec<std::path::PathBuf> {
        self.file.iter().cloned().collect()
    }

    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalVideo)],
            outputs: vec![],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![])
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        if let Signal::DigitalVideo(frame) = &*input {
            for plane in frame.planes() {
                for v in plane.data() {
                    for b in v.to_bits().to_le_bytes() {
                        self.hash = (self.hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
                    }
                }
            }
        }
        self.count += 1;
        Ok(())
    }
    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        RESULTS
            .lock()
            .unwrap()
            .insert(self.slot, (self.hash, self.count));
        Ok(())
    }
}

pub fn path_param(id: &'static str, role: PathRole) -> ParamSpec {
    ParamSpec {
        id,
        name: id,
        description: "",
        group: "",
        advanced: false,
        kind: ParamKind::Path {
            role,
            extensions: &[],
        },
        default: ParamValue::Path(String::new()),
        hints: ParamHints::default(),
    }
}

static SETUPS: Mutex<BTreeMap<i64, Setup>> = Mutex::new(BTreeMap::new());

/// The [`Setup`] a `test.file-source` with `slot` received.
pub fn setup_of(slot: i64) -> Option<Setup> {
    SETUPS.lock().unwrap().get(&slot).cloned()
}

/// A source with a file path, like a real file input: it records its [`Setup`] and refuses to
/// configure without one or with an empty path. Produces two generator frames.
pub struct FileSource {
    slot: i64,
    has_file: bool,
    setup: Option<Setup>,
    inner: Generator,
}

impl Module for FileSource {
    fn ports(&self) -> Ports {
        self.inner.ports()
    }
    fn setup(&mut self, setup: &Setup) {
        SETUPS.lock().unwrap().insert(self.slot, setup.clone());
        self.setup = Some(setup.clone());
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        if self.setup.is_none() {
            return Err(ModuleError::Other("configured before setup".into()));
        }
        if !self.has_file {
            return Err(ModuleError::Other("no input file".into()));
        }
        self.inner.configure(inputs)
    }
    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        self.inner.generate(out, ctx)
    }
}

// ---------------------------------------------------------------------------------------------
// Audio (#94)

/// The test A/V source's audio: 48 kHz stereo, 16-bit, in blocks at `rate`.
pub fn audio_format(rate: Rational) -> DigitalAudioFormat {
    DigitalAudioFormat::new(AudioClock::new(48_000, ChannelLayout::Stereo, rate), 16)
}

/// Frames as [`Generator`]'s on output 0, and on output 1 a block of seeded noise for each:
/// blocks at the frames' rate (or 25/s with `wrong_rate`), skipping block `skip`. Honours a
/// range, numbering its units from the range's first.
pub struct AvSource {
    video: Generator,
    audio: DigitalAudioFormat,
    skip: u64,
    first: u64,
}

impl Module for AvSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("audio", SignalKind::DigitalAudio),
            ],
        }
    }
    fn setup(&mut self, setup: &Setup) {
        if let Some(range) = setup.range {
            self.first = range.first_unit(format().frame_rate);
            self.video.frames += self.first;
            self.video.next = self.first;
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![
            SignalFormat::DigitalVideo(format()),
            SignalFormat::DigitalAudio(self.audio),
        ])
    }
    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let k = self.video.next;
        let flow = self.video.generate(out, ctx)?;
        if flow == Flow::Done {
            return Ok(flow);
        }
        let k = if k >= self.skip { k + 1 } else { k };
        let mut block = AudioBlock::new(self.audio, k)?;
        let lsb = self.audio.lsb() as f32;
        for c in 0..block.channel_count() {
            let mut rng = ctx.seeder.rng(k, c as u32);
            for v in block.channel_mut(c) {
                *v = f32::from(rng.random_range(-1000i16..1000)) * lsb;
            }
        }
        out.push(1, Signal::DigitalAudio(block));
        Ok(flow)
    }
    fn expected_units(&self) -> Option<u64> {
        Some(self.video.frames - self.first)
    }
}

/// Video and audio in lock-step through [`AvPair`]: each frame gets its block's first sample
/// added to its first value (so the output shows the pairing), and both go out. Frames left
/// without audio go out alone; spare audio is dropped.
pub struct AvJoin {
    pairs: AvPair,
}

impl Module for AvJoin {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("audio", SignalKind::DigitalAudio),
            ],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("audio", SignalKind::DigitalAudio),
            ],
        }
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [video, audio] = inputs else {
            return Err(ModuleError::InvalidInput("video and audio".into()));
        };
        check_av_formats(video, audio)?;
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        match port {
            0 => self.pairs.push_video(input)?,
            _ => self.pairs.push_audio(input)?,
        }
        while let Some((video, audio)) = self.pairs.next_pair()? {
            let (Signal::DigitalVideo(frame), Signal::DigitalAudio(block)) = (&*video, &*audio)
            else {
                unreachable!("checked by AvPair and the ports");
            };
            let mut frame = frame.clone();
            frame.plane_mut(0).data_mut()[0] += block.channel(0)[0];
            out.push(0, Signal::DigitalVideo(frame));
            out.push_shared(1, audio);
        }
        Ok(())
    }
    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        let (video, _) = self.pairs.take_leftovers();
        for v in video {
            out.push_shared(0, v);
        }
        Ok(())
    }
}

/// Holds every audio block back until its input ends, so a join downstream must buffer the
/// other side.
pub struct AudioHoarder {
    held: Vec<Arc<Signal>>,
}

impl Module for AudioHoarder {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalAudio)],
            outputs: vec![PortSpec::new("out", SignalKind::DigitalAudio)],
        }
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        self.held.push(input);
        Ok(())
    }
    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        for b in self.held.drain(..) {
            out.push_shared(0, b);
        }
        Ok(())
    }
}

/// The first audio block's index and first sample, by sink slot.
pub static AUDIO_FIRST: Mutex<BTreeMap<i64, (u64, u64)>> = Mutex::new(BTreeMap::new());

/// FNV-1a over every block's index, first sample and samples, in arrival order, into
/// [`RESULTS`]; the first block's position into [`AUDIO_FIRST`].
pub struct AudioHashSink {
    slot: i64,
    hash: u64,
    count: u64,
}

impl Module for AudioHashSink {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalAudio)],
            outputs: vec![],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![])
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::DigitalAudio(block) = &*input else {
            return Err(ModuleError::InvalidInput("audio".into()));
        };
        if self.count == 0 {
            AUDIO_FIRST
                .lock()
                .unwrap()
                .insert(self.slot, (block.block_index(), block.first_sample()));
        }
        let mut eat = |bytes: &[u8]| {
            for b in bytes {
                self.hash = (self.hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        eat(&block.block_index().to_le_bytes());
        eat(&block.first_sample().to_le_bytes());
        for c in block.channels() {
            for v in c {
                eat(&v.to_bits().to_le_bytes());
            }
        }
        self.count += 1;
        Ok(())
    }
    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        RESULTS
            .lock()
            .unwrap()
            .insert(self.slot, (self.hash, self.count));
        Ok(())
    }
}

/// What each `test.connect-probe` was told about its ports, by slot.
pub static CONNECTIONS: Mutex<BTreeMap<i64, Connections>> = Mutex::new(BTreeMap::new());

/// A source with two outputs (video, then audio) that records [`Module::connect`].
pub struct ConnectProbe {
    slot: i64,
    inner: AvSource,
}

impl Module for ConnectProbe {
    fn ports(&self) -> Ports {
        self.inner.ports()
    }
    fn connect(&mut self, connections: &Connections) {
        CONNECTIONS
            .lock()
            .unwrap()
            .insert(self.slot, connections.clone());
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        self.inner.configure(inputs)
    }
    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        self.inner.generate(out, ctx)
    }
}

/// What each `test.av-sink` saw, by slot: its connections, how many input formats `configure`
/// got, and the video and audio units that arrived.
pub static AV_SINKS: Mutex<BTreeMap<i64, (Connections, usize, u64, u64)>> =
    Mutex::new(BTreeMap::new());

/// A sink with a video input and an optional audio input, like `output.video_file`.
pub struct AvSink {
    slot: i64,
    seen: (Connections, usize, u64, u64),
}

impl Module for AvSink {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::optional("audio", SignalKind::DigitalAudio),
            ],
            outputs: vec![],
        }
    }
    fn connect(&mut self, connections: &Connections) {
        self.seen.0 = connections.clone();
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        self.seen.1 = inputs.len();
        if let [_, audio] = inputs
            && audio.kind() != SignalKind::DigitalAudio
        {
            return Err(ModuleError::InvalidInput("audio".into()));
        }
        Ok(vec![])
    }
    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        match (port, &*input) {
            (0, Signal::DigitalVideo(_)) => self.seen.2 += 1,
            (1, Signal::DigitalAudio(_)) => self.seen.3 += 1,
            _ => return Err(ModuleError::InvalidInput("wrong port".into())),
        }
        Ok(())
    }
    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        AV_SINKS
            .lock()
            .unwrap()
            .insert(self.slot, self.seen.clone());
        Ok(())
    }
}

pub fn registry() -> Registry {
    let mut r = Registry::new();
    let mut add = |type_id, category, params, factory| {
        r.register(ModuleDescriptor {
            type_id,
            name: type_id,
            category,
            description: "",
            params,
            presets: vec![],
            macros: Vec::new(),
            factory,
        })
        .unwrap();
    };
    add(
        "test.generator",
        Category::Input,
        vec![int_param("frames", 100_000, 12)],
        |p| {
            Ok(Box::new(Generator {
                frames: p.i64("frames") as u64,
                next: 0,
            }))
        },
    );
    add(
        "test.file-source",
        Category::Input,
        vec![
            path_param("file", PathRole::Input),
            int_param("slot", i64::MAX, 0),
        ],
        |p| {
            Ok(Box::new(FileSource {
                slot: p.i64("slot"),
                has_file: p.path("file").is_some(),
                setup: None,
                inner: Generator { frames: 2, next: 0 },
            }))
        },
    );
    add(
        "test.file-sink",
        Category::Output,
        vec![
            path_param("file", PathRole::Output),
            int_param("slot", i64::MAX, 0),
        ],
        |p| {
            Ok(Box::new(HashSink {
                slot: p.i64("slot"),
                hash: 0xcbf2_9ce4_8422_2325,
                count: 0,
                file: p.path("file").map(Into::into),
            }))
        },
    );
    add("test.analog-source", Category::Input, vec![], |_| {
        Ok(Box::new(AnalogSource))
    });
    add(
        "test.av-source",
        Category::Input,
        vec![
            int_param("frames", 100_000, 12),
            int_param("skip", i64::MAX, i64::MAX),
            int_param("wrong_rate", 1, 0),
        ],
        |p| {
            let rate = if p.i64("wrong_rate") == 1 {
                Rational::integer(25)
            } else {
                format().frame_rate
            };
            Ok(Box::new(AvSource {
                video: Generator {
                    frames: p.i64("frames") as u64,
                    next: 0,
                },
                audio: audio_format(rate),
                skip: p.i64("skip") as u64,
                first: 0,
            }))
        },
    );
    add(
        "test.connect-probe",
        Category::Input,
        vec![int_param("slot", i64::MAX, 0)],
        |p| {
            Ok(Box::new(ConnectProbe {
                slot: p.i64("slot"),
                inner: AvSource {
                    video: Generator { frames: 2, next: 0 },
                    audio: audio_format(format().frame_rate),
                    skip: u64::MAX,
                    first: 0,
                },
            }))
        },
    );
    add("test.av-join", Category::Utility, vec![], |_| {
        Ok(Box::new(AvJoin {
            pairs: AvPair::new(),
        }))
    });
    add("test.audio-hoarder", Category::Utility, vec![], |_| {
        Ok(Box::new(AudioHoarder { held: Vec::new() }))
    });
    add(
        "test.audio-sink",
        Category::Output,
        vec![int_param("slot", i64::MAX, 0)],
        |p| {
            Ok(Box::new(AudioHashSink {
                slot: p.i64("slot"),
                hash: 0xcbf2_9ce4_8422_2325,
                count: 0,
            }))
        },
    );
    add(
        "test.av-sink",
        Category::Output,
        vec![int_param("slot", i64::MAX, 0)],
        |p| {
            Ok(Box::new(AvSink {
                slot: p.i64("slot"),
                seen: Default::default(),
            }))
        },
    );
    add("test.gain", Category::Utility, vec![], |_| {
        Ok(Box::new(Gain))
    });
    add("test.doubler", Category::Utility, vec![], |_| {
        Ok(Box::new(Doubler))
    });
    add("test.noise", Category::Utility, noise_params(), |p| {
        Ok(Box::new(Noise {
            amount: p.f64("amount") as f32,
            gaussian: p.enum_id("distribution") == "gaussian",
            enabled: p.bool("enabled"),
            variation: p.seed("variation"),
            field: 0,
        }))
    });
    add("test.hoarder", Category::Utility, vec![], |_| {
        Ok(Box::new(Hoarder {
            held: Default::default(),
        }))
    });
    add("test.passthrough", Category::Utility, vec![], |_| {
        Ok(Box::new(Passthrough))
    });
    add(
        "test.faulty",
        Category::Utility,
        vec![int_param("at", 10_000_000, 5), int_param("mode", 2, 0)],
        |p| {
            Ok(Box::new(Faulty {
                at: p.i64("at"),
                mode: p.i64("mode"),
                seen: 0,
            }))
        },
    );
    add(
        "test.sink",
        Category::Output,
        vec![int_param("slot", i64::MAX, 0)],
        |p| {
            Ok(Box::new(HashSink {
                slot: p.i64("slot"),
                hash: 0xcbf2_9ce4_8422_2325,
                count: 0,
                file: None,
            }))
        },
    );
    r
}

pub fn node(
    g: &mut Graph,
    r: &Registry,
    type_id: &str,
    label: &str,
    set: &[(&str, i64)],
) -> NodeId {
    let overrides: Vec<(&str, ParamValue)> =
        set.iter().map(|(k, v)| (*k, ParamValue::Int(*v))).collect();
    let params: Params = r.params_for(type_id, None, &overrides).unwrap();
    g.add_node(type_id, label, params)
}

pub fn new_slot() -> i64 {
    NEXT_SLOT.fetch_add(1, Ordering::SeqCst)
}

pub fn result(slot: i64) -> (u64, u64) {
    RESULTS.lock().unwrap()[&slot]
}

pub fn options(mode: ExecMode, threads: usize) -> RunOptions {
    RunOptions {
        mode,
        threads,
        ..RunOptions::default()
    }
}

pub const MODES: [ExecMode; 2] = [ExecMode::Sequential, ExecMode::Pipelined];
