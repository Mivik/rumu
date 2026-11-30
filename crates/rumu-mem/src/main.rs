use std::process::ExitCode;

use clap::Parser;
use rumu_mem::cli::{Cli, execute};
use rumu_mem::conn::ConnectionConfig;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(out) => {
            if !out.is_empty() {
                print!("{out}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<String> {
    let parsed = cli.into_parsed()?;
    let config = ConnectionConfig::resolve(&parsed.overrides);
    execute(&parsed, &config).await
}
