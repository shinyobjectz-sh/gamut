//! Google AI Studio adapters — currently Veo 3.x for txt2vid / img2vid.
//!
//! Fal does not host Veo (probed 2026-05-19; every `fal-ai/veo*` and
//! `fal-ai/google/veo*` path returned 404). The Google AI Studio
//! generative-language API hosts Veo 3.1 in the `*_preview` track:
//!
//! - `models/veo-3.1-generate-preview`
//! - `models/veo-3.1-fast-generate-preview`
//! - `models/veo-3.1-lite-generate-preview`
//!
//! Auth is a query-param API key (`?key=…`). Generation is a
//! long-running operation: POST returns `operations/<id>`; clients poll
//! `GET …/<operation>` until `done: true` and then fetch the video bytes
//! from the response URI.
//!
//! Env var: `GOOGLE_API_KEY`.

pub mod client;
pub mod veo;

pub use client::{GoogleAiClient, GOOGLE_API_KEY_ENV};
pub use veo::{
    GoogleVeoAdapter, VeoModel, MODEL_VEO_3_1_FAST, MODEL_VEO_3_1_LITE, MODEL_VEO_3_1_STANDARD,
    PRICE_PER_SECOND_FAST_USD, PRICE_PER_SECOND_LITE_USD, PRICE_PER_SECOND_STANDARD_USD,
};
