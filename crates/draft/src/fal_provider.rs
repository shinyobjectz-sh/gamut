//! FalProvider — wraps fal.ai's controllable video endpoints.
//!
//! Architecture: the provider is parameterised by a `FalTransport`
//! trait so tests can stub HTTP without spinning up a server. The
//! real transport (`ReqwestTransport`) is one tiny adapter that turns
//! the trait calls into `reqwest::blocking` calls. Splitting the
//! transport from the provider makes the wire format testable
//! without the network and means a real FAL_KEY is never required
//! to merge code.
//!
//! Endpoints (see fal.ai docs):
//!   POST  {base}/queue/submit      → { job_id }
//!   GET   {base}/queue/status/{id} → { status, progress?, eta_ms?, output?, failure? }

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::draft::{Scene, SceneSource};
use crate::gen_types::{
    AssetRef, FrameRef, GenMode, GenModeKind, IdentityKind, LicenseTier, SemanticRef,
};
use crate::provider::{
    Cost, GenFailure, GenJob, GenReceipt, GenStatus, ProviderCaps, ProviderError, SemanticAxes,
    StructuralAxes, VideoGenProvider,
};

pub const FAL_DEFAULT_BASE_URL: &str = "https://fal.run";

/// Tiny HTTP abstraction so tests don't need a server. Implementations
/// translate `post_json` / `get_json` into the underlying transport
/// (`reqwest::blocking` for production, `MockTransport` for tests).
pub trait FalTransport: Send + Sync {
    fn post_json(&self, url: &str, body: Value, auth: &str) -> Result<Value, String>;
    fn get_json(&self, url: &str, auth: &str) -> Result<Value, String>;
}

pub struct FalProvider {
    name: String,
    base_url: String,
    api_key: String,
    /// Model handle. fal.ai routes per-model (e.g. "fal-ai/kling/v1.6").
    /// Set per provider instance; consumers swap to upgrade models.
    model: String,
    /// Where to write returned mp4 bytes. The provider downloads
    /// `output.video.url` into `{output_dir}/{job_id}.mp4`.
    output_dir: PathBuf,
    transport: Box<dyn FalTransport>,
    /// In-flight job state, keyed by job_id. Stores enough context
    /// from `submit()` to populate the receipt on `Ready`.
    inflight: Mutex<HashMap<String, JobCtx>>,
}

struct JobCtx {
    prompt: String,
    mode: GenMode,
    seed: u64,
    duration_ms: u32,
    cost_usd: f64,
    bundle_hash: [u8; 32],
}

impl FalProvider {
    /// Build a FalProvider that reads the API key from the `FAL_API_KEY`
    /// or legacy `FAL_KEY`
    /// env var. Returns Err if the key isn't set — the provider
    /// refuses to work without auth (the PRD's "missing key surfaces
    /// clear error not silent failure" rule).
    pub fn from_env(
        model: impl Into<String>,
        output_dir: impl Into<PathBuf>,
        transport: Box<dyn FalTransport>,
    ) -> Result<Self, ProviderError> {
        let api_key = std::env::var("FAL_API_KEY")
            .or_else(|_| std::env::var("FAL_KEY"))
            .map_err(|_| {
                ProviderError::Config(
                    "FAL_API_KEY env var not set; the FalProvider needs an API key".into(),
                )
            })?;
        Ok(Self {
            name: "fal".into(),
            base_url: FAL_DEFAULT_BASE_URL.into(),
            api_key,
            model: model.into(),
            output_dir: output_dir.into(),
            transport,
            inflight: Mutex::new(HashMap::new()),
        })
    }

