//! `mrvs`: the MRVS command-line interface.

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// MRVS: Modular Retro Video Simulator.
#[derive(Parser)]
#[command(name = "mrvs", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the linked FFmpeg version, licence and required encoders.
    Info,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Info => info(),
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
