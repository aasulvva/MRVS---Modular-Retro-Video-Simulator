//! `mrvs`: the MRVS command-line interface. Renders pipelines saved by the GUI and inspects
//! them; see `mrvs help`.

mod args;
mod guide;
mod inspect;
mod modules;
mod pipeline;
mod render;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use mrvs_core::module::TimeRange;

use args::{Assignment, parse_assignment, parse_preset};
use mrvs_frontend::range::parse_range;

/// mimalloc rather than the system allocator (#205): glibc keeps a heap per thread, and every
/// preview run starts new threads, so freed frame buffers piled up across a session.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// MRVS: Modular Retro Video Simulator.
#[derive(Parser)]
#[command(name = "mrvs", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Render a pipeline: read the input video, run it through the modules, write the output.
    ///
    /// Example: mrvs render examples/web-x264.json -i tape.mov -o web.mp4 --range 1:00..1:30
    Render {
        #[command(flatten)]
        pipeline: PipelineArgs,
        #[arg(
            long,
            value_name = "START..END",
            value_parser = parse_range,
            help = "Render only part of the input: START..END, each as seconds or [hh:]mm:ss (for \
                    example 10:20.5, 1:30..2:00, 90.., ..2:00). A single `:` separates plain \
                    seconds."
        )]
        range: Option<TimeRange>,
        /// Worker threads for the modules (default: one per CPU).
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
        threads: Option<u16>,
        /// Overwrite the output if it exists.
        #[arg(short = 'y', long = "overwrite")]
        overwrite: bool,
    },
    /// Show a pipeline's nodes, parameters and connections, with the negotiated formats when
    /// the input can be read.
    Inspect {
        #[command(flatten)]
        pipeline: PipelineArgs,
    },
    /// List the module types with their ports, parameters and presets.
    Modules {
        /// Only this module type (`format.vhs`).
        #[arg(value_name = "TYPE")]
        type_id: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Print the impairment guide (Markdown): every damage setting's look, cause and value
    /// guide, and the presets.
    ///
    /// Example: mrvs guide --stills docs/impairments > docs/IMPAIRMENTS.md
    Guide {
        /// The stills' directory (with its stills.json, from scripts/impairment_stills.py),
        /// linked relative to its parent.
        #[arg(long, value_name = "DIR")]
        stills: Option<PathBuf>,
    },
    /// Check a pipeline file. With -i (and -o), also open the input and negotiate formats.
    Validate {
        #[command(flatten)]
        pipeline: PipelineArgs,
    },
    /// Show the linked FFmpeg version, licence and required encoders.
    Info,
}

/// The pipeline file and what to change in it.
#[derive(Args)]
struct PipelineArgs {
    /// The pipeline file saved by the GUI (.json). Relative paths inside it are relative to it.
    pipeline: PathBuf,
    /// The input video: sets the path of the pipeline's file input.
    #[arg(short, long, value_name = "FILE")]
    input: Option<PathBuf>,
    /// The output file: sets the path of the pipeline's file output. Repeat it for a pipeline
    /// with several: each file goes to the output that takes its extension, or name the node as
    /// LABEL=FILE.
    #[arg(short, long, value_name = "[LABEL=]FILE")]
    output: Vec<PathBuf>,
    /// Apply one of a node's presets (`mrvs modules` lists them) before any --set; NODE is a
    /// node's label or id. Repeatable.
    #[arg(long = "preset", value_name = "NODE=PRESET", value_parser = parse_preset)]
    preset: Vec<(String, String)>,
    /// Set a parameter, or a macro's level (0 … 7 or its name, as `vhs.tape=5`; `mrvs modules`
    /// lists them); NODE is a node's label or id. Applied in order. Repeatable.
    #[arg(long = "set", value_name = "NODE.PARAM=VALUE", value_parser = parse_assignment)]
    set: Vec<Assignment>,
    /// The pipeline's random seed (every random process derives from it).
    #[arg(long)]
    seed: Option<u64>,
    /// Load a file with unknown or invalid parameters, using their defaults (with warnings).
    #[arg(long)]
    lenient: bool,
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Render {
            pipeline,
            range,
            threads,
            overwrite,
        } => render::render(
            &pipeline,
            &render::RenderArgs {
                range,
                threads: threads.map(usize::from),
                overwrite,
            },
        ),
        Command::Inspect { pipeline } => inspect::inspect(&pipeline),
        Command::Modules { type_id, json } => modules::modules(type_id.as_deref(), json),
        Command::Guide { stills } => guide::guide(stills.as_deref()),
        Command::Validate { pipeline } => inspect::validate(&pipeline),
        Command::Info => return info(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn info() -> ExitCode {
    let info = match mrvs_io::ffmpeg_info() {
        Ok(info) => info,
        Err(err) => {
            eprintln!("error: failed to initialise FFmpeg: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("mrvs {}", env!("CARGO_PKG_VERSION"));
    println!(
        "FFmpeg: libavcodec {}, libavformat {}, libavutil {}",
        info.avcodec, info.avformat, info.avutil
    );
    println!("FFmpeg licence: {}", info.license);
    println!("Encoders:");
    for (name, ok) in &info.encoders {
        println!("  {} {name}", if *ok { "✓" } else { "✗" });
    }
    let missing = info.missing_encoders();
    if missing.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "error: missing encoders: {}. Install an FFmpeg build with them (see docs/DEVELOPMENT.md).",
            missing.join(", ")
        );
        ExitCode::FAILURE
    }
}