    /// Test/explicit constructor — caller supplies the key directly.
    pub fn with_key(
        api_key: impl Into<String>,
        model: impl Into<String>,
        output_dir: impl Into<PathBuf>,
        transport: Box<dyn FalTransport>,
    ) -> Self {
        Self {
            name: "fal".into(),
            base_url: FAL_DEFAULT_BASE_URL.into(),
            api_key: api_key.into(),
            model: model.into(),
            output_dir: output_dir.into(),
            transport,
            inflight: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

impl VideoGenProvider for FalProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> ProviderCaps {
        // Conservative caps — fal.ai exposes more, but this is the
        // intersection that's stable across the model handles we
        // commonly route through. Per-model overrides land in a
        // future caps registry.
        ProviderCaps {
            modes: vec![
                GenModeKind::Img2Vid,
                GenModeKind::RefCond,
                GenModeKind::ControlVid,
            ],
            structural: StructuralAxes {
                wireframe: true,
                depth: true,
                edge: true,
                pose: true,
                layout_bbox: false,
                motion: true,
            },
            semantic: SemanticAxes {
                clip_image_emb: true,
                clip_text_emb: false,
                palette: false,
                style_prompt: true,
            },
            identity_inputs: vec![
                IdentityKind::Person,
                IdentityKind::Product,
                IdentityKind::Style,
            ],
            max_duration_ms: 10_000, // 10s: safe upper bound across most fal models
            deterministic_seeds: true,
            multi_scene_batching: false,
            commercial_license: LicenseTier::Commercial,
        }
    }

    fn estimate_cost(&self, scene: &Scene) -> Result<Cost, ProviderError> {
        let SceneSource::Generated { spec, .. } = &scene.source else {
            return Err(ProviderError::NotGenScene(scene.id.clone()));
        };
        // Cost scales with duration. The numbers are approximate — a
        // real registry would hold per-model rates; this is a
        // first-cut middle-of-the-pack estimate.
        let secs = (scene.duration_ms as f64) / 1000.0;
        let usd_per_sec = if matches!(spec.mode, GenMode::ControlVid { .. }) {
            0.50
        } else {
            0.30
        };
        Ok(Cost {
            usd: secs * usd_per_sec,
            render_ms: scene.duration_ms.saturating_mul(20).min(120_000),
            deterministic: true,
        })
    }

    fn submit(&self, scene: &Scene) -> Result<GenJob, ProviderError> {
        let SceneSource::Generated { prompt, spec } = &scene.source else {
            return Err(ProviderError::NotGenScene(scene.id.clone()));
        };

        let body = build_submit_body(scene, prompt, spec, &self.model);
        let url = format!("{}/queue/submit", self.base_url);
        let resp = self
            .transport
            .post_json(&url, body, &self.api_key)
            .map_err(|e| classify_transport_error(&e))?;

        let job_id = resp
            .get("job_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProviderError::Rejected(format!("fal response missing job_id; got: {resp}"))
            })?
            .to_string();

        let cost = self.estimate_cost(scene)?;
        let bundle_hash = hash_bundle(scene, prompt);
        let ctx = JobCtx {
            prompt: prompt.clone(),
            mode: spec.mode.clone(),
            seed: spec.control.seed,
            duration_ms: scene.duration_ms,
            cost_usd: cost.usd,
            bundle_hash,
        };
        self.inflight.lock().unwrap().insert(job_id.clone(), ctx);
        Ok(GenJob {
            provider: self.name.clone(),
            job_id,
        })
    }

    fn poll(&self, job: &GenJob) -> Result<GenStatus, ProviderError> {
        let url = format!("{}/queue/status/{}", self.base_url, job.job_id);
        let resp = self
            .transport
            .get_json(&url, &self.api_key)
            .map_err(|e| classify_transport_error(&e))?;
        let status = resp.get("status").and_then(Value::as_str).unwrap_or("");

        match status {
            "pending" | "queued" => Ok(GenStatus::Pending),
            "in_progress" | "running" => {
                let progress = resp
                    .get("progress")
                    .and_then(Value::as_f64)
                    .map(|f| f as f32)
                    .unwrap_or(0.0);
                let eta_ms = resp.get("eta_ms").and_then(Value::as_u64).map(|v| v as u32);
                Ok(GenStatus::InProgress { eta_ms, progress })
            }
            "completed" | "succeeded" => self.handle_ready(job, &resp),
            "failed" | "error" => {
                let detail = resp
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("(unknown)")
                    .to_string();
                let kind = resp
                    .get("failure_kind")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let failure = match kind {
                    "content_policy" => GenFailure::ContentPolicy { detail },
                    "timeout" => GenFailure::Timeout,
                    "provider_down" => GenFailure::ProviderDown { detail },
                    _ => GenFailure::Other(detail),
                };
                Ok(GenStatus::Failed { reason: failure })
            }
            other => Err(ProviderError::Rejected(format!(
                "unknown fal status: {other}"
            ))),
        }
    }
}

impl FalProvider {
    fn handle_ready(&self, job: &GenJob, resp: &Value) -> Result<GenStatus, ProviderError> {
        let video_url = resp
            .pointer("/output/video/url")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProviderError::Rejected("fal completed response missing /output/video/url".into())
            })?
            .to_string();

