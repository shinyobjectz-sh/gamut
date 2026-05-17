//! Render an HTML scene to RGBA via upstream Blitz.

use anyrender::{render_to_buffer, PaintScene as _};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig};
use blitz_html::HtmlDocument;
use blitz_paint::paint_scene;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use kurbo::Rect;
use peniko::{Color, Fill};
use std::path::PathBuf;
use std::sync::Arc;

/// Resolves `file://` URLs by reading from the local filesystem. Synchronous
/// (calls `handler.bytes` inline) so image / stylesheet loads complete in time
/// for the document's first `resolve(0.0)` call. Non-file schemes return
/// silently — no network access in the offline render pipeline.
pub struct FileNetProvider;

impl NetProvider for FileNetProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url;
        if url.scheme() != "file" {
            return;
        }
        let path: PathBuf = match url.to_file_path() {
            Ok(p) => p,
            Err(_) => return,
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        handler.bytes(url.as_str().to_owned(), Bytes::from(bytes));
    }
}

/// Render the current state of a `BaseDocument` to RGBA. The document must
/// already be resolved (styles + layout) — caller is responsible for calling
/// `document.resolve(0.0)` after any DOM mutations.
pub fn render_document_to_rgba(doc: &mut BaseDocument, width: u32, height: u32) -> Vec<u8> {
    render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| {
            // White background fill so empty viewports aren't transparent.
            scene.fill(
                Fill::NonZero,
                Default::default(),
                Color::WHITE,
                Default::default(),
                &Rect::new(0.0, 0.0, width as f64, height as f64),
            );
            paint_scene(scene, doc, 1.0, width, height, 0, 0);
        },
        width,
        height,
    )
}

/// Build a parsed + resolved `HtmlDocument` from an HTML string. `base_url`,
/// when supplied, is used to resolve relative URLs in the document (e.g.
/// `<img src="../assets/foo.jpg">`). For scenes loaded off disk, pass the
/// scene file's `file://` URL so relative asset paths resolve.
///
/// Call `document.as_mut().resolve(0.0)` after any subsequent mutations.
pub fn load_html(html: &str, width: u32, height: u32) -> HtmlDocument {
    load_html_with_base(html, width, height, None)
}

/// Like [`load_html`] but also wires a `file://` net provider + a base URL
/// so relative `<img src>` / `<link href>` references resolve against
/// `base_url`.
pub fn load_html_with_base(
    html: &str,
    width: u32,
    height: u32,
    base_url: Option<String>,
) -> HtmlDocument {
    let mut document = HtmlDocument::from_html(
        html,
        DocumentConfig {
            base_url,
            viewport: Some(Viewport::new(width, height, 1.0, ColorScheme::Light)),
            net_provider: Some(Arc::new(FileNetProvider) as Arc<dyn NetProvider>),
            ..Default::default()
        },
    );
    // FileNetProvider delivers bytes synchronously via the document's mpsc
    // tx; `handle_messages` drains those into the document so images +
    // stylesheets register before layout. Without this `<img>` elements
    // never get their pixels, and `<link rel=stylesheet>` never applies.
    // Loop until quiescent — each handle_messages pass may queue further
    // fetches (e.g. a CSS file referencing fonts).
    for _ in 0..4 {
        document.as_mut().handle_messages();
        document.as_mut().resolve(0.0);
    }
    document
}

/// One-shot helper: render an HTML string to RGBA, no animation.
pub fn render_html_to_rgba(html: &str, width: u32, height: u32) -> Vec<u8> {
    let mut document = load_html(html, width, height);
    render_document_to_rgba(document.as_mut(), width, height)
}
