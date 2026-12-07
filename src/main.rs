use std::{io::Read, process::ExitCode};

use pound::Parse;

use crate::config::FormatterConfig;

mod config;
mod format;
#[cfg(test)]
mod tests;

/// a configurable formatter for nix
#[derive(Parse, Debug)]
#[pound(name = "nix-furmat")]
struct Cli {
    /// files to format, `-` reads from stdin
    file: Vec<String>,
    /// write the result back to the files instead of printing it
    #[pound(short, long)]
    write: bool,
    /// change nothing, exit with status 1 if a file is not formatted
    #[pound(short, long)]
    check: bool,
}

enum Outcome {
    Unchanged,
    Changed,
    Failed,
}

fn run(cli: &Cli, file: &str) -> Outcome {
    let stdin = file == "-";
    let content = if stdin {
        let mut content = String::new();
        std::io::stdin()
            .read_to_string(&mut content)
            .map(|_| content)
    } else {
        std::fs::read_to_string(file)
    };
    let content = match content {
        Ok(content) => content,
        Err(e) => {
            eprintln!("{file}: failed to read: {e}");
            return Outcome::Failed;
        }
    };

    // stdin has no path, use the options a file in this directory would get
    let config = FormatterConfig::new(if stdin { "stdin.nix" } else { file });
    let output = match format::format_source(&content, &config) {
        Ok(output) => output,
        Err(e) => {
            for line in e.to_string().lines() {
                eprintln!("{file}:{line}");
            }
            return Outcome::Failed;
        }
    };

    let changed = output != content;
    if cli.check {
        if changed {
            eprintln!("{file}: not formatted");
        }
    } else if cli.write && !stdin {
        if changed && let Err(e) = std::fs::write(file, &output) {
            eprintln!("{file}: failed to write: {e}");
            return Outcome::Failed;
        }
    } else {
        print!("{output}");
    }

    if changed {
        Outcome::Changed
    } else {
        Outcome::Unchanged
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => e.exit(),
    };
    if cli.file.is_empty() {
        eprintln!("nix-furmat: no files given, see --help");
        return ExitCode::from(2);
    }

    let (mut changed, mut failed) = (false, false);
    for file in &cli.file {
        match run(&cli, file) {
            Outcome::Unchanged => {}
            Outcome::Changed => changed = true,
            Outcome::Failed => failed = true,
        }
    }

    if failed {
        ExitCode::from(2)
    } else if cli.check && changed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