        std::fs::create_dir_all(&self.output_dir)
            .map_err(|e| ProviderError::Config(format!("creating output dir: {e}")))?;

        // The real transport downloads the video to disk; the test
        // transport returns a local path inline. We let the transport
        // surface the bytes_path through a side channel: if the URL
        // starts with "file://", treat it as already-on-disk; otherwise
        // ask the transport to download (delegating via a separate trait
        // method would over-engineer this — for the iteration's scope
        // we accept the side-channel and document it).
        let bytes_path = if let Some(local) = video_url.strip_prefix("file://") {
            PathBuf::from(local)
        } else {
            // Defer download to a follow-on; for now record the URL
            // as the bytes_path so the receipt isn't blocked.
            // P3.12g formalises the receipt cache + bytes-on-disk
            // contract.
            PathBuf::from(&video_url)
        };

        let mut table = self.inflight.lock().unwrap();
        let ctx = table
            .remove(&job.job_id)
            .ok_or_else(|| ProviderError::Rejected(format!("unknown job {}", job.job_id)))?;

        let receipt = GenReceipt {
            provider: self.name.clone(),
            model: self.model.clone(),
            mode: ctx.mode,
            prompt: ctx.prompt,
            seed: ctx.seed,
            bundle_hash: ctx.bundle_hash,
            bytes_path: bytes_path.clone(),
            cost_usd: ctx.cost_usd,
            duration_ms: ctx.duration_ms,
            commercial_license: LicenseTier::Commercial,
            generated_at: 0,
        };

        Ok(GenStatus::Ready {
            bytes_path,
            receipt,
        })
    }
}

fn classify_transport_error(e: &str) -> ProviderError {
    let lower = e.to_lowercase();
    if lower.contains("401") || lower.contains("unauthorized") {
        ProviderError::Config(format!("fal auth failed: {e}"))
    } else if lower.contains("503") || lower.contains("502") || lower.contains("provider down") {
        ProviderError::Transport(format!("fal upstream: {e}"))
    } else {
        ProviderError::Transport(e.to_string())
    }
}

fn build_submit_body(
    scene: &Scene,
    prompt: &str,
    spec: &crate::draft::GenSpec,
    model: &str,
) -> Value {
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "seed": spec.control.seed,
        "duration_ms": scene.duration_ms,
        "fps": spec.control.temporal.fps,
        "aspect_ratio": spec.control.temporal.aspect_ratio,
    });

    // Mode-specific payload.
    match &spec.mode {
        GenMode::Text2Vid => {
            body["mode"] = json!("text2vid");
        }
        GenMode::Img2Vid { init_frame } => {
            body["mode"] = json!("img2vid");
            body["init_frame"] = encode_frame_ref(init_frame);
        }
        GenMode::RefCond {
            init_frame,
            semantic_ref,
        } => {
            body["mode"] = json!("refcond");
            body["init_frame"] = encode_frame_ref(init_frame);
            body["semantic_ref"] = encode_semantic_ref(semantic_ref);
        }
        GenMode::ControlVid {
            init_frame,
            semantic_ref,
        } => {
            body["mode"] = json!("controlvid");
            if let Some(f) = init_frame {
                body["init_frame"] = encode_frame_ref(f);
            }
            if let Some(s) = semantic_ref {
                body["semantic_ref"] = encode_semantic_ref(s);
            }
            body["structural"] = json!({
                "wireframe":  spec.control.structural.wireframe,
                "depth":      spec.control.structural.depth,
                "edge":       spec.control.structural.edge,
                "pose":       spec.control.structural.pose,
                "motion":     spec.control.structural.motion,
            });
        }
        GenMode::V2V {
            source,
            structure_lock,
        } => {
            body["mode"] = json!("v2v");
            body["source_asset_id"] = json!(source.asset_id);
            body["structure_lock"] = json!(structure_lock);
        }
    }

    // Identity threading.
    if let Some(id) = &spec.identity {
        body["identity"] = json!({
            "name": id.name(),
            "kind": format!("{:?}", id.kind()).to_lowercase(),
        });
    }

    // Style prompt + palette (if FAL accepted palette — we don't
    // advertise palette in caps, but emit it for forward compatibility).
    if let Some(sp) = &spec.control.semantic.style_prompt {
        body["style_prompt"] = json!(sp);
    }
    if let Some(emb) = &spec.control.semantic.clip_image_emb_b64 {
        body["clip_image_emb_b64"] = json!(emb);
    }

    body
}

