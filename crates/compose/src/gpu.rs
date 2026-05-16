//! wgpu wiring for the pixel passes. The CPU implementations in
//! `pixels.rs` are the reference; this module mirrors them on the GPU
//! and the parity tests at the bottom of this file enforce equivalence.
//!
//! We expose one pipeline per shader. A `GpuContext` owns the device +
//! queue and is reused across pipelines. Pipelines are cheap to keep
//! around — bind-group layouts and compute pipelines compile once at
//! startup.

#![cfg(feature = "gpu")]

use anyhow::{anyhow, Result};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;
use wgpu::util::DeviceExt;

pub mod shader_source {
    pub const LUMINANCE:      &str = include_str!("../shaders/luminance.wgsl");
    pub const EDGE_SOBEL:     &str = include_str!("../shaders/edge_sobel.wgsl");
    pub const VARIANCE:       &str = include_str!("../shaders/variance.wgsl");
    pub const DEPTH_UPSAMPLE: &str = include_str!("../shaders/depth_upsample.wgsl");
}

/// One device + queue, shared by every pipeline. `new()` is async because
/// adapter acquisition is async; callers without an async runtime use
/// `new_blocking()` which wraps `pollster`.
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue:  wgpu::Queue,
}

impl GpuContext {
    pub async fn new() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            ..Default::default()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
            })
            .await
            .ok_or_else(|| anyhow!("no compatible GPU adapter"))?;
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("colorwave-compose"),
                    required_features: wgpu::Features::empty(),
                    required_limits:   wgpu::Limits::downlevel_defaults(),
                    memory_hints:      wgpu::MemoryHints::Performance,
                },
                None,
            )
            .await?;
        Ok(Self { device, queue })
    }

    pub fn new_blocking() -> Result<Self> {
        pollster::block_on(Self::new())
    }
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Dims4 {
    w:    u32,
    h:    u32,
    pad0: u32,
    pad1: u32,
}

/// GPU luminance pass. Holds its own bind-group layout + pipeline.
pub struct LuminancePipeline {
    layout:   wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl LuminancePipeline {
    pub fn new(ctx: &GpuContext) -> Self {
        let module = ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label:  Some("luminance"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(shader_source::LUMINANCE)),
        });

        let layout = ctx.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("luminance.bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = ctx.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("luminance.pl"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });

        let pipeline = ctx.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("luminance.cp"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: "main",
            compilation_options: Default::default(),
            cache: None,
        });

        Self { layout, pipeline }
    }

    /// Run the pass and read the result back to host memory.
    /// `rgba` is one u32 per pixel (R in low byte, then G, then B, A=0).
    pub fn run(&self, ctx: &GpuContext, width: u32, height: u32, rgba: &[u32]) -> Result<Vec<f32>> {
        debug_assert_eq!(rgba.len(), (width * height) as usize);
        let n = (width * height) as u64;

        let dims = Dims4 { w: width, h: height, pad0: 0, pad1: 0 };

        let dims_buf = ctx.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("luminance.dims"),
            contents: bytemuck::bytes_of(&dims),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let in_buf = ctx.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("luminance.in"),
            contents: bytemuck::cast_slice(rgba),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let out_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("luminance.out"),
            size: n * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("luminance.read"),
            size: n * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("luminance.bg"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: dims_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: in_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: out_buf.as_entire_binding() },
            ],
        });

        let mut encoder = ctx.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("luminance.encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("luminance.pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            // 8×8 workgroup — round up.
            let gx = (width  + 7) / 8;
            let gy = (height + 7) / 8;
            pass.dispatch_workgroups(gx, gy, 1);
        }
        encoder.copy_buffer_to_buffer(&out_buf, 0, &read_buf, 0, n * 4);
        ctx.queue.submit(Some(encoder.finish()));

        // Map readback. wgpu requires a poll while the map is pending.
        let slice = read_buf.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel::<Result<(), wgpu::BufferAsyncError>>();
        slice.map_async(wgpu::MapMode::Read, move |r| { let _ = sender.send(r); });
        ctx.device.poll(wgpu::Maintain::Wait);
        receiver.recv().map_err(|e| anyhow!("readback channel closed: {e}"))??;

        let view = slice.get_mapped_range();
        let out: Vec<f32> = bytemuck::cast_slice(&view).to_vec();
        drop(view);
        read_buf.unmap();
        Ok(out)
    }
}

