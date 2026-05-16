// Bilinear depth upsample from a small (e.g. 16×16) depth grid to the
// analysis-cap resolution (default 384×216). Source layout: tightly
// packed f32; destination layout: tightly packed f32.

struct Dims {
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
};

@group(0) @binding(0) var<uniform>             dims : Dims;
@group(0) @binding(1) var<storage, read>       src  : array<f32>;
@group(0) @binding(2) var<storage, read_write> dst  : array<f32>;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid : vec3<u32>) {
    if (gid.x >= dims.dst_w || gid.y >= dims.dst_h) { return; }

    let denom_x = max(1.0, f32(dims.dst_w) - 1.0);
    let denom_y = max(1.0, f32(dims.dst_h) - 1.0);

    let sx = (f32(dims.src_w) - 1.0) / denom_x;
    let sy = (f32(dims.src_h) - 1.0) / denom_y;

    let fx = f32(gid.x) * sx;
    let fy = f32(gid.y) * sy;

    let x0 = u32(floor(fx));
    let y0 = u32(floor(fy));
    let x1 = min(x0 + 1u, dims.src_w - 1u);
    let y1 = min(y0 + 1u, dims.src_h - 1u);

    let tx = fx - f32(x0);
    let ty = fy - f32(y0);

    let v00 = src[y0 * dims.src_w + x0];
    let v01 = src[y0 * dims.src_w + x1];
    let v10 = src[y1 * dims.src_w + x0];
    let v11 = src[y1 * dims.src_w + x1];

    let v0 = mix(v00, v01, tx);
    let v1 = mix(v10, v11, tx);

    dst[gid.y * dims.dst_w + gid.x] = mix(v0, v1, ty);
}