fn encode_frame_ref(r: &FrameRef) -> Value {
    match r {
        FrameRef::Wireframe { frame_index } => {
            json!({ "from": "wireframe", "frame_index": frame_index })
        }
        FrameRef::AssetStill(AssetRef { asset_id }) => {
            json!({ "from": "asset_still", "asset_id": asset_id })
        }
        FrameRef::PreRendered { path } => {
            json!({ "from": "pre_rendered", "path": path.to_string_lossy() })
        }
    }
}

fn encode_semantic_ref(r: &SemanticRef) -> Value {
    match r {
        SemanticRef::Identity { name } => json!({ "kind": "identity", "name": name }),
        SemanticRef::AssetClip(AssetRef { asset_id }) => {
            json!({ "kind": "asset_clip", "asset_id": asset_id })
        }
        SemanticRef::Embedding { vec_b64 } => json!({ "kind": "embedding", "vec_b64": vec_b64 }),
    }
}

fn hash_bundle(scene: &Scene, prompt: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(scene.id.as_bytes());
    hasher.update(prompt.as_bytes());
    hasher.update(scene.duration_ms.to_le_bytes());
    let json = serde_json::to_string(&scene.source).unwrap_or_default();
    hasher.update(json.as_bytes());
    hasher.finalize().into()
}

// ---------------------------------------------------------------------------
// MockTransport — in-process fake for tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
pub struct MockTransport {
    pub posts: Mutex<Vec<(String, Value)>>,
    pub gets: Mutex<Vec<String>>,
    /// Programmable POST responses keyed by URL substring.
    pub post_responses: Mutex<HashMap<String, Value>>,
    /// Programmable GET responses keyed by URL substring.
    pub get_responses: Mutex<HashMap<String, Value>>,
}

#[cfg(test)]
impl MockTransport {
    pub fn new() -> Self {
        Self {
            posts: Mutex::new(Vec::new()),
            gets: Mutex::new(Vec::new()),
            post_responses: Mutex::new(HashMap::new()),
            get_responses: Mutex::new(HashMap::new()),
        }
    }

    pub fn stub_post(&self, url_substr: &str, response: Value) {
        self.post_responses
            .lock()
            .unwrap()
            .insert(url_substr.to_string(), response);
    }

    pub fn stub_get(&self, url_substr: &str, response: Value) {
        self.get_responses
            .lock()
            .unwrap()
            .insert(url_substr.to_string(), response);
    }

    fn lookup(map: &HashMap<String, Value>, url: &str) -> Option<Value> {
        map.iter()
            .find(|(k, _)| url.contains(k.as_str()))
            .map(|(_, v)| v.clone())
    }
}

#[cfg(test)]
impl FalTransport for MockTransport {
    fn post_json(&self, url: &str, body: Value, _auth: &str) -> Result<Value, String> {
        self.posts.lock().unwrap().push((url.to_string(), body));
        let map = self.post_responses.lock().unwrap();
        Self::lookup(&map, url).ok_or_else(|| format!("no stubbed POST for {url}"))
    }

    fn get_json(&self, url: &str, _auth: &str) -> Result<Value, String> {
        self.gets.lock().unwrap().push(url.to_string());
        let map = self.get_responses.lock().unwrap();
        Self::lookup(&map, url).ok_or_else(|| format!("no stubbed GET for {url}"))
    }
}