/// GPU Sobel edge pass. Input: f32 luminance buffer. Output: f32 edge
/// magnitude in [0, 1] (normalised by the worst-case 3×3 kernel response).
pub struct SobelPipeline {
    layout:   wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl SobelPipeline {
    pub fn new(ctx: &GpuContext) -> Self {
        let module = ctx.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label:  Some("sobel"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(shader_source::EDGE_SOBEL)),
        });

        let layout = ctx.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sobel.bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = ctx.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sobel.pl"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });

        let pipeline = ctx.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("sobel.cp"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: "main",
            compilation_options: Default::default(),
            cache: None,
        });

        Self { layout, pipeline }
    }

    pub fn run(&self, ctx: &GpuContext, width: u32, height: u32, lum: &[f32]) -> Result<Vec<f32>> {
        debug_assert_eq!(lum.len(), (width * height) as usize);
        let n = (width * height) as u64;
        let dims = Dims4 { w: width, h: height, pad0: 0, pad1: 0 };

        let dims_buf = ctx.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sobel.dims"),
            contents: bytemuck::bytes_of(&dims),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let in_buf = ctx.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sobel.in"),
            contents: bytemuck::cast_slice(lum),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let out_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sobel.out"),
            size: n * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sobel.read"),
            size: n * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sobel.bg"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: dims_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: in_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: out_buf.as_entire_binding() },
            ],
        });

        let mut encoder = ctx.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("sobel.encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sobel.pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            let gx = (width  + 7) / 8;
            let gy = (height + 7) / 8;
            pass.dispatch_workgroups(gx, gy, 1);
        }
        encoder.copy_buffer_to_buffer(&out_buf, 0, &read_buf, 0, n * 4);
        ctx.queue.submit(Some(encoder.finish()));

        let slice = read_buf.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel::<Result<(), wgpu::BufferAsyncError>>();
        slice.map_async(wgpu::MapMode::Read, move |r| { let _ = sender.send(r); });
        ctx.device.poll(wgpu::Maintain::Wait);
        receiver.recv().map_err(|e| anyhow!("readback channel closed: {e}"))??;

        let view = slice.get_mapped_range();
        let out: Vec<f32> = bytemuck::cast_slice(&view).to_vec();
        drop(view);
        read_buf.unmap();
        Ok(out)
    }
}

