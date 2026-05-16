// Local variance over a (2*radius+1)^2 window. Implementation note:
// the GPU path uses naive sums per pixel; the CPU path uses two
// integral images. For the analysis cap (384×216) the GPU's parallelism
// makes the naive approach competitive; we cross-check the two to
// guard against drift.

struct Dims  { w: u32, h: u32, _pad0: u32, _pad1: u32 };
struct Param { radius: u32, _pad0: u32, _pad1: u32, _pad2: u32 };

@group(0) @binding(0) var<uniform>             dims  : Dims;
@group(0) @binding(1) var<uniform>             param : Param;
@group(0) @binding(2) var<storage, read>       lum   : array<f32>;
@group(0) @binding(3) var<storage, read_write> out   : array<f32>;

fn sample(x: i32, y: i32) -> f32 {
    let cx = clamp(x, 0, i32(dims.w) - 1);
    let cy = clamp(y, 0, i32(dims.h) - 1);
    return lum[u32(cy) * dims.w + u32(cx)];
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid : vec3<u32>) {
    if (gid.x >= dims.w || gid.y >= dims.h) { return; }

    let r = i32(param.radius);
    let cx = i32(gid.x);
    let cy = i32(gid.y);

    var sum   : f32 = 0.0;
    var sumsq : f32 = 0.0;
    var n     : f32 = 0.0;

    for (var dy = -r; dy <= r; dy = dy + 1) {
        for (var dx = -r; dx <= r; dx = dx + 1) {
            let v = sample(cx + dx, cy + dy);
            sum   = sum + v;
            sumsq = sumsq + v * v;
            n     = n + 1.0;
        }
    }
    let mean = sum / n;
    let var_ = max(sumsq / n - mean * mean, 0.0) / (255.0 * 255.0);
    out[gid.y * dims.w + gid.x] = var_;
}
