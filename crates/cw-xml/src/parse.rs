use roxmltree::{Document, Node};

use crate::ir::*;
use crate::time::Fps;
use crate::CwXmlError;

pub fn parse_document(xml: &str) -> Result<CwXmlDocument, CwXmlError> {
    let parsed = Document::parse(xml).map_err(|err| CwXmlError::Xml(err.to_string()))?;
    let root = parsed.root_element();
    if root.tag_name().name() != "cw-xml" {
        return Err(CwXmlError::WrongRoot(root.tag_name().name().to_string()));
    }

    let mut unsupported_elements = Vec::new();
    collect_unsupported(root, "cw-xml", &mut unsupported_elements);

    Ok(CwXmlDocument {
        version: attr(root, "version"),
        fps: root
            .attribute("fps")
            .and_then(|v| v.parse::<u32>().ok())
            .map(Fps),
        resolution: root.attribute("resolution").and_then(Resolution::parse),
        aspect: attr(root, "aspect"),
        assets: children(root, "assets")
            .flat_map(|assets| children(assets, "asset"))
            .map(parse_asset)
            .collect(),
        analysis: children(root, "analysis")
            .flat_map(|analysis| analysis.children().filter(|child| child.is_element()))
            .map(parse_analysis_ref)
            .collect(),
        exports: children(root, "exports")
            .flat_map(|exports| children(exports, "export"))
            .map(parse_export)
            .collect(),
        sequences: children(root, "sequence").map(parse_sequence).collect(),
        unsupported_elements,
    })
}

fn parse_asset(node: Node<'_, '_>) -> Asset {
    Asset {
        id: attr_or_empty(node, "id"),
        kind: attr_or_empty(node, "kind"),
        src: attr_or_empty(node, "src"),
    }
}

fn parse_analysis_ref(node: Node<'_, '_>) -> AnalysisRef {
    AnalysisRef {
        id: attr(node, "id").unwrap_or_else(|| node.tag_name().name().to_string()),
        kind: attr(node, "kind").unwrap_or_else(|| node.tag_name().name().to_string()),
        asset: attr(node, "asset"),
        src: attr_or_empty(node, "src"),
    }
}

fn parse_export(node: Node<'_, '_>) -> ExportTarget {
    ExportTarget {
        id: attr(node, "id")
            .unwrap_or_else(|| node.attribute("aspect").unwrap_or("main").to_string()),
        aspect: attr_or_empty(node, "aspect"),
        backend: attr(node, "backend").unwrap_or_else(|| "hybrid".to_string()),
    }
}

fn parse_sequence(node: Node<'_, '_>) -> Sequence {
    Sequence {
        id: attr_or_empty(node, "id"),
        duration: attr(node, "duration"),
        scenes: children(node, "scene").map(parse_scene).collect(),
    }
}

fn parse_scene(node: Node<'_, '_>) -> Scene {
    Scene {
        id: attr_or_empty(node, "id"),
        duration: attr(node, "duration"),
        composition: attr(node, "composition"),
        shots: children(node, "shot").map(parse_shot).collect(),
    }
}

fn parse_shot(node: Node<'_, '_>) -> Shot {
    Shot {
        id: attr_or_empty(node, "id"),
        duration: attr(node, "duration"),
        composition: attr(node, "composition"),
        clips: children(node, "clip").map(parse_clip).collect(),
        layers: children(node, "layer").map(parse_layer).collect(),
        captions: children(node, "caption").map(parse_caption).collect(),
        constraints: children(node, "constraint").map(parse_constraint).collect(),
        animations: children(node, "animation").map(parse_animation).collect(),
        transitions: node
            .children()
            .filter(|child| child.is_element())
            .filter_map(|child| match child.tag_name().name() {
                "transition-in" => Some(parse_transition(child, TransitionPhase::In)),
                "transition-out" => Some(parse_transition(child, TransitionPhase::Out)),
                _ => None,
            })
            .collect(),
    }
}