/// Pack an RGB8 buffer into one-u32-per-pixel for the GPU luminance pass.
/// Layout: byte 0 = R, byte 1 = G, byte 2 = B, byte 3 = 0.
pub fn pack_rgb_to_rgba_u32(rgb: &[u8]) -> Vec<u32> {
    debug_assert_eq!(rgb.len() % 3, 0);
    let mut out = Vec::with_capacity(rgb.len() / 3);
    for px in rgb.chunks_exact(3) {
        let r = px[0] as u32;
        let g = px[1] as u32;
        let b = px[2] as u32;
        out.push(r | (g << 8) | (b << 16));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Frame;

    fn solid(width: u32, height: u32, rgb: [u8; 3]) -> Frame {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) { data.extend_from_slice(&rgb); }
        Frame::new(width, height, data)
    }

    #[test]
    fn shader_sources_present() {
        for s in [
            shader_source::LUMINANCE,
            shader_source::EDGE_SOBEL,
            shader_source::VARIANCE,
            shader_source::DEPTH_UPSAMPLE,
        ] {
            assert!(!s.is_empty());
        }
    }

    #[test]
    fn pack_rgb_to_rgba_u32_layout() {
        let rgb = vec![0xAA, 0xBB, 0xCC];
        let packed = pack_rgb_to_rgba_u32(&rgb);
        // R=AA → byte 0; G=BB → byte 1; B=CC → byte 2; A=0
        assert_eq!(packed, vec![0x00CCBBAA]);
    }

    /// GPU↔CPU parity for the luminance pass on a synthetic frame.
    /// CI runners without a GPU adapter skip silently — the production
    /// path is the CPU pipeline, so a missing adapter is not a failure.
    #[test]
    fn luminance_gpu_matches_cpu() {
        let ctx = match GpuContext::new_blocking() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("skipping GPU parity test: no adapter ({e})");
                return;
            }
        };
        let pipeline = LuminancePipeline::new(&ctx);

        // Mixed-content 16×16 synthetic frame.
        let mut rgb = Vec::with_capacity(16 * 16 * 3);
        for y in 0..16u8 {
            for x in 0..16u8 {
                rgb.extend_from_slice(&[x * 16, y * 16, ((x + y) * 8).min(255)]);
            }
        }
        let frame = Frame::new(16, 16, rgb.clone());
        let cpu = frame.luminance_u8();

        let packed = pack_rgb_to_rgba_u32(&rgb);
        let gpu_f32 = pipeline.run(&ctx, 16, 16, &packed).expect("gpu run");

        // GPU output is f32 luminance pre-rounding. Compare to the
        // unrounded CPU formula directly to keep tolerance honest.
        for i in 0..(16 * 16) {
            let r = rgb[i * 3 + 0] as f32;
            let g = rgb[i * 3 + 1] as f32;
            let b = rgb[i * 3 + 2] as f32;
            let cpu_f = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            assert!(
                (gpu_f32[i] - cpu_f).abs() < 0.02,
                "GPU/CPU mismatch at {}: gpu={}, cpu_f={}, cpu_u8={}",
                i, gpu_f32[i], cpu_f, cpu[i],
            );
            // And the rounded form must agree with the u8 reference within 1.
            let gpu_rounded = gpu_f32[i].round().clamp(0.0, 255.0) as u8;
            assert!(
                (gpu_rounded as i32 - cpu[i] as i32).abs() <= 1,
                "GPU/CPU rounded mismatch at {}: gpu={}, cpu={}", i, gpu_rounded, cpu[i],
            );
        }
    }

    /// GPU↔CPU parity for the Sobel pass. Builds a synthetic frame with
    /// a known step edge, runs CPU + GPU, asserts every cell is within
    /// FP epsilon. Boundary cells are zero on both paths.
    #[test]
    fn sobel_gpu_matches_cpu() {
        use crate::pixels::sobel_edge_cpu;

        let ctx = match GpuContext::new_blocking() {
            Ok(c) => c,
            Err(e) => { eprintln!("skipping GPU Sobel parity: {e}"); return; }
        };
        let pipeline = SobelPipeline::new(&ctx);

        // Synthetic frame: vertical step edge halfway across.
        let mut rgb = Vec::with_capacity(16 * 16 * 3);
        for _ in 0..16 {
            for x in 0..16 {
                let v = if x < 8 { 30 } else { 220 };
                rgb.extend_from_slice(&[v, v, v]);
            }
        }
        let frame = Frame::new(16, 16, rgb);

        let cpu_edge = sobel_edge_cpu(&frame);
        let lum = frame.luminance_u8().into_iter().map(|v| v as f32).collect::<Vec<f32>>();
        let gpu_edge = pipeline.run(&ctx, 16, 16, &lum).expect("gpu sobel run");

        assert_eq!(cpu_edge.data.len(), gpu_edge.len());

        // Maximum absolute error in normalised edge magnitude. The CPU
        // path uses (gx*gx + gy*gy).sqrt() / NORM where NORM ≈ 1442.5;
        // FP shading on Metal should match within ~1e-3 on this scale.
        let mut max_err = 0.0f32;
        for (a, b) in cpu_edge.data.iter().zip(gpu_edge.iter()) {
            let e = (a - b).abs();
            if e > max_err { max_err = e; }
        }
        assert!(max_err < 5e-3, "GPU/CPU Sobel max error too high: {max_err}");
    }

    /// GPU↔CPU parity on a solid grey frame (sanity check for the
    /// constant case — every pixel must come back identical).
    #[test]
    fn luminance_gpu_solid_grey() {
        let ctx = match GpuContext::new_blocking() {
            Ok(c) => c,
            Err(e) => { eprintln!("skipping GPU test: {e}"); return; }
        };
        let pipeline = LuminancePipeline::new(&ctx);
        let frame = solid(8, 8, [128, 128, 128]);
        let packed = pack_rgb_to_rgba_u32(&frame.rgb);
        let out = pipeline.run(&ctx, 8, 8, &packed).expect("gpu run");
        for v in out {
            assert!((v - 128.0).abs() < 0.5, "expected ~128, got {v}");
        }
    }
}
