//! Starts the viewer from the command line.

use std::process::ExitCode;

use devesh_md_reader::cli::{self, Command};
use devesh_md_reader::mac;

const NAME: &str = env!("CARGO_PKG_NAME");

fn main() -> ExitCode {
    let files = match cli::parse(std::env::args_os().skip(1)) {
        Command::Open(files) => files,
        Command::Help => {
            print!("{}", cli::HELP);
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("{NAME} {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Command::Unknown(option) => {
            eprintln!("{NAME}: unknown option {option} (try --help)");
            return ExitCode::from(2);
        }
    };
    let mut found = Vec::new();
    for file in &files {
        match cli::check(file) {
            Ok(path) => found.push(path),
            Err(problem) => eprintln!("{NAME}: {problem}"),
        }
    }
    if found.is_empty() && !files.is_empty() {
        return ExitCode::FAILURE;
    }
    mac::run(
        found,
        std::env::current_dir().unwrap_or_else(|_| "/".into()),
    );
    ExitCode::SUCCESS
}
