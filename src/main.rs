use clap::{Parser, Subcommand};
use playproof::{Context, Outcome, bench, extensions, improve, inspect, mcp, scan, score, throttle, tools};
use std::process::ExitCode;

/// Finds bugs, race conditions and slow spots in games, and keeps only the changes that really help.
#[derive(Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {
    /// Print the result as JSON (for agents and scripts)
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Look for bugs, race risks and slow code in a game's source
    Scan(scan::Args),
    /// Run a game and measure frame times, CPU, memory and crashes
    Bench(bench::Args),
    /// Run a game on simulated weaker hardware or a bad network
    Throttle(throttle::Args),
    /// Build, test, scan and benchmark a game, and give it one score
    Score(score::Args),
    /// Keep only the changes that improve the score
    Improve(improve::Args),
    /// Look inside a compiled game you own or may test
    Inspect(inspect::Args),
    /// List, create, build and run add-on features
    Ext(extensions::Args),
    /// Show which helper tools are installed, and install them
    Doctor(tools::Args),
    /// Serve these commands to an AI agent over MCP (stdio)
    Mcp(mcp::Args),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ctx = Context { json: cli.json };
    let result = match cli.command {
        Command::Scan(args) => scan::run(args, &ctx),
        Command::Bench(args) => bench::run(args, &ctx),
        Command::Throttle(args) => throttle::run(args, &ctx),
        Command::Score(args) => score::run(args, &ctx),
        Command::Improve(args) => improve::run(args, &ctx),
        Command::Inspect(args) => inspect::run(args, &ctx),
        Command::Ext(args) => extensions::run(args, &ctx),
        Command::Doctor(args) => tools::run(args, &ctx),
        Command::Mcp(args) => mcp::run(args, &ctx),
    };
    match result {
        Ok(Outcome::Good) => ExitCode::SUCCESS,
        Ok(Outcome::Bad) => ExitCode::from(1),
        Err(error) => {
            if ctx.json {
                println!("{}", serde_json::json!({ "error": format!("{error:#}") }));
            }
            eprintln!("error: {error:#}");
            ExitCode::from(2)
        }
    }
}
