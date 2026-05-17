//! Animato timeline → Blitz DOM mutations.
//!
//! Wraps an [`animato::Timeline`] and a list of per-binding (`node_id`,
//! `property`) refs. At tick time we seek the timeline, read each binding's
//! current value, and call `BaseDocument::set_style_property` to apply.
//!
//! Renderer-agnostic on the timeline side (Animato owns easing, seek, stagger,
//! reverse); Blitz-specific only in the apply layer.

use animato::{At, Easing, Timeline, Tween};
use blitz_dom::{qual_name, BaseDocument, Node};

/// One supported property — what authors specify per tween.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyName {
    /// translateX in pixels.
    X,
    /// translateY in pixels.
    Y,
    /// uniform scale factor.
    Scale,
    /// rotation in degrees.
    Rotate,
    /// opacity 0..1.
    Opacity,
    /// width in pixels.
    Width,
    /// height in pixels.
    Height,
}

impl PropertyName {
    /// CSS property name this maps to (for non-transform channels).
    pub fn css_property(self) -> &'static str {
        match self {
            Self::Opacity => "opacity",
            Self::Width => "width",
            Self::Height => "height",
            _ => "transform",
        }
    }

    /// Whether this property contributes to a composed `transform:` declaration.
    pub fn is_transform_channel(self) -> bool {
        matches!(self, Self::X | Self::Y | Self::Scale | Self::Rotate)
    }
}

/// "Rest" value — what GSAP would consider the identity state.
pub fn rest_value(prop: PropertyName) -> f32 {
    match prop {
        PropertyName::Scale | PropertyName::Opacity => 1.0,
        _ => 0.0,
    }
}

/// One scheduled binding: an Animato timeline entry + which (node, property) it drives.
#[derive(Debug, Clone)]
struct Binding {
    node_id: usize,
    property: PropertyName,
    label: String,
}

/// Motion scene state. Built once per render, ticked per frame.
pub struct MotionScene {
    timeline: Timeline,
    bindings: Vec<Binding>,
    next_label: u32,
}

impl MotionScene {
    /// Empty scene.
    pub fn new() -> Self {
        let mut tl = Timeline::new();
        tl.play();
        Self {
            timeline: tl,
            bindings: Vec::new(),
            next_label: 0,
        }
    }

    /// Tween FROM the given values TO rest (0 / identity / 1 for opacity).
    ///
    /// Equivalent to GSAP's `.from(target, {...})`. The scene starts with the
    /// element offset / invisible and animates to the rest state.
    pub fn from(
        &mut self,
        doc: &BaseDocument,
        selector: &str,
        props: &[(PropertyName, f32)],
        duration: f32,
        easing: Easing,
        start_at: f32,
    ) -> usize {
        let nodes = resolve_selector(doc, selector);
        let mut count = 0;
        for node_id in nodes {
            for (prop, value) in props {
                let start_v = *value;
                let end_v = rest_value(*prop);
                self.add_tween(node_id, *prop, start_v, end_v, duration, easing.clone(), start_at);
                count += 1;
            }
        }
        count
    }

    /// Tween FROM rest TO the given values.
    /// Equivalent to GSAP's `.to(target, {...})`.
    pub fn to(
        &mut self,
        doc: &BaseDocument,
        selector: &str,
        props: &[(PropertyName, f32)],
        duration: f32,
        easing: Easing,
        start_at: f32,
    ) -> usize {
        let nodes = resolve_selector(doc, selector);
        let mut count = 0;
        for node_id in nodes {
            for (prop, value) in props {
                let start_v = rest_value(*prop);
                let end_v = *value;
                self.add_tween(node_id, *prop, start_v, end_v, duration, easing.clone(), start_at);
                count += 1;
            }
        }
        count
    }

