use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};

const USAGE: &str =
    "usage: my-memory-mcp --data-dir <absolute-path> [--setup --allow-root <absolute-path> ...]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("my-memory-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first
        .as_ref()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        ensure!(args.next().is_none(), USAGE);
        eprintln!("{USAGE}");
        return Ok(());
    }
    ensure!(first.is_some_and(|arg| arg == "--data-dir"), USAGE);
    let Some(data_dir) = args
        .next()
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
    else {
        bail!(USAGE);
    };
    let setup = args.next();
    ensure!(setup.as_ref().is_none_or(|mode| mode == "--setup"), USAGE);
    let mut roots = Vec::new();
    while let Some(flag) = args.next() {
        ensure!(flag == "--allow-root" && roots.len() < 128, USAGE);
        let root = args
            .next()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .context(USAGE)?;
        roots.push(root);
    }
    ensure!(setup.is_none() || !roots.is_empty(), USAGE);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("could not initialize MCP runtime")?;
    let result = if setup.is_some() {
        runtime.block_on(my_memory::setup::serve(
            data_dir,
            roots,
            std::env::var_os("HOME").map(PathBuf::from),
        ))
    } else {
        runtime.block_on(my_memory::mcp::serve(data_dir))
    };
    // A failing transport can leave an uncancellable read on Tokio's stdin worker.
    runtime.shutdown_background();
    result
}
