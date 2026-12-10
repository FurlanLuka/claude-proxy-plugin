use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

use crew_docs::agents::client::Client;
use crew_docs::agents::llm::Llm;
use crew_docs::config;
use crew_docs::eval;
use crew_docs::logging;
use crew_docs::map::store;
use crew_docs::pipeline::cost::CostGate;
use crew_docs::pipeline::inspect;
use crew_docs::pipeline::run::ScanOptions;
use crew_docs::pipeline::scan;
use crew_docs::serve::run::{self as serve, Server};
use crew_docs::view::server::View;

use crew_docs::config::DEFAULT_PORT;
/// Runs estimated below this spend without asking.
const ASK_ABOVE_DOLLARS: f64 = 1.0;

/// Maps your repos into features and shared systems, with one doc each that stays current as code changes.
#[derive(Parser)]
#[command(name = "crew-docs", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build the map, or catch up on what changed since the last scan.
    Scan {
        /// Config file (default: crew-docs.json in this folder, else this git repo with zero setup).
        #[arg(long)]
        config: Option<PathBuf>,
        /// No model calls: the script's draft boundaries without prose. Not the final split; the
        /// next scan with credentials redraws them.
        #[arg(long)]
        map_only: bool,
        /// Don't serve the live view while scanning.
        #[arg(long)]
        no_view: bool,
        /// Port for the live view (the next free one is used if taken).
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
        /// Map only files matching this glob, in every source (repeatable), e.g. to try one module of
        /// a large repo first: --include 'src/modules/billing/**'.
        #[arg(long)]
        include: Vec<String>,
        /// Spend without asking. Otherwise a run estimated above $1 asks first, and fails when there is
        /// no terminal to ask in.
        #[arg(long)]
        yes: bool,
    },
    /// Show what the script sees before any model call: entry points, routes, links between repos,
    /// and with --unit why a piece of code is or is not connected. Reads and writes no map.
    Inspect {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        include: Vec<String>,
        /// Part of a unit id, e.g. a file path or `service.ts#startSession`.
        #[arg(long)]
        unit: Option<String>,
    },
    /// Run as a server for a team: keep its own clones of the sources, check them every few minutes,
    /// update the docs when a branch moves, commit (and push) the map, and serve the view and an MCP
    /// endpoint for agents. Needs a url for every source and server.monthly_budget_dollars.
    Serve {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Serve the view of an existing map, and its MCP endpoint at /mcp.
    View {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
    },
    /// Run the prompt evals against the real model.
    Eval {
        /// Folder of eval cases.
        #[arg(long, default_value = "evals")]
        dir: PathBuf,
        /// Run only this case.
        #[arg(long)]
        case: Option<String>,
        /// Runs per case, to see how stable the answers are.
        #[arg(long, default_value_t = 1)]
        runs: u32,
    },
}

/// Yes only when someone at a terminal says so; with no terminal the run stops and says how to go on.
fn ask_to_spend(question: &str) -> bool {
    use std::io::{BufRead, IsTerminal, Write};

    if !std::io::stdin().is_terminal() {
        eprintln!("{question}. Not spending without approval: rerun with --yes, or --include to map part of it first.");
        return false;
    }

    eprint!("{question}. Continue? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();

    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }

    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("crew-docs: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<bool> {
    let cwd = std::env::current_dir().context("reading the current folder")?;

    match cli.command {
        Command::Scan { config, map_only, no_view, port, include, yes } => {
            let mut config = config::load(&cwd, config.as_deref())?;

            for source in &mut config.sources {
                source.include.extend(include.iter().cloned());
            }

            let client = if map_only { None } else { Some(Client::from_env()?) };
            logging::init(&config.output)?;
            let view = if no_view { None } else { Some(View::start(config.output.clone(), port)?) };

            if let Some(view) = &view {
                eprintln!("live view: {}", view.url());
            }

            let progress = |line: &str| eprintln!("{line}");
            let ask = |question: &str| yes || ask_to_spend(question);
            let gate = CostGate::new(ASK_ABOVE_DOLLARS, &ask);
            let summary = scan::run(
                &config,
                &ScanOptions { llm: client.as_ref().map(|c| c as &dyn Llm), progress: &progress, gate: Some(&gate), part_chars: None },
            )?;

            eprintln!(
                "done: {} entries, {} written, {} failed, {:.1}% covered, {} calls ({} in / {} out tokens). Map in {}",
                summary.entries,
                summary.written,
                summary.failed,
                summary.coverage_percent,
                summary.calls,
                summary.input_tokens,
                summary.output_tokens,
                config.output.display()
            );

            if map_only {
                eprintln!("map only: these are the script's draft boundaries; run scan with credentials for the real split and the docs");
            }

            eprintln!("browse it: crew-docs view");
            eprintln!(
                "point agents at it, e.g. in CLAUDE.md or AGENTS.md: \"Before planning, read {}: what exists, how it works, what to reuse.\"",
                config.output.join("overview.md").display()
            );

            Ok(summary.failed == 0)
        }
        Command::Inspect { config, include, unit } => {
            let mut config = config::load(&cwd, config.as_deref())?;

            for source in &mut config.sources {
                source.include.extend(include.iter().cloned());
            }

            print!("{}", inspect::run(&config, unit.as_deref())?);
            Ok(true)
        }
        Command::Serve { config } => {
            let budget = crew_docs::config::check_serve(&cwd, config.as_deref())?;
            let client = Client::from_env()?;
            let config = serve::prepare(&cwd, config.as_deref())?;
            logging::init(&config.output)?;
            let mut server = Server::new(config.clone(), budget, &client);
            let view = View::serve(config.output.clone(), config.server.listen, &config.server.hosts, server.status())?;

            if config.server.listen.ip().is_unspecified() {
                eprintln!(
                    "warning: listening on every network interface. There is no login: anyone who reaches this machine can read the docs. Prefer the machine's Tailscale address in server.listen"
                );
            }

            eprintln!(
                "serving {} (agents: {}mcp), checking {} sources every {} min, budget ${budget:.2} a month (UTC)",
                view.url(),
                view.url(),
                config.sources.len(),
                config.server.check_every.as_secs() / 60
            );
            server.run_forever()
        }
        Command::View { config, port } => {
            let config = config::load(&cwd, config.as_deref())?;

            if store::load(&config.output)?.is_none() {
                bail!("no map in {}: run crew-docs scan first", config.output.display());
            }

            // Browsing must work on a map nobody may write to; the log is for agents' searches only.
            if let Some(e) = logging::init_or_terminal(&config.output) {
                eprintln!("not logging searches: {e:#}");
            }

            let view = View::start(config.output.clone(), port)?;
            eprintln!("view: {} (Ctrl-C to stop; agents: {}mcp)", view.url(), view.url());
            view.wait();
            Ok(true)
        }
        Command::Eval { dir, case, runs } => {
            let client = Client::from_env()?;
            eval::run(&dir, case.as_deref(), runs, &client, &config::Models::default())
        }
    }
}
