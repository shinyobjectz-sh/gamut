// Luminance pass: RGBA8 (packed u32, 1 pixel per word) → Y (Rec. 709, f32).
// The CPU reference (src/pixels.rs) consumes RGB8 directly; the GPU path
// asks the caller to pad RGB→RGBA so each pixel sits on a 4-byte
// boundary (kills the cross-word arithmetic that the prior version did).

struct Dims { w: u32, h: u32, _pad0: u32, _pad1: u32 };

@group(0) @binding(0) var<uniform>             dims : Dims;
@group(0) @binding(1) var<storage, read>       rgba : array<u32>;
@group(0) @binding(2) var<storage, read_write> out  : array<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid : vec3<u32>) {
    if (gid.x >= dims.w || gid.y >= dims.h) { return; }
    let idx   : u32 = gid.y * dims.w + gid.x;
    let pixel : u32 = rgba[idx];
    let r = f32((pixel >>  0u) & 0xffu);
    let g = f32((pixel >>  8u) & 0xffu);
    let b = f32((pixel >> 16u) & 0xffu);
    out[idx] = 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