    fn add_tween(
        &mut self,
        node_id: usize,
        property: PropertyName,
        start: f32,
        end: f32,
        duration: f32,
        easing: Easing,
        start_at: f32,
    ) {
        let tween = Tween::new(start, end).duration(duration).easing(easing).build();
        let label = format!("b{}", self.next_label);
        self.next_label += 1;
        // Replace-and-add pattern: Timeline::add takes self by value.
        let prev = std::mem::replace(&mut self.timeline, Timeline::new());
        self.timeline = prev.add(label.clone(), tween, At::Absolute(start_at));
        self.timeline.play();
        self.bindings.push(Binding {
            node_id,
            property,
            label,
        });
    }

    /// Advance the timeline to time `t_secs` and apply all resulting per-node
    /// CSS mutations to the document.
    ///
    /// Uses `BaseDocument::mutate()` → `DocumentMutator::set_attribute(..,
    /// qual_name!("style"), ..)` so each mutation goes through Stylo's
    /// `snapshot_node` + restyle-hint + ancestor-dirty bookkeeping. The
    /// shortcut `BaseDocument::set_style_property` skips all of that and
    /// silently produces unchanged pixels — proven by the spike's sanity test.
    ///
    /// After this call, the caller should `document.resolve(0.0)` to recompute
    /// styles + layout.
    pub fn tick(&mut self, t_secs: f32, doc: &mut BaseDocument) {
        self.timeline.seek_abs(t_secs);

        // Per-node, per-property snapshot of current values.
        // node_id → property → value
        use std::collections::HashMap;
        let mut per_node: HashMap<usize, Vec<(PropertyName, f32)>> = HashMap::new();
        for binding in &self.bindings {
            if let Some(t) = self.timeline.get::<Tween<f32>>(&binding.label) {
                per_node
                    .entry(binding.node_id)
                    .or_default()
                    .push((binding.property, t.value()));
            }
        }

        // Sort node ids for deterministic application order across runs.
        let mut node_ids: Vec<usize> = per_node.keys().copied().collect();
        node_ids.sort();

        // Compose one full inline-style declaration per node, then push via
        // the mutator (which flushes on drop).
        let mut mutator = doc.mutate();
        for node_id in node_ids {
            let values = per_node.remove(&node_id).unwrap();
            let style = compose_inline_style(&values);
            if !style.is_empty() {
                mutator.set_attribute(node_id, qual_name!("style"), &style);
            }
        }
        // Mutator drops here → flush() runs.
    }

    /// How many bindings are currently scheduled.
    pub fn binding_count(&self) -> usize {
        self.bindings.len()
    }
}

impl Default for MotionScene {
    fn default() -> Self {
        Self::new()
    }
}

/// Compose a full inline style declaration from the per-node values list.
///
/// Writes to the **individual CSS transform properties** (`translate`,
/// `rotate`, `scale`) rather than the `transform` shorthand. Per CSS
/// Transforms Level 2 §3, the effective transformation is composed as
/// `translate ∘ rotate ∘ scale ∘ transform` — so the author's existing
/// `transform: translate(-50%, -50%)` for centering is preserved and our
/// motion composes on top of it without any wrapper elements, matrix
/// serialization, or CSS-variable opt-in.
///
/// Blitz's `resolve_2d_transform` in stylo_to_kurbo.rs reads and applies the
/// four properties in exactly this order, so we know composition is honored
/// by the renderer.
fn compose_inline_style(values: &[(PropertyName, f32)]) -> String {
    let mut decls: Vec<String> = Vec::new();
    let find = |p: PropertyName| values.iter().find(|(pp, _)| *pp == p).map(|(_, v)| *v);

    // `translate` packs X+Y into one declaration. CSS default is "0 0" when
    // either axis is omitted, so we always emit both if either is present.
    let tx = find(PropertyName::X);
    let ty = find(PropertyName::Y);
    if tx.is_some() || ty.is_some() {
        decls.push(format!(
            "translate: {}px {}px",
            fmt_num(tx.unwrap_or(0.0)),
            fmt_num(ty.unwrap_or(0.0))
        ));
    }
    if let Some(v) = find(PropertyName::Rotate) {
        decls.push(format!("rotate: {}deg", fmt_num(v)));
    }
    if let Some(v) = find(PropertyName::Scale) {
        decls.push(format!("scale: {}", fmt_num(v)));
    }
    if let Some(v) = find(PropertyName::Opacity) {
        decls.push(format!("opacity: {}", fmt_num(v)));
    }
    if let Some(v) = find(PropertyName::Width) {
        decls.push(format!("width: {}px", fmt_num(v)));
    }
    if let Some(v) = find(PropertyName::Height) {
        decls.push(format!("height: {}px", fmt_num(v)));
    }
    decls.join("; ")
}

