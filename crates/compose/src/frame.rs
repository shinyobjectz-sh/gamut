//! Frame primitives. All maps share a common (width, height, data) shape
//! so the integral-image machinery and the GPU shaders see one layout.

use serde::{Deserialize, Serialize};

/// RGB8 frame, packed (R,G,B,R,G,B,…). Caller owns the buffer; the engine
/// never re-decodes — callers (typically VSL) hand in already-decoded
/// frames at the cap resolution.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width:  u32,
    pub height: u32,
    pub rgb:    Vec<u8>,
}

impl Frame {
    pub fn new(width: u32, height: u32, rgb: Vec<u8>) -> Self {
        debug_assert_eq!(rgb.len(), (width * height * 3) as usize, "RGB8 buffer size mismatch");
        Self { width, height, rgb }
    }

    pub fn pixel_count(&self) -> usize {
        (self.width as usize) * (self.height as usize)
    }

    /// Luminance via Rec. 709. CPU fallback used by integral image construction
    /// and as a reference impl for the GPU shader.
    pub fn luminance_u8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixel_count());
        for px in self.rgb.chunks_exact(3) {
            let r = px[0] as f32;
            let g = px[1] as f32;
            let b = px[2] as f32;
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            out.push(y.round().clamp(0.0, 255.0) as u8);
        }
        out
    }
}

/// Per-cell depth, in [0,1]. Closer to 1 = closer to camera. VSL hands
/// these in pre-upsampled (the depth grid is 16×16 native).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepthMap {
    pub width:  u32,
    pub height: u32,
    pub data:   Vec<f32>,
}

/// Sobel-magnitude edge map. Used by edge-contrast scoring + the structural
/// conditioning bundle for video gen providers.
#[derive(Debug, Clone)]
pub struct EdgeMap {
    pub width:  u32,
    pub height: u32,
    pub data:   Vec<f32>,
}

/// Local-variance map (a "busy / calm" texture map). Drives the Density
/// axis of the stage map.
#[derive(Debug, Clone)]
pub struct VarianceMap {
    pub width:  u32,
    pub height: u32,
    pub data:   Vec<f32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum AspectRatio {
    R16x9,
    R9x16,
    R1x1,
    R4x5,
}

impl AspectRatio {
    pub fn ratio(&self) -> f32 {
        match self {
            AspectRatio::R16x9 => 16.0 / 9.0,
            AspectRatio::R9x16 => 9.0 / 16.0,
            AspectRatio::R1x1  => 1.0,
            AspectRatio::R4x5  => 4.0 / 5.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luminance_pure_red() {
        let frame = Frame::new(2, 1, vec![255, 0, 0,  255, 0, 0]);
        let y = frame.luminance_u8();
        // Rec 709: 0.2126 * 255 ≈ 54
        assert_eq!(y, vec![54, 54]);
    }

    #[test]
    fn luminance_pure_white() {
        let frame = Frame::new(1, 1, vec![255, 255, 255]);
        assert_eq!(frame.luminance_u8(), vec![255]);
    }
}
