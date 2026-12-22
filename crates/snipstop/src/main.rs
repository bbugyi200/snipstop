mod app;
mod cli;
mod commands;
mod docs;
mod publish;
mod save;
mod style;

use clap::Parser;

use crate::cli::Cli;

fn main() {
    let cli = Cli::parse();
    let json = cli.json;
    match commands::run(cli) {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
        }
        Err(err) => {
            err.emit(json);
            std::process::exit(err.code);
        }
    }
}