/// Format a float for CSS — drop trailing zeros + decimal if integer-valued,
/// otherwise round to 4 decimal places.
fn fmt_num(v: f32) -> String {
    if v.fract().abs() < 1e-5 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{:.4}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Resolve a CSS-id selector ("#hero") to a Vec<node_id>.
///
/// Minimal subset: only `#id` is supported. For more selectors we can extend
/// or route through Stylo's selector matching later.
pub fn resolve_selector(doc: &BaseDocument, selector: &str) -> Vec<usize> {
    let selector = selector.trim();
    if !selector.starts_with('#') {
        return Vec::new();
    }
    let want_id = &selector[1..];
    let mut out = Vec::new();
    let root = doc.root_element();
    walk_for_id(doc, root.id, want_id, &mut out);
    out
}

/// Recursive depth-first walk from `node_id`, collecting node ids whose
/// element data has `id == want_id`.
fn walk_for_id(doc: &BaseDocument, node_id: usize, want_id: &str, out: &mut Vec<usize>) {
    let Some(node) = doc.get_node(node_id) else { return };
    if let Some(true) = node_id_matches(node, want_id) {
        out.push(node_id);
    }
    for &child in &node.children {
        walk_for_id(doc, child, want_id, out);
    }
}

fn node_id_matches(node: &Node, want_id: &str) -> Option<bool> {
    let el = node.data.downcast_element()?;
    let id = el.id.as_ref()?;
    Some(id.as_ref() == want_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_name_classification() {
        assert!(PropertyName::X.is_transform_channel());
        assert!(PropertyName::Rotate.is_transform_channel());
        assert!(!PropertyName::Opacity.is_transform_channel());
    }

    #[test]
    fn rest_values_sensible() {
        assert_eq!(rest_value(PropertyName::Y), 0.0);
        assert_eq!(rest_value(PropertyName::Scale), 1.0);
        assert_eq!(rest_value(PropertyName::Opacity), 1.0);
    }

    #[test]
    fn compose_inline_style_uses_individual_properties() {
        // Author's CSS may set `transform: translate(-50%, -50%)` for centering;
        // motion writes to the individual translate/rotate/scale properties
        // instead, so composition is left to the CSS engine.
        let vals = vec![
            (PropertyName::Rotate, 45.0),
            (PropertyName::Y, 100.0),
            (PropertyName::X, 50.0),
            (PropertyName::Scale, 1.5),
            (PropertyName::Opacity, 0.8),
        ];
        let s = compose_inline_style(&vals);
        assert_eq!(
            s,
            "translate: 50px 100px; rotate: 45deg; scale: 1.5; opacity: 0.8"
        );
    }

    #[test]
    fn compose_inline_style_packs_y_only() {
        let vals = vec![(PropertyName::Y, 60.0)];
        let s = compose_inline_style(&vals);
        assert_eq!(s, "translate: 0px 60px");
    }

    #[test]
    fn fmt_num_drops_trailing_zeros() {
        assert_eq!(fmt_num(100.0), "100");
        assert_eq!(fmt_num(0.5), "0.5");
        assert_eq!(fmt_num(56.32), "56.32");
    }

    #[test]
    fn empty_motion_scene_no_bindings() {
        let scene = MotionScene::new();
        assert_eq!(scene.binding_count(), 0);
    }
}