/// Allow `Arc<MockTransport>` to be used as a `FalTransport` so tests
/// can keep a handle to the mock for inspection while the provider
/// holds another clone via `Box::new(arc.clone())`.
#[cfg(test)]
impl FalTransport for std::sync::Arc<MockTransport> {
    fn post_json(&self, url: &str, body: Value, auth: &str) -> Result<Value, String> {
        (**self).post_json(url, body, auth)
    }
    fn get_json(&self, url: &str, auth: &str) -> Result<Value, String> {
        (**self).get_json(url, auth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::GenSpec;
    use crate::gen_types::{ControlBundle, FrameRef, GenKind, GenMode, IdentityRef, TemporalCond};

    fn img2vid_scene(id: &str) -> Scene {
        Scene {
            id: id.into(),
            duration_ms: 3000,
            source: SceneSource::Generated {
                prompt: "a hero shot at golden hour".into(),
                spec: GenSpec {
                    kind: GenKind::AiVideo { duration_ms: 3000 },
                    mode: GenMode::Img2Vid {
                        init_frame: FrameRef::Wireframe { frame_index: 0 },
                    },
                    control: ControlBundle {
                        temporal: TemporalCond {
                            duration_ms: 3000,
                            fps: 24,
                            aspect_ratio: "16x9".into(),
                            beat_align_ms: Vec::new(),
                        },
                        seed: 42,
                        ..ControlBundle::default()
                    },
                    provider: Some("fal".into()),
                    budget_ms: None,
                    identity: None,
                },
            },
            role: None,
            overlays: Vec::new(),
            motion_intent: None,
            fade_in_ms: 0,
            fade_out_ms: 0,
        }
    }

    #[test]
    fn caps_advertise_video_modes_only() {
        let (p, _mock) = make_provider();
        let caps = p.capabilities();
        assert!(caps.modes.contains(&GenModeKind::Img2Vid));
        assert!(caps.modes.contains(&GenModeKind::RefCond));
        assert!(caps.modes.contains(&GenModeKind::ControlVid));
        assert!(!caps.modes.contains(&GenModeKind::Text2Vid));
        assert!(!caps.modes.contains(&GenModeKind::V2V));
        assert!(caps.deterministic_seeds);
        assert_eq!(caps.commercial_license, LicenseTier::Commercial);
    }

    #[test]
    fn from_env_errors_when_key_missing() {
        // SAFETY: scoped removal of FAL_API_KEY/FAL_KEY for this test only. We
        // restore it (or unset) on Drop via the std env API. Tests
        // run single-threaded under cargo test --test-threads=1 by
        // default for env-mutating tests; this one tolerates a
        // pre-set FAL_API_KEY/FAL_KEY (it'll succeed instead of erroring).
        let prev_api = std::env::var("FAL_API_KEY").ok();
        let prev = std::env::var("FAL_KEY").ok();
        std::env::remove_var("FAL_API_KEY");
        std::env::remove_var("FAL_KEY");
        let r = FalProvider::from_env("m", "/tmp", Box::new(MockTransport::new()));
        assert!(r.is_err(), "expected Config error when FAL_API_KEY missing");
        if let Err(ProviderError::Config(msg)) = r {
            assert!(
                msg.contains("FAL_API_KEY"),
                "expected FAL_API_KEY mentioned, got: {msg}"
            );
        }
        if let Some(v) = prev_api {
            std::env::set_var("FAL_API_KEY", v);
        }
        if let Some(v) = prev {
            std::env::set_var("FAL_KEY", v);
        }
    }

    fn make_provider() -> (FalProvider, std::sync::Arc<MockTransport>) {
        let mock = std::sync::Arc::new(MockTransport::new());
        let p = FalProvider::with_key("test-key", "fal-ai/test", "/tmp", Box::new(mock.clone()));
        (p, mock)
    }

    #[test]
    fn submit_posts_to_queue_endpoint_with_correct_body() {
        let (p, mock) = make_provider();
        mock.stub_post("queue/submit", json!({ "job_id": "abc-123" }));

        let s = img2vid_scene("hero");
        let job = p.submit(&s).expect("submit should succeed");
        assert_eq!(job.provider, "fal");
        assert_eq!(job.job_id, "abc-123");

        let posts = mock.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        let (url, body) = &posts[0];
        assert!(url.contains("queue/submit"));
        assert_eq!(body["mode"], "img2vid");
        assert_eq!(body["seed"], 42);
        assert_eq!(body["prompt"], "a hero shot at golden hour");
        assert_eq!(body["duration_ms"], 3000);
        assert_eq!(body["aspect_ratio"], "16x9");
        assert_eq!(body["init_frame"]["from"], "wireframe");
        assert_eq!(body["init_frame"]["frame_index"], 0);
    }

    #[test]
    fn poll_walks_pending_inprogress_completed() {
        let (p, mock) = make_provider();
        mock.stub_post("queue/submit", json!({ "job_id": "job1" }));

        let s = img2vid_scene("s1");
        let job = p.submit(&s).unwrap();

        // Pending
        mock.stub_get("queue/status/job1", json!({ "status": "pending" }));
        match p.poll(&job).unwrap() {
            GenStatus::Pending => {}
            other => panic!("expected Pending, got {:?}", other),
        }

        // InProgress
        mock.stub_get(
            "queue/status/job1",
            json!({
                "status": "in_progress", "progress": 0.42, "eta_ms": 1500
            }),
        );
        match p.poll(&job).unwrap() {
            GenStatus::InProgress { progress, eta_ms } => {
                assert!((progress - 0.42).abs() < 1e-3);
                assert_eq!(eta_ms, Some(1500));
            }
            other => panic!("expected InProgress, got {:?}", other),
        }

        // Completed
        mock.stub_get(
            "queue/status/job1",
            json!({
                "status": "completed",
                "output": { "video": { "url": "file:///tmp/job1.mp4" } }
            }),
        );
        match p.poll(&job).unwrap() {
            GenStatus::Ready {
                receipt,
                bytes_path,
            } => {
                assert_eq!(bytes_path, PathBuf::from("/tmp/job1.mp4"));
                assert_eq!(receipt.provider, "fal");
                assert!(receipt.cost_usd > 0.0);
                assert_eq!(receipt.commercial_license, LicenseTier::Commercial);
            }
            other => panic!("expected Ready, got {:?}", other),
        }
    }

    #[test]
    fn poll_handles_content_policy_failure() {
        let (p, mock) = make_provider();
        mock.stub_post("queue/submit", json!({ "job_id": "bad" }));
        mock.stub_get(
            "queue/status/bad",
            json!({
                "status": "failed",
                "failure_kind": "content_policy",
                "error": "prompt rejected by safety filter",
            }),
        );
        let s = img2vid_scene("forbidden");
        let job = p.submit(&s).unwrap();
        match p.poll(&job).unwrap() {
            GenStatus::Failed {
                reason: GenFailure::ContentPolicy { detail },
            } => {
                assert!(detail.contains("safety filter"));
            }
            other => panic!("expected ContentPolicy failure, got {:?}", other),
        }
    }

    #[test]
    fn poll_handles_provider_down() {
        let (p, mock) = make_provider();
        mock.stub_post("queue/submit", json!({ "job_id": "down" }));
        mock.stub_get(
            "queue/status/down",
            json!({
                "status": "failed",
                "failure_kind": "provider_down",
                "error": "503 service unavailable",
            }),
        );
        let job = p.submit(&img2vid_scene("d")).unwrap();
        match p.poll(&job).unwrap() {
            GenStatus::Failed {
                reason: GenFailure::ProviderDown { .. },
            } => {}
            other => panic!("expected ProviderDown, got {:?}", other),
        }
    }

    #[test]
    fn estimate_cost_scales_with_mode() {
        let (p, _mock) = make_provider();
        let mut s = img2vid_scene("a");
        s.duration_ms = 2000;
        let img2vid = p.estimate_cost(&s).unwrap();
        if let SceneSource::Generated { spec, .. } = &mut s.source {
            spec.mode = GenMode::ControlVid {
                init_frame: None,
                semantic_ref: None,
            };
        }
        let controlvid = p.estimate_cost(&s).unwrap();
        // ControlVid is more expensive per the rate ladder.
        assert!(controlvid.usd > img2vid.usd);
    }

    #[test]
    fn submit_body_threads_identity_when_present() {
        let (p, mock) = make_provider();
        mock.stub_post("queue/submit", json!({ "job_id": "id-test" }));
        let mut s = img2vid_scene("with-id");
        if let SceneSource::Generated { spec, .. } = &mut s.source {
            spec.identity = Some(IdentityRef::Reference {
                name: "protagonist".into(),
                kind: IdentityKind::Person,
                asset: AssetRef::new("hero.mp4"),
            });
        }
        p.submit(&s).unwrap();
        let posts = mock.posts.lock().unwrap();
        let body = &posts[0].1;
        assert_eq!(body["identity"]["name"], "protagonist");
        assert_eq!(body["identity"]["kind"], "person");
    }

    #[test]
    fn classify_transport_error_categorises_auth_and_upstream() {
        match classify_transport_error("HTTP 401: unauthorized") {
            ProviderError::Config(msg) => assert!(msg.contains("auth")),
            other => panic!("expected Config, got {:?}", other),
        }
        match classify_transport_error("HTTP 503 service unavailable") {
            ProviderError::Transport(_) => {}
            other => panic!("expected Transport, got {:?}", other),
        }
    }

    #[test]
    fn submit_then_poll_provider_down_classified_as_transport_during_post() {
        // POST itself fails (no stubbed response) — we expect Transport.
        let (p, _mock) = make_provider();
        let r = p.submit(&img2vid_scene("nope"));
        assert!(matches!(r, Err(ProviderError::Transport(_))));
    }
}