fn parse_clip(node: Node<'_, '_>) -> Clip {
    let asset = attr_or_empty(node, "asset");
    Clip {
        id: attr(node, "id").unwrap_or_else(|| {
            if asset.is_empty() {
                String::new()
            } else {
                format!("{asset}-clip")
            }
        }),
        asset,
        start: attr(node, "start"),
        duration: attr(node, "duration"),
        in_time: attr(node, "in"),
        out_time: attr(node, "out"),
        sync: attr(node, "sync"),
    }
}

fn parse_caption(node: Node<'_, '_>) -> Caption {
    Caption {
        id: attr(node, "id").unwrap_or_else(|| attr_or_empty(node, "source")),
        source: attr_or_empty(node, "source"),
        mode: attr(node, "mode"),
        anchor: attr(node, "anchor"),
        safe: attr(node, "safe"),
    }
}

fn parse_constraint(node: Node<'_, '_>) -> Constraint {
    Constraint {
        id: attr(node, "id").unwrap_or_else(|| attr_or_empty(node, "kind")),
        kind: attr_or_empty(node, "kind"),
        target: attr(node, "target"),
        value: attr(node, "value"),
    }
}

fn parse_layer(node: Node<'_, '_>) -> Layer {
    Layer {
        id: attr_or_empty(node, "id"),
        kind: attr_or_empty(node, "kind"),
        role: attr(node, "role"),
        anchor: attr(node, "anchor"),
        safe: attr(node, "safe"),
        src: attr(node, "src"),
        start: attr(node, "start"),
        duration: attr(node, "duration"),
        text: children(node, "text")
            .next()
            .and_then(|text| text.text())
            .map(|text| text.trim().to_string()),
    }
}

fn parse_animation(node: Node<'_, '_>) -> Animation {
    Animation {
        id: attr_or_empty(node, "id"),
        subject: attr_or_empty(node, "subject"),
        intent: attr_or_empty(node, "intent"),
        principle: attr(node, "principle"),
        direction: attr(node, "direction"),
        start: attr(node, "start"),
        duration: attr(node, "duration"),
        easing: attr(node, "easing"),
    }
}

fn parse_transition(node: Node<'_, '_>, phase: TransitionPhase) -> Transition {
    Transition {
        id: attr(node, "id"),
        phase,
        kind: attr_or_empty(node, "kind"),
        duration: attr(node, "duration"),
    }
}

fn collect_unsupported(node: Node<'_, '_>, context: &str, out: &mut Vec<UnsupportedElement>) {
    for child in node.children().filter(|child| child.is_element()) {
        let name = child.tag_name().name();
        if is_raw_web_element(name) || !is_allowed_child(node.tag_name().name(), name) {
            out.push(UnsupportedElement {
                name: name.to_string(),
                context: context.to_string(),
            });
        }
        let child_context = child.attribute("id").unwrap_or(name);
        collect_unsupported(child, child_context, out);
    }
}

fn is_raw_web_element(name: &str) -> bool {
    matches!(name, "html" | "css" | "script" | "style" | "div" | "span")
}

fn is_allowed_child(parent: &str, child: &str) -> bool {
    match parent {
        "cw-xml" => matches!(child, "assets" | "analysis" | "exports" | "sequence"),
        "assets" => child == "asset",
        "analysis" => matches!(
            child,
            "transcript"
                | "speakers"
                | "ocr"
                | "faces"
                | "saliency"
                | "segmentation"
                | "depth"
                | "silence"
                | "storyboard"
                | "beat-grid"
                | "music"
        ),
        "exports" => child == "export",
        "sequence" => child == "scene",
        "scene" => child == "shot",
        "shot" => matches!(
            child,
            "clip"
                | "layer"
                | "caption"
                | "constraint"
                | "animation"
                | "transition-in"
                | "transition-out"
        ),
        "layer" => child == "text",
        "text" | "animation" | "transition-in" | "transition-out" => false,
        _ => false,
    }
}

fn children<'a>(node: Node<'a, 'a>, name: &'static str) -> impl Iterator<Item = Node<'a, 'a>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

fn attr(node: Node<'_, '_>, name: &str) -> Option<String> {
    node.attribute(name).map(|v| v.trim().to_string())
}

fn attr_or_empty(node: Node<'_, '_>, name: &str) -> String {
    attr(node, name).unwrap_or_default()
}
