// Sobel edge magnitude. Input is the luminance buffer produced by
// luminance.wgsl; output is f32 in [0, 1] (normalised by the maximum
// possible 3×3 kernel response on luminance ∈ [0,255]).

struct Dims { w: u32, h: u32, _pad0: u32, _pad1: u32 };

@group(0) @binding(0) var<uniform>             dims : Dims;
@group(0) @binding(1) var<storage, read>       lum  : array<f32>;
@group(0) @binding(2) var<storage, read_write> out  : array<f32>;

const NORM : f32 = 1442.5;

fn sample(x: i32, y: i32) -> f32 {
    let cx = clamp(x, 0, i32(dims.w) - 1);
    let cy = clamp(y, 0, i32(dims.h) - 1);
    return lum[u32(cy) * dims.w + u32(cx)];
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid : vec3<u32>) {
    if (gid.x >= dims.w || gid.y >= dims.h) { return; }

    let x = i32(gid.x);
    let y = i32(gid.y);

    // Boundary cells get zero — matches the CPU reference.
    if (gid.x == 0u || gid.y == 0u || gid.x == dims.w - 1u || gid.y == dims.h - 1u) {
        out[gid.y * dims.w + gid.x] = 0.0;
        return;
    }

    let gx = -sample(x-1, y-1) - 2.0*sample(x-1, y) - sample(x-1, y+1)
           +  sample(x+1, y-1) + 2.0*sample(x+1, y) + sample(x+1, y+1);
    let gy = -sample(x-1, y-1) - 2.0*sample(x, y-1) - sample(x+1, y-1)
           +  sample(x-1, y+1) + 2.0*sample(x, y+1) + sample(x+1, y+1);

    out[gid.y * dims.w + gid.x] = sqrt(gx*gx + gy*gy) / NORM;
}
