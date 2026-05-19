//! `gamut screenplay parse` handler.

use std::path::PathBuf;
use std::process::ExitCode;

/// Parse a Fountain screenplay to JSON.
pub fn run(path: PathBuf, pretty: bool, out: Option<PathBuf>) -> ExitCode {
    let src = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("read {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let screenplay = match fountain::parse(&src) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("parse {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let json = if pretty {
        serde_json::to_string_pretty(&screenplay)
    } else {
        serde_json::to_string(&screenplay)
    };
    match (json, out) {
        (Ok(s), Some(p)) => {
            if let Err(e) = std::fs::write(&p, &s) {
                eprintln!("write {}: {e}", p.display());
                return ExitCode::from(2);
            }
            eprintln!("wrote {}", p.display());
            ExitCode::SUCCESS
        }
        (Ok(s), None) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        (Err(e), _) => {
            eprintln!("serialize: {e}");
            ExitCode::from(2)
        }
    }
}
