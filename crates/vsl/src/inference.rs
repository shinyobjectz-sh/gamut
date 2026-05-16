//! Shared ort helpers. Centralizes execution-provider selection and
//! the boilerplate for opening sessions, so DINO / OCR / heads / SAM3
//! all get the same Apple GPU / Neural Engine acceleration on macOS.

use std::path::Path;

use anyhow::{anyhow, Result};
use ort::execution_providers::ExecutionProviderDispatch;
use ort::session::{builder::GraphOptimizationLevel, Session};

// Re-export the existing helper so callers can `use crate::inference::ort_anyhow`
// without reaching across module boundaries.
pub(crate) use crate::heads::ort_anyhow;

/// Pick execution providers. Order matters — ort tries them in order
/// and falls back to the next one for ops a provider doesn't support.
/// CoreML uses Apple's ANE / GPU on macOS; CUDA on Linux/Windows;
/// CPU is the always-available fallback.
pub fn pick_providers() -> Vec<ExecutionProviderDispatch> {
    let mut v: Vec<ExecutionProviderDispatch> = Vec::new();
    #[cfg(feature = "coreml")]
    {
        use ort::execution_providers::CoreMLExecutionProvider;
        // .with_ane_only(false) lets the runtime fall through to GPU/CPU
        // for ops the Neural Engine can't run. The default is fine for
        // dynamic-shape models like SAM3 / OCR.
        v.push(CoreMLExecutionProvider::default().build());
    }
    #[cfg(feature = "cuda")]
    {
        use ort::execution_providers::CUDAExecutionProvider;
        v.push(CUDAExecutionProvider::default().build());
    }
    use ort::execution_providers::CPUExecutionProvider;
    v.push(CPUExecutionProvider::default().build());
    v
}

/// Number of threads to give a single ort session. We leave one core
/// free so ffmpeg / the axum runtime / the rest of the worker stay
/// responsive while inference runs.
pub fn num_cpus_for_inference() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().saturating_sub(1).max(1))
        .unwrap_or(2)
}

/// Open an ort Session from an .onnx file with the standard provider
/// stack. Optionally hands ort the external-data sidecars in memory.
///
/// Why we need the in-memory path: ort 2.0-rc.10's external-data
/// resolver concatenates `model_path` with the relative `location`
/// from the .onnx (e.g. `sam3.onnx` + `weights.bin` →
/// `sam3.onnx/weights.bin`) instead of using `model_path.parent()`.
/// That always fails. `with_external_initializer_file_in_memory`
/// bypasses the path resolver entirely — we read the .bin ourselves
/// and ort consumes it directly.
///
/// `external_data` is a list of (filename-as-referenced-in-onnx, path-on-disk)
/// pairs. Pass `&[]` for models whose weights live inside the .onnx.
pub fn open_session(weights: &Path) -> Result<Session> {
    open_session_with_external(weights, &[])
}

/// CPU-only session opener. Use for *small* models (< 10 MB) where
/// CoreML's per-call dispatch overhead dominates the actual inference.
/// Measured on the trained heads (face/body/saliency, 3-8 MB each):
///   CPU:    145 ms / 46-frame clip
///   CoreML: 758 ms / 46-frame clip   (5× slower from dispatch overhead)
/// CoreML is the right default for big models (DINO, depth, OCR);
/// this opt-out is for the tiny ones where CPU wins.
pub fn open_session_cpu(weights: &Path) -> Result<Session> {
    use ort::execution_providers::CPUExecutionProvider;
    let canonical = std::fs::canonicalize(weights)
        .map_err(|e| anyhow!("canonicalize {}: {e}", weights.display()))?;
    Session::builder().map_err(ort_anyhow)?
        .with_execution_providers([CPUExecutionProvider::default().build()])
        .map_err(ort_anyhow)?
        .with_optimization_level(GraphOptimizationLevel::Level3).map_err(ort_anyhow)?
        .with_intra_threads(num_cpus_for_inference()).map_err(ort_anyhow)?
        .commit_from_file(&canonical)
        .map_err(|e| anyhow!("loading {}: {e}", canonical.display()))
}

pub fn open_session_with_external(
    weights:       &Path,
    external_data: &[(&str, &Path)],
) -> Result<Session> {
    let canonical = std::fs::canonicalize(weights)
        .map_err(|e| anyhow!("canonicalize {}: {e}", weights.display()))?;

    let mut builder = Session::builder().map_err(ort_anyhow)?
        .with_execution_providers(pick_providers()).map_err(ort_anyhow)?
        .with_optimization_level(GraphOptimizationLevel::Level3).map_err(ort_anyhow)?
        .with_intra_threads(num_cpus_for_inference()).map_err(ort_anyhow)?;

    for (referenced_name, on_disk) in external_data {
        let bytes = std::fs::read(on_disk)
            .map_err(|e| anyhow!("reading external weights {}: {e}", on_disk.display()))?;
        builder = builder
            .with_external_initializer_file_in_memory(
                Path::new(*referenced_name),
                std::borrow::Cow::Owned(bytes),
            )
            .map_err(ort_anyhow)?;
    }

    builder.commit_from_file(&canonical)
        .map_err(|e| anyhow!("loading {}: {e}", canonical.display()))
}

