use crate::time::Fps;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CwXmlDocument {
    pub version: Option<String>,
    pub fps: Option<Fps>,
    pub resolution: Option<Resolution>,
    pub aspect: Option<String>,
    pub assets: Vec<Asset>,
    pub analysis: Vec<AnalysisRef>,
    pub exports: Vec<ExportTarget>,
    pub sequences: Vec<Sequence>,
    pub unsupported_elements: Vec<UnsupportedElement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

impl Resolution {
    pub fn parse(value: &str) -> Option<Self> {
        let (width, height) = value.split_once('x')?;
        Some(Self {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sequence {
    pub id: String,
    pub duration: Option<String>,
    pub scenes: Vec<Scene>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub id: String,
    pub kind: String,
    pub src: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisRef {
    pub id: String,
    pub kind: String,
    pub asset: Option<String>,
    pub src: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportTarget {
    pub id: String,
    pub aspect: String,
    pub backend: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    pub id: String,
    pub duration: Option<String>,
    pub composition: Option<String>,
    pub shots: Vec<Shot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub id: String,
    pub duration: Option<String>,
    pub composition: Option<String>,
    pub clips: Vec<Clip>,
    pub layers: Vec<Layer>,
    pub captions: Vec<Caption>,
    pub constraints: Vec<Constraint>,
    pub animations: Vec<Animation>,
    pub transitions: Vec<Transition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub id: String,
    pub asset: String,
    pub start: Option<String>,
    pub duration: Option<String>,
    pub in_time: Option<String>,
    pub out_time: Option<String>,
    pub sync: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caption {
    pub id: String,
    pub source: String,
    pub mode: Option<String>,
    pub anchor: Option<String>,
    pub safe: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constraint {
    pub id: String,
    pub kind: String,
    pub target: Option<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub id: String,
    pub kind: String,
    pub role: Option<String>,
    pub anchor: Option<String>,
    pub safe: Option<String>,
    pub src: Option<String>,
    pub start: Option<String>,
    pub duration: Option<String>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Animation {
    pub id: String,
    pub subject: String,
    pub intent: String,
    pub principle: Option<String>,
    pub direction: Option<String>,
    pub start: Option<String>,
    pub duration: Option<String>,
    pub easing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub id: Option<String>,
    pub phase: TransitionPhase,
    pub kind: String,
    pub duration: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionPhase {
    In,
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedElement {
    pub name: String,
    pub context: String,
}
