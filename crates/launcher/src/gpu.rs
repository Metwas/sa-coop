//! Draws the 3D previews on the graphics card the window itself is drawn with.
//! A model is uploaded once; each picture after that takes only its pose and
//! the camera.

use eframe::egui::TextureId;
use eframe::egui_wgpu::{RenderState, Renderer};
use eframe::egui::mutex::RwLock;
use eframe::wgpu::{self, util::DeviceExt};
use gamedata::model::{Picture, Scene, Texture, Vertex, View};
use std::sync::Arc;

/// What egui takes for pictures: colours are blended as they're stored, like the game does.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Samples per pixel, for smooth edges (every card can do 4).
const SAMPLES: u32 = 4;

const SHADER: &str = r#"
struct Camera {
    // rows
    clip: array<vec4<f32>, 4>,
    turn: array<vec4<f32>, 3>,
}
@group(0) @binding(0) var<uniform> cam: Camera;
// a matrix per line, a row of it per texel
@group(0) @binding(1) var pose: texture_2d<f32>;
@group(1) @binding(0) var skin: texture_2d<f32>;
@group(1) @binding(1) var smooth_: sampler;

struct In {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) bones: vec4<u32>,
    @location(4) weights: vec4<f32>,
    @location(5) tint: vec4<f32>,
    @location(6) gloss: f32,
}
struct Out {
    @builtin(position) at: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) gloss: f32,
}

@vertex fn vertex(v: In) -> Out {
    var p = vec3(0.0);
    var n = vec3(0.0);
    for (var k = 0; k < 4; k++) {
        let w = v.weights[k];
        if w > 0.0 {
            let line = i32(v.bones[k]);
            let m = array(textureLoad(pose, vec2(0, line), 0), textureLoad(pose, vec2(1, line), 0), textureLoad(pose, vec2(2, line), 0));
            let from_ = vec4(v.pos, 1.0);
            p += w * vec3(dot(m[0], from_), dot(m[1], from_), dot(m[2], from_));
            n += w * vec3(dot(m[0].xyz, v.normal), dot(m[1].xyz, v.normal), dot(m[2].xyz, v.normal));
        }
    }
    let q = vec4(p, 1.0);
    var o: Out;
    o.at = vec4(dot(cam.clip[0], q), dot(cam.clip[1], q), dot(cam.clip[2], q), dot(cam.clip[3], q));
    n = vec3(dot(cam.turn[0].xyz, n), dot(cam.turn[1].xyz, n), dot(cam.turn[2].xyz, n));
    o.normal = n / max(length(n), 1e-4);
    o.uv = v.uv;
    o.tint = v.tint;
    o.gloss = v.gloss;
    return o;
}

fn lit(v: Out, texel: vec3<f32>) -> vec3<f32> {
    var l = 0.5;
    var shine = 0.0;
    let len = length(v.normal);
    if len > 0.01 {
        // key light from above the viewer's left shoulder, plus soft fill
        let n = v.normal / len;
        l = dot(n, vec3(0.45, 0.65, 0.61));
        shine = pow(clamp(dot(n, vec3(0.25, 0.91, 0.34)), 0.0, 1.0), 16.0);
    }
    let light = 0.55 + 0.6 * (l * 0.5 + 0.5);
    return min(texel * v.tint.rgb * light + shine * v.gloss, vec3(1.0));
}

@fragment fn solid(v: Out) -> @location(0) vec4<f32> {
    let colour = lit(v, textureSample(skin, smooth_, v.uv).rgb);
    // cut-out (hair, straps): by the full-size texture, or thin bits vanish from afar
    if textureSampleLevel(skin, smooth_, v.uv, 0.0).a < 100.0 / 255.0 {
        discard;
    }
    return vec4(colour, 1.0);
}

@fragment fn glass(v: Out) -> @location(0) vec4<f32> {
    let texel = textureSample(skin, smooth_, v.uv);
    let alpha = texel.a * v.tint.a;
    return vec4(lit(v, texel.rgb) * alpha, alpha);
}
"#;

