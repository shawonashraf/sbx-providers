use std::io;
use std::process::ExitCode;

use clap::Parser;
use sbx_providers::{Cli, SystemSbxRunner, default_config_path, execute};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config_path = match default_config_path() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Error: {err:#}");
            return ExitCode::FAILURE;
        }
    };

    let mut stdout = io::stdout().lock();
    if let Err(err) = execute(cli, &config_path, &SystemSbxRunner, &mut stdout) {
        eprintln!("Error: {err:#}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
