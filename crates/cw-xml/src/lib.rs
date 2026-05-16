//! CW XML v0: XML-first video intent parsing, validation, and timeline resolution.

pub mod cwtest;
pub mod diagnostic;
pub mod edit_ir;
pub mod ir;
pub mod package;
pub mod parse;
pub mod time;
pub mod timeline;
pub mod validate;

pub use cwtest::{
    parse_test_spec, run_cw_xml_tests, CwXmlTestAssertion, CwXmlTestEvidence, CwXmlTestReport,
    CwXmlTestSpec,
};
pub use diagnostic::{Diagnostic, DiagnosticReport, Severity};
pub use edit_ir::{
    compile_document, compile_timeline, ColorwaveTimeline, CompilePackage, EditIr, FfmpegPlan,
    HyperFramesPlan,
};
pub use ir::*;
pub use package::write_compile_package;
pub use parse::parse_document;
pub use time::{parse_time, Fps, FrameTime};
pub use timeline::{resolve_timeline, ResolvedTimeline};
pub use validate::validate;

#[derive(Debug, thiserror::Error)]
pub enum CwXmlError {
    #[error("XML parse error: {0}")]
    Xml(String),
    #[error("expected root element <cw-xml>, found <{0}>")]
    WrongRoot(String),
    #[error("invalid time value `{value}`: {reason}")]
    InvalidTime { value: String, reason: String },
    #[error("validation failed with {0} error(s)")]
    ValidationFailed(usize),
    #[error("compile error: {0}")]
    Compile(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("TOML error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("test error: {0}")]
    Test(String),
}
