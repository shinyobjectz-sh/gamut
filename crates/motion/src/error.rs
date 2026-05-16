use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MotionError {
    #[error("io error reading {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("yaml parse error in {path}: {source}")]
    Yaml {
        path: PathBuf,
        #[source]
        source: serde_yaml::Error,
    },

    #[error("missing front matter in {path} (expected leading `---` block)")]
    MissingFrontMatter { path: PathBuf },

    #[error("unterminated front matter in {path} (no closing `---`)")]
    UnterminatedFrontMatter { path: PathBuf },

    #[error("circular extends: detected: {chain:?}")]
    CircularExtends { chain: Vec<PathBuf> },

    #[error("front matter is not a YAML mapping in {path}")]
    NotAMapping { path: PathBuf },
}