/// The card and how to draw on it, shared by the previews.
pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// egui's, which shows the pictures (none in tests)
    egui: Option<Arc<RwLock<Renderer>>>,
    camera_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    solid: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// for what has no texture
    white: wgpu::BindGroup,
}

impl Gpu {
    pub fn new(state: &RenderState) -> Gpu {
        Gpu::on(state.device.clone(), state.queue.clone(), Some(state.renderer.clone()))
    }

    fn on(device: wgpu::Device, queue: wgpu::Queue, egui: Option<Arc<RwLock<Renderer>>>) -> Gpu {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("preview"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let picture = |filterable| wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let uniform = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview camera"),
            entries: &[entry(0, wgpu::ShaderStages::VERTEX, uniform), entry(1, wgpu::ShaderStages::VERTEX, picture(false))],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview texture"),
            entries: &[
                entry(0, wgpu::ShaderStages::FRAGMENT, picture(true)),
                entry(1, wgpu::ShaderStages::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("preview"),
            bind_group_layouts: &[Some(&camera_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Uint16x4, 4 => Float32x4, 5 => Unorm8x4, 6 => Float32];
        let pipeline = |name: &str, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                // both sides: the game's models have single sheets for hair and skirts
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(blend.is_none()),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: FORMAT, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let solid = pipeline("solid", None);
        let glass = pipeline("glass", Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("preview"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..Default::default()
        });
        let white = upload(&device, &queue, &texture_layout, &sampler, &Texture { w: 1, h: 1, rgba: vec![255; 4] });
        Gpu { device, queue, egui, camera_layout, texture_layout, solid, glass, sampler, white }
    }
}

/// Half the size, each colour by how much it shows.
fn halved(t: &Texture) -> Texture {
    let (w, h) = ((t.w / 2).max(1), (t.h / 2).max(1));
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut plain, mut alpha) = ([0u32; 3], [0u32; 3], 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let o = ((y * 2 + dy).min(t.h - 1) * t.w + (x * 2 + dx).min(t.w - 1)) * 4;
                let p = &t.rgba[o..o + 4];
                let a = p[3] as u32;
                for c in 0..3 {
                    sum[c] += p[c] as u32 * a;
                    plain[c] += p[c] as u32;
                }
                alpha += a;
            }
            rgba.extend((0..3).map(|c| sum[c].checked_div(alpha).unwrap_or(plain[c] / 4) as u8));
            rgba.push((alpha / 4) as u8);
        }
    }
    Texture { w, h, rgba }
}

/// A texture with its smaller versions, which keep it from shimmering at a distance.
fn upload(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, t: &Texture) -> wgpu::BindGroup {
    let max = device.limits().max_texture_dimension_2d as usize;
    let mut levels = vec![];
    // (skins come from anywhere: a broken one is drawn white)
    let mut level = if t.w > 0 && t.h > 0 && t.rgba.len() >= t.w * t.h * 4 { t.clone() } else { Texture { w: 1, h: 1, rgba: vec![255; 4] } };
    loop {
        let next = (level.w > 1 || level.h > 1).then(|| halved(&level));
        if level.w <= max && level.h <= max {
            levels.push(level);
        }
        match next {
            Some(n) => level = n,
            None => break,
        }
    }
    let extent = |t: &Texture| wgpu::Extent3d { width: t.w as u32, height: t.h as u32, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("preview texture"),
        size: extent(&levels[0]),
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (n, l) in levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: n as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &l.rgba[..l.w * l.h * 4],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(l.w as u32 * 4), rows_per_image: None },
            extent(l),
        );
    }
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("preview texture"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&texture.create_view(&Default::default())) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// A model on the card.
struct Model {
    scene: Scene,
    vertices: wgpu::Buffer,
    textures: Vec<wgpu::BindGroup>,
    /// see-through triangles in the order they're drawn
    order: wgpu::Buffer,
    camera: wgpu::Buffer,
    pose: wgpu::Texture,
    pose_lines: u32,
    camera_group: wgpu::BindGroup,
}

