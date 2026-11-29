use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};

const USAGE: &str = "usage: my-memory-mcp --data-dir <absolute-path>";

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
    ensure!(args.next().is_none(), USAGE);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("could not initialize MCP runtime")?;
    let result = runtime.block_on(my_memory::mcp::serve(data_dir));
    // A failing transport can leave an uncancellable read on Tokio's stdin worker.
    runtime.shutdown_background();
    result
}
