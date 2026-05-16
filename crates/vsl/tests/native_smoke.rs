use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize)]
struct SmokeFixture {
    clip_id: String,
    source_path: String,
    expected_when_enabled: serde_json::Value,
}

#[tokio::test]
async fn native_runtime_smoke_records_skip_or_accepts_job() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = load_fixture(&manifest_dir);
    let clip_path = manifest_dir.join(&fixture.source_path);
    let models_dir = std::env::var("REFRAME_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest_dir.join("models"));
    let cache_dir = std::env::var("REFRAME_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest_dir.join("target/native-smoke-cache"));
    let run_enabled = env_truthy("VSL_NATIVE_SMOKE_RUN");
    let audio_enabled = env_truthy("VSL_NATIVE_SMOKE_AUDIO");

    let mut skip_reasons = Vec::new();
    if !run_enabled {
        skip_reasons.push("VSL_NATIVE_SMOKE_RUN is not set".to_string());
    }
    if !clip_path.is_file() {
        skip_reasons.push(format!("fixture clip missing: {}", clip_path.display()));
    }
    if !models_dir.is_dir() {
        skip_reasons.push(format!("models directory missing: {}", models_dir.display()));
    }
    let convex_site_url = std::env::var("VITE_CONVEX_SITE_URL")
        .or_else(|_| std::env::var("COLORWAVE_CONVEX_SITE_URL"))
        .unwrap_or_default();
    if convex_site_url.trim().is_empty() {
        skip_reasons.push("missing VITE_CONVEX_SITE_URL or COLORWAVE_CONVEX_SITE_URL".to_string());
    }
    let groq_api_key = std::env::var("GROQ_API_KEY").unwrap_or_default();
    if audio_enabled && groq_api_key.trim().is_empty() {
        skip_reasons.push("VSL_NATIVE_SMOKE_AUDIO requested but GROQ_API_KEY is missing".to_string());
    }

    if !skip_reasons.is_empty() {
        write_report(&manifest_dir, json!({
            "status": "skipped",
            "clip_id": fixture.clip_id,
            "source_path": clip_path,
            "models_dir": models_dir,
            "run_enabled": run_enabled,
            "audio_enabled": audio_enabled,
            "skip_reasons": skip_reasons,
            "expected_when_enabled": fixture.expected_when_enabled,
        }));
        return;
    }

    std::fs::create_dir_all(&cache_dir).expect("create native smoke cache dir");
    let cfg = vsl::Config {
        bind_addr: "127.0.0.1:0".into(),
        cache_dir: cache_dir.to_string_lossy().to_string(),
        models_dir: models_dir.to_string_lossy().to_string(),
        worker_secret: std::env::var("REFRAME_WORKER_SECRET")
            .unwrap_or_else(|_| "dev-shared-secret".into()),
        convex_site_url,
        groq_api_key,
        hf_token: std::env::var("HF_TOKEN").unwrap_or_default(),
        pexels_api_key: std::env::var("PEXELS_API_KEY").unwrap_or_default(),
        unsplash_access: std::env::var("UNSPLASH_ACCESS_KEY").unwrap_or_default(),
        python: std::env::var("REFRAME_PYTHON").unwrap_or_else(|_| "python3".into()),
    };

    let runtime = vsl::Runtime::new(cfg).await.expect("native VSL Runtime::new");
    let health = runtime.health();
    assert_eq!(health.get("ok").and_then(|v| v.as_bool()), Some(true));

    let response = runtime
        .extract(vsl::server::ExtractRequest {
            clip_id: fixture.clip_id.clone(),
            source_path: clip_path.to_string_lossy().to_string(),
            features: true,
            audio: audio_enabled,
            heads: true,
            ocr: env_truthy("VSL_NATIVE_SMOKE_OCR"),
            face_rec: env_truthy("VSL_NATIVE_SMOKE_FACE_REC"),
            pose: env_truthy("VSL_NATIVE_SMOKE_POSE"),
            depth: env_truthy("VSL_NATIVE_SMOKE_DEPTH"),
            clip: env_truthy("VSL_NATIVE_SMOKE_CLIP"),
            aesthetic: env_truthy("VSL_NATIVE_SMOKE_AESTHETIC"),
            audio_signals: audio_enabled,
            audio_classify: env_truthy("VSL_NATIVE_SMOKE_AUDIO_CLASSIFY"),
            flow: true,
            gaze: env_truthy("VSL_NATIVE_SMOKE_POSE"),
            segmentation: env_truthy("VSL_NATIVE_SMOKE_SEGMENTATION"),
        })
        .await
        .expect("submit native VSL extraction");

    assert!(response.accepted);
    assert!(!response.job_id.is_empty());
    write_report(&manifest_dir, json!({
        "status": "accepted",
        "clip_id": fixture.clip_id,
        "job_id": response.job_id,
        "estimate_ms": response.estimate_ms,
        "source_path": clip_path,
        "models_dir": models_dir,
        "audio_enabled": audio_enabled,
        "expected_when_enabled": fixture.expected_when_enabled,
    }));
}

#[test]
fn native_vsl_wire_contract_covers_smoke_fields() {
    let frame = vsl::types::FrameIndex {
        frame_idx: 1,
        timestamp_ms: 250,
        objects: vec![vsl::types::DetectedObject {
            tracking_id: "person-1".into(),
            label: "person".into(),
            confidence: 0.91,
            bbox: vsl::types::Bbox { x: 0.1, y: 0.2, w: 0.3, h: 0.4 },
            face_bbox: None,
            is_primary_subject: true,
            is_offscreen: false,
            feature_hash: Some("abc".into()),
            face_embedding: None,
            pose_keypoints: Some(vec![vsl::types::PoseKeypoint {
                x: 12.0,
                y: 20.0,
                confidence: 0.8,
            }]),
            gaze: Some(vsl::types::Gaze {
                yaw: 0.1,
                pitch: -0.1,
                roll: 0.0,
                confidence: 0.7,
            }),
        }],
        text_regions: vec![vsl::types::TextRegion {
            text: "SALE".into(),
            bbox: vsl::types::Bbox { x: 0.4, y: 0.1, w: 0.2, h: 0.1 },
            confidence: 0.88,
            is_overlay: Some(true),
        }],
        scene_caption: Some("person beside product text".into()),
        saliency_peak: Some(vsl::types::SaliencyPeak { x: 0.55, y: 0.45, strength: 0.9 }),
        focus_map: vec![0.1, 0.9, 0.2, 0.3],
        focus_grid: Some(2),
        depth_grid: Some(vec![0.0; 16 * 16]),
        flow: Some(vsl::types::FlowSummary {
            dx: 1.0,
            dy: -0.5,
            magnitude: 1.12,
            divergence: 0.02,
        }),
        scene_cut_score: Some(0.04),
        clip_embedding: Some(vec![0.0; 512]),
        aesthetic_score: Some(7.2),
        masks: None,
        confidence: 0.82,
    };
    let audio = vsl::types::AudioSegment {
        start_ms: 0,
        end_ms: 500,
        speaker_id: "spk_0".into(),
        text: Some("hello".into()),
        words: Some(vec![vsl::types::AudioWord {
            text: "hello".into(),
            start_ms: 0,
            end_ms: 500,
        }]),
        lip_sync_face_id: Some("person-1".into()),
        lip_sync_conf: Some(0.77),
    };

    let frame_json = serde_json::to_value(&frame).unwrap();
    let audio_json = serde_json::to_value(&audio).unwrap();
    for key in [
        "frameIdx", "timestampMs", "objects", "textRegions", "depthGrid",
        "flow", "clipEmbedding", "aestheticScore", "confidence",
    ] {
        assert!(frame_json.get(key).is_some(), "missing frame key {key}");
    }
    let object = &frame_json["objects"][0];
    for key in ["trackingId", "label", "bbox", "isPrimarySubject", "poseKeypoints", "gaze"] {
        assert!(object.get(key).is_some(), "missing object key {key}");
    }
    for key in ["startMs", "endMs", "speakerId", "text", "words", "lipSyncFaceId"] {
        assert!(audio_json.get(key).is_some(), "missing audio key {key}");
    }
}

fn load_fixture(manifest_dir: &Path) -> SmokeFixture {
    let path = manifest_dir.join("fixtures/native-smoke.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn write_report(manifest_dir: &Path, value: serde_json::Value) {
    let path = manifest_dir.join("target/vsl-native-smoke-report.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create smoke report dir");
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap())
        .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

fn env_truthy(name: &str) -> bool {
    std::env::var(name)
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes"))
        .unwrap_or(false)
}