/// The surfaces a picture is made on.
struct Canvas {
    size: [u32; 2],
    /// (tests read it back)
    #[cfg_attr(not(test), expect(dead_code))]
    picture: wgpu::Texture,
    picture_view: wgpu::TextureView,
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
}

/// One preview: a model, and the latest picture of it.
pub struct Stage {
    gpu: Arc<Gpu>,
    model: Option<Model>,
    canvas: Option<Canvas>,
    shown: Option<TextureId>,
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let (Some(id), Some(egui)) = (self.shown, &self.gpu.egui) {
            egui.write().free_texture(&id);
        }
    }
}

impl Stage {
    pub fn new(gpu: Arc<Gpu>) -> Stage {
        Stage { gpu, model: None, canvas: None, shown: None }
    }

    pub fn load(&mut self, picture: &dyn Picture) {
        let Gpu { device, queue, .. } = &*self.gpu;
        let scene = picture.scene();
        // changing a car's paint keeps its textures
        let old = self.model.take();
        let known = |t: &Arc<Texture>| old.as_ref().and_then(|m| m.scene.textures.iter().position(|o| Arc::ptr_eq(o, t)).map(|i| m.textures[i].clone()));
        let textures = scene.textures.iter().map(|t| known(t).unwrap_or_else(|| upload(device, queue, &self.gpu.texture_layout, &self.gpu.sampler, t))).collect();
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("preview vertices"),
            contents: bytemuck::cast_slice(&scene.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let buffer = |label, size: usize, usage| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: size as u64, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let order = buffer("preview order", scene.glass.len().max(1) * 12, wgpu::BufferUsages::INDEX);
        let camera = buffer("preview camera", 7 * 16, wgpu::BufferUsages::UNIFORM);
        let pose_lines = (picture.pose(0.0).len() as u32).clamp(1, device.limits().max_texture_dimension_2d);
        let pose = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview pose"),
            size: wgpu::Extent3d { width: 3, height: pose_lines, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let camera_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview camera"),
            layout: &self.gpu.camera_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: camera.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&pose.create_view(&Default::default())) },
            ],
        });
        self.model = Some(Model { scene, vertices, textures, order, camera, pose, pose_lines, camera_group });
    }

    fn resize(&mut self, size: [u32; 2]) {
        if self.canvas.as_ref().is_some_and(|c| c.size == size) {
            return;
        }
        let device = &self.gpu.device;
        let surface = |format, sample_count, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("preview picture"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        let picture = surface(FORMAT, 1, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC);
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let none = wgpu::TextureUsages::empty();
        let canvas = Canvas { size, picture_view: view(&picture), samples: view(&surface(FORMAT, SAMPLES, none)), depth: view(&surface(DEPTH, SAMPLES, none)), picture };
        if let Some(egui) = &self.gpu.egui {
            let (mut egui, filter) = (egui.write(), wgpu::FilterMode::Linear);
            match self.shown {
                Some(id) => egui.update_egui_texture_from_wgpu_texture(device, &canvas.picture_view, filter, id),
                None => self.shown = Some(egui.register_native_texture(device, &canvas.picture_view, filter)),
            }
        }
        self.canvas = Some(canvas);
    }

    /// Draw the loaded model. `size` is in pixels, `time` seconds into its animation.
    pub fn draw(&mut self, picture: &dyn Picture, size: [u32; 2], view: View, time: f32) {
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        self.resize(size.map(|s| s.clamp(1, max)));
        let (Some(m), Some(c)) = (&self.model, &self.canvas) else { return };
        let Gpu { device, queue, .. } = &*self.gpu;

        let camera = picture.camera(size[0] as usize, size[1] as usize, view);
        let (clip, turn) = camera.matrices();
        let mut rows = clip.to_vec();
        rows.extend(turn);
        queue.write_buffer(&m.camera, 0, bytemuck::cast_slice(&rows));
        let pose = picture.pose(time);
        let mut lines: Vec<[[f32; 4]; 3]> = pose.iter().map(|p| p.rows()).collect();
        lines.resize(m.pose_lines as usize, Default::default());
        queue.write_texture(
            m.pose.as_image_copy(),
            bytemuck::cast_slice(&lines),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(48), rows_per_image: None },
            m.pose.size(),
        );
        let glass = m.scene.glass_in_order(&pose, &camera);
        let order: Vec<[u32; 3]> = glass.iter().map(|g| [g.first, g.first + 1, g.first + 2]).collect();
        queue.write_buffer(&m.order, 0, bytemuck::cast_slice(&order));

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("preview") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &c.samples,
                    depth_slice: None,
                    resolve_target: Some(&c.picture_view),
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Discard },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &c.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            let texture = |t: Option<usize>| t.map_or(&self.gpu.white, |t| &m.textures[t]);
            if !m.scene.vertices.is_empty() {
                pass.set_bind_group(0, &m.camera_group, &[]);
                pass.set_vertex_buffer(0, m.vertices.slice(..));
                pass.set_pipeline(&self.gpu.solid);
                for (t, range) in &m.scene.solid {
                    pass.set_bind_group(1, texture(*t), &[]);
                    pass.draw(range.clone(), 0..1);
                }
            }
            if !glass.is_empty() {
                pass.set_pipeline(&self.gpu.glass);
                pass.set_index_buffer(m.order.slice(..), wgpu::IndexFormat::Uint32);
                let mut from = 0;
                for run in glass.chunk_by(|a, b| a.texture == b.texture) {
                    pass.set_bind_group(1, texture(run[0].texture), &[]);
                    let to = from + run.len() as u32 * 3;
                    pass.draw_indexed(from..to, 0, 0..1);
                    from = to;
                }
            }
        }
        queue.submit([encoder.finish()]);
    }

    /// The latest picture, for egui to show.
    pub fn picture(&self) -> Option<TextureId> {
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gamedata::model::{Camera, Glass, Mat};
    use std::time::Instant;

    /// This computer's graphics card; None (and the test passes) without one.
    fn gpu() -> Option<Arc<Gpu>> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        println!("drawing on {}", adapter.get_info().name);
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).ok()?;
        Some(Arc::new(Gpu::on(device, queue, None)))
    }

    /// The picture's pixels.
    fn read(stage: &Stage) -> Vec<u8> {
        let (gpu, c) = (&stage.gpu, stage.canvas.as_ref().unwrap());
        let line = (c.size[0] * 4).next_multiple_of(256);
        let out = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (line * c.size[1]) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut e = gpu.device.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            c.picture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &out, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(line), rows_per_image: None } },
            c.picture.size(),
        );
        gpu.queue.submit([e.finish()]);
        out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = out.slice(..).get_mapped_range().unwrap();
        data.chunks(line as usize).flat_map(|l| l[..c.size[0] as usize * 4].to_vec()).collect()
    }

    /// Share of pixels that clearly differ.
    fn difference(a: &[u8], b: &[u8]) -> f32 {
        assert_eq!(a.len(), b.len());
        let far = |(a, b): (&[u8], &[u8])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 40);
        a.chunks(4).zip(b.chunks(4)).filter(|p| far(*p)).count() as f32 / (a.len() / 4) as f32
    }

    /// A wall with holes in it, a red board through the wall, green glass over
    /// both and blue glass over that, listed the wrong way round.
    struct Boards;
    impl Picture for Boards {
        fn scene(&self) -> Scene {
            let mut s = Scene::default();
            let mut quad = |x: f32, z: f32, half: f32, y: [f32; 2], tint: [u8; 4]| {
                let first = s.vertices.len() as u32;
                let at = |sx: f32, sz: f32| Vertex {
                    pos: [x + sx * half, if sx < 0.0 { y[0] } else { y[1] }, z + sz * half],
                    normal: [0.0, 1.0, 0.0],
                    uv: [sx * 1.5, sz * 1.5],
                    weights: [0.5, 0.5, 0.0, 0.0],
                    tint,
                    ..Default::default()
                };
                s.vertices.extend([at(-1., -1.), at(1., -1.), at(1., 1.), at(-1., -1.), at(1., 1.), at(-1., 1.)]);
                first
            };
            let wall = quad(0.0, 0.0, 0.8, [0.0, 0.0], [255; 4]);
            let board = quad(0.1, 0.1, 0.5, [-0.4, 0.5], [230, 20, 20, 255]);
            let blue = quad(0.3, -0.2, 0.3, [0.8, 0.8], [0, 0, 255, 128]);
            let green = quad(0.2, -0.3, 0.3, [0.6, 0.6], [0, 255, 0, 128]);
            s.solid = vec![(Some(0), wall..wall + 6), (None, board..board + 6)];
            s.glass = [blue, blue + 3, green, green + 3].map(|first| Glass { first, texture: None }).to_vec();
            let mut rgba = [200u8, 180, 90, 255].repeat(64 * 64);
            for (i, p) in rgba.chunks_mut(4).enumerate() {
                let (x, y) = (i % 64, i / 64);
                if x > 40 && y > 40 {
                    p[3] = 0;
                } else if y < 20 {
                    p[0] = 60;
                }
            }
            s.textures = vec![Arc::new(Texture { w: 64, h: 64, rgba })];
            s
        }
        fn pose(&self, _: f32) -> Vec<Mat> {
            vec![Mat::ID]
        }
        fn camera(&self, w: usize, h: usize, view: View) -> Camera {
            Camera::new(w, h, view, [0.0, 0.05, 0.0], 5.0, h as f32 * 0.5 * view.zoom * 5.0)
        }
    }

    #[test]
    fn draws_what_the_reference_does() {
        let Some(gpu) = gpu() else { return };
        let mut stage = Stage::new(gpu);
        stage.load(&Boards);
        for (yaw, pitch, zoom) in [(0.0, 0.0, 1.0), (0.5, 0.3, 1.0), (-0.7, -0.4, 2.5), (3.0, 1.0, 0.8)] {
            let view = View { yaw, pitch, zoom };
            stage.draw(&Boards, [300, 260], view, 0.0);
            let (mine, reference) = (read(&stage), Boards.render(300, 260, view, 0.0));
            // glass over nothing: the reference mixes in the dark backdrop, here it's mixed when shown
            let mine: Vec<u8> = mine.chunks(4).zip(reference.chunks(4)).flat_map(|(p, r)| {
                let missing = r[3].saturating_sub(p[3]) as u32;
                [p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32].iter().enumerate().map(|(i, c)| (c + if i < 3 { 30 * missing / 255 } else { missing }) as u8).collect::<Vec<_>>()
            }).collect();
            let d = difference(&mine, &reference);
            println!("{view:?}: {:.2}% differs", d * 100.0);
            assert!(d < 0.02, "{view:?}: {d}");
        }
    }

    /// The preview as the window shows it: egui puts the picture where it
    /// belongs, unscaled, and keeps asking for the next one.
    #[test]
    fn shows_in_the_window() {
        use eframe::egui::{self, pos2, vec2, Rect};
        let Some(gpu) = gpu() else { return };
        let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
        let renderer = Arc::new(RwLock::new(Renderer::new(&device, FORMAT, Default::default())));
        let gpu = Arc::new(Gpu::on(device.clone(), queue.clone(), Some(renderer.clone())));
        let still = View { yaw: 0.0, pitch: 0.0, zoom: 1.0 };
        let mut table = crate::viewer::Turntable::new(gpu.clone(), still, true);
        let ctx = egui::Context::default();
        let mut window = Stage::new(gpu);
        for (frame, size) in [[400u32, 300], [400, 300], [320, 360]].into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(size[0] as f32, size[1] as f32))),
                time: Some(frame as f64 / 144.0),
                focused: true,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| table.ui(ui, Some(&Boards), "missing"));
            assert!(out.viewport_output.values().all(|v| v.repaint_delay.is_zero()), "it stops moving");
            window.resize(size);
            let canvas = window.canvas.as_ref().unwrap();
            let shapes = ctx.tessellate(out.shapes, 1.0);
            let screen = eframe::egui_wgpu::ScreenDescriptor { size_in_pixels: size, pixels_per_point: 1.0 };
            let mut egui = renderer.write();
            for (id, d) in &out.textures_delta.set {
                for d in d {
                    egui.update_texture(&device, &queue, *id, d);
                }
            }
            let mut e = device.create_command_encoder(&Default::default());
            egui.update_buffers(&device, &queue, &mut e, &shapes, &screen);
            {
                let pass = e.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &canvas.picture_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                egui.render(&mut pass.forget_lifetime(), &shapes, &screen);
            }
            queue.submit([e.finish()]);
            drop(egui);
            let px = read(&window);
            let at = |x: u32, y: u32| { let o = ((y * size[0] + x) * 4) as usize; [px[o], px[o + 1], px[o + 2]] };
            if let Ok(out) = std::env::var("SA_DUMP") {
                std::fs::write(format!("{out}/window{frame}-{}x{}.rgba", size[0], size[1]), &px).unwrap();
            }
            // the red board shows in the upper left, above the glass
            let (cx, cy) = (size[0] / 2, (size[1] - 26) / 2);
            let red = (0..cx).any(|x| { let [r, g, b] = at(x, cy * 6 / 10); r > 150 && g < 80 && b < 80 });
            assert!(red, "frame {frame}: no board");
            let [r, g, b] = at(cx, 14);
            assert!(r == g && g == b, "frame {frame}: the backdrop isn't plain: {r} {g} {b}");
        }
    }

    /// Characters from SA_MODELS (a folder of .dff and .txd pairs) look as they
    /// do in the reference, and how long a picture takes. SA_DUMP=dir keeps both.
    #[test]
    fn real_characters() {
        let (Ok(dir), Some(gpu)) = (std::env::var("SA_MODELS"), gpu()) else { return };
        let mut stage = Stage::new(gpu);
        let mut n = 0;
        for f in std::fs::read_dir(dir).unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dff"))) {
            let Ok(txd) = std::fs::read(f.with_extension("txd")) else { continue };
            let Some(c) = gamedata::model::Character::from_files(&std::fs::read(&f).unwrap(), &txd, None) else { continue };
            stage.load(&c);
            let (size, view) = ([600, 800], View { yaw: 0.4, pitch: 0.1, zoom: 1.0 });
            stage.draw(&c, size, view, 0.5);
            let mine = read(&stage);
            let t = Instant::now();
            let reference = c.render(600, 800, view, 0.5);
            let slow = t.elapsed();
            let t = Instant::now();
            for i in 0..100 {
                stage.draw(&c, size, View { yaw: i as f32 * 0.01, ..view }, i as f32 * 0.01);
            }
            stage.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let fast = t.elapsed() / 100;
            let d = difference(&mine, &reference);
            let name = f.file_stem().unwrap().to_string_lossy().into_owned();
            println!("{name}: {:.2}% differs, {} triangles, {fast:?} a picture (was {slow:?})", d * 100.0, stage.model.as_ref().unwrap().scene.vertices.len() / 3);
            if let Ok(out) = std::env::var("SA_DUMP") {
                std::fs::write(format!("{out}/{name}-gpu.rgba"), &mine).unwrap();
                std::fs::write(format!("{out}/{name}-ref.rgba"), &reference).unwrap();
            }
            assert!(d < 0.03, "{name}: {d}");
            n += 1;
        }
        assert!(n > 0, "no characters there");
    }
}
