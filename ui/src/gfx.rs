//! The heavy visuals, each one draw of a custom wgpu pipeline: the backdrop (the lit lattice
//! ground, grain, dimming), the glass panes over it and radial glows (the gem's halo, the disc's
//! halo). All are analytic fragment shaders on one triangle, so their cost doesn't depend on what
//! they paint.
//!
//! The UI walker renders with iced's software renderer, which ignores shader widgets; there
//! (`set_soft`) the same pictures are approximated with canvas shapes so the contact sheets show
//! them.

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use iced::mouse;
use iced::wgpu;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path};
use iced::widget::shader::{self, Shader, Viewport};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme as IcedTheme};

use crate::theme::Theme;

static SOFT: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "walk")]
/// Draw approximations with canvas shapes instead of shaders (the software renderer).
pub fn set_soft(on: bool) {
    SOFT.store(on, Ordering::Relaxed);
}

fn soft() -> bool {
    SOFT.load(Ordering::Relaxed)
}

// ---- the generic one-triangle pipeline with a uniform block per drawn instance ----

/// What differs between the visuals: their shader and the size of their uniform block.
pub trait Kind: 'static {
    const SOURCE: &'static str;
    const UNIFORM_BYTES: u64;
}

struct Slot {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

pub struct Pl<K: Kind> {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    slots: HashMap<u32, Slot>,
    _kind: PhantomData<fn() -> K>,
}

impl<K: Kind> shader::Pipeline for Pl<K> {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("zircon visual"),
            source: wgpu::ShaderSource::Wgsl(K::SOURCE.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("zircon visual uniforms"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("zircon visual layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("zircon visual"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        Pl {
            pipeline,
            layout,
            slots: HashMap::new(),
            _kind: PhantomData,
        }
    }
}

impl<K: Kind> Pl<K> {
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: u32, words: &[f32]) {
        let slot = self.slots.entry(id).or_insert_with(|| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("zircon visual uniforms"),
                size: K::UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("zircon visual uniforms"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            Slot { buffer, bind_group }
        });
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        debug_assert_eq!(bytes.len() as u64, K::UNIFORM_BYTES);
        queue.write_buffer(&slot.buffer, 0, &bytes);
    }

    fn draw(&self, id: u32, pass: &mut wgpu::RenderPass<'_>) -> bool {
        let Some(slot) = self.slots.get(&id) else {
            return true;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &slot.bind_group, &[]);
        pass.draw(0..3, 0..1);
        true
    }
}

fn rgb(c: Color) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

// ---- the ground's light (the same recipe as ground.wgsl) ----

/// The lattice ground's colour at (x, y) of a `w` x `h` screen: the dark base mixed towards the
/// light by a falloff from the upper right, the light's glow and the vignette. `extra` is added to
/// the light's strength (a facet's own).
pub fn ground_at(t: &Theme, w: f32, h: f32, x: f32, y: f32, extra: f32) -> Color {
    let unit = h / 1080.0;
    let (qx, qy) = (x / unit, y / unit);
    let (wu, hu) = (w / unit, h / unit);
    let d1 = ((qx - 0.755 * wu).powi(2) + ((qy - 0.241 * hu) * 1.3).powi(2)).sqrt();
    let d2 = ((qx - 0.156 * wu).powi(2) + (qy - 0.833 * hu).powi(2)).sqrt();
    let strength =
        (0.42 * (-d1 / 650.0).exp() + 0.05 * (-d2 / 500.0).exp() + extra).clamp(0.0, 1.0);
    let mix = |a: Color, b: Color, k: f32| Color {
        r: a.r + (b.r - a.r) * k,
        g: a.g + (b.g - a.g) * k,
        b: a.b + (b.b - a.b) * k,
        a: 1.0,
    };
    let mut col = mix(t.ground_base, t.ground_light, strength * 0.55);
    let (ux, uy) = (x / w, y / h);
    let glow = 0.18
        * (1.0
            - (((ux - 0.75) / 0.6).powi(2) + ((uy - 0.22) / 0.6).powi(2))
                .sqrt()
                .clamp(0.0, 1.0));
    col = mix(col, t.ground_light, glow);
    let v = ((((ux - 0.5) / 0.75).powi(2) + ((uy - 0.5) / 0.75).powi(2)).sqrt() - 0.55) / 0.45;
    mix(col, Color::BLACK, v.clamp(0.0, 1.0) * t.vignette)
}

/// `top` laid over `under` (straight alpha).
fn over(under: Color, top: Color) -> Color {
    Color {
        r: under.r + (top.r - under.r) * top.a,
        g: under.g + (top.g - under.g) * top.a,
        b: under.b + (top.b - under.b) * top.a,
        a: 1.0,
    }
}

// ---- the backdrop ----

pub struct BackdropKind;

impl Kind for BackdropKind {
    const SOURCE: &'static str =
        concat!(include_str!("ground.wgsl"), include_str!("backdrop.wgsl"));
    // size, unit, dim | 4 colours | opacity, vignette
    const UNIFORM_BYTES: u64 = 16 + 4 * 16 + 16;
}

/// The ground with its light and facets; `dim` fades it towards the look's dim ink.
#[derive(Debug, Clone)]
pub struct Backdrop {
    pub id: u32,
    pub look: Theme,
    pub dim: f32,
    /// Window height / 1080.
    pub unit: f32,
}

#[derive(Debug)]
pub struct BackdropPrimitive(Backdrop);

impl shader::Primitive for BackdropPrimitive {
    type Pipeline = Pl<BackdropKind>;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let s = viewport.scale_factor();
        let b = &self.0;
        let t = &b.look;
        let mut w = vec![bounds.width * s, bounds.height * s, b.unit * s, b.dim];
        w.extend(rgb(t.ground_base));
        w.extend(rgb(t.ground_light));
        w.extend(rgb(t.facet_ink));
        w.extend(rgb(t.dim_ink));
        w.extend([t.fade, t.vignette, 0.0, 0.0]);
        pipeline.upload(device, queue, b.id, &w);
    }

    fn draw(&self, pipeline: &Self::Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pipeline.draw(self.0.id, pass)
    }
}

impl<M> shader::Program<M> for Backdrop {
    type State = ();
    type Primitive = BackdropPrimitive;

    fn draw(&self, _state: &(), _cursor: mouse::Cursor, _bounds: Rectangle) -> Self::Primitive {
        BackdropPrimitive(self.clone())
    }
}

/// One triangle of the facet lattice: its corners and a fixed random strength (0..1).
pub struct Facet {
    pub points: [Point; 3],
    pub strength: f32,
}

/// Side of a facet, in units.
const FACET_SIDE: f32 = 210.0;

/// The lattice's triangles for a screen of `width` x `height` (the shader computes the same
/// picture per pixel): rows of triangles 210 units wide, alternately pointing down and up, each
/// with a fixed strength (a hash of its place).
pub fn lattice(width: f32, height: f32, unit: f32) -> Vec<Facet> {
    let s = FACET_SIDE * unit;
    let h = s * 3f32.sqrt() / 2.0;
    let cx = width / 2.0;
    let cols = (cx / s).ceil() as i32 + 1;
    let mut out = Vec::new();
    let rows = (height / h) as i32 + 1;
    for j in -1..rows + 1 {
        for i in -cols..=cols {
            let x0 = cx + i as f32 * s + if j.rem_euclid(2) == 1 { s / 2.0 } else { 0.0 };
            let y0 = j as f32 * h;
            for k in 0..2 {
                let (x1, x2) = if k == 0 {
                    (x0, x0 + s)
                } else {
                    (x0 + s, x0 + s * 1.5)
                };
                let y2 = if k == 0 { y0 } else { y0 + h };
                let (x3, y3) = (x0 + s / 2.0, y0 + h);
                out.push(Facet {
                    points: [Point::new(x1, y0), Point::new(x2, y2), Point::new(x3, y3)],
                    strength: facet_hash(i, j, k),
                });
            }
        }
    }
    out
}

/// A facet's fixed strength seed, the same hash the shader uses.
pub fn facet_hash(i: i32, j: i32, k: i32) -> f32 {
    let v = ((i as f32 * 127.1 + j as f32 * 311.7 + k as f32 * 74.7).sin() * 43758.547) as f64;
    (v - v.floor()) as f32
}

impl<M> canvas::Program<M> for Backdrop {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &IcedTheme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let t = &self.look;
        let (w, h) = (bounds.width, bounds.height);
        // The light as a coarse grid of cells (the software renderer has no gradient to spare).
        let (nx, ny) = (64, 36);
        let (cw, ch) = (w / nx as f32, h / ny as f32);
        for j in 0..ny {
            for i in 0..nx {
                let c = ground_at(t, w, h, (i as f32 + 0.5) * cw, (j as f32 + 0.5) * ch, 0.055);
                f.fill_rectangle(
                    Point::new(i as f32 * cw, j as f32 * ch),
                    Size::new(cw + 1.0, ch + 1.0),
                    Color { a: t.fade, ..c },
                );
            }
        }
        for facet in lattice(w, h, self.unit) {
            let tri = Path::new(|p| {
                p.move_to(facet.points[0]);
                p.line_to(facet.points[1]);
                p.line_to(facet.points[2]);
                p.close();
            });
            let a = 0.07 * facet.strength * t.fade;
            f.fill(
                &tri,
                Color {
                    a,
                    ..t.ground_light
                },
            );
            f.stroke(
                &tri,
                canvas::Stroke::default()
                    .with_width(self.unit.max(1.0))
                    .with_color(Color {
                        a: 0.04 * t.fade,
                        ..t.facet_ink
                    }),
            );
        }
        if self.dim > 0.0 {
            f.fill_rectangle(
                Point::ORIGIN,
                bounds.size(),
                Color {
                    a: self.dim * t.dim_ink.a,
                    ..t.dim_ink
                },
            );
        }
        vec![f.into_geometry()]
    }
}

/// The ground, filling its space. `id` tells apart backdrops drawn in one frame (a scene fading
/// over another).
pub fn backdrop<'a, M: 'a>(id: u32, look: &Theme, dim: f32, unit: f32) -> Element<'a, M> {
    let b = Backdrop {
        id,
        look: *look,
        dim,
        unit,
    };
    if soft() {
        Canvas::new(b)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        Shader::new(b)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

// ---- glass panes over the lattice ----

pub struct PaneKind;

impl Kind for PaneKind {
    const SOURCE: &'static str = concat!(include_str!("ground.wgsl"), include_str!("pane.wgsl"));
    // screen, unit, dim | rect | shape | 6 colours | vignette
    const UNIFORM_BYTES: u64 = 16 + 16 + 16 + 6 * 16 + 16;
}

/// A frosted glass pane over the lattice: it draws the ground's smooth light under its tint, with
/// the hairline edge, in a rounded rectangle. (Over a disc's label art or a game the pane is a
/// plain tinted rounded rectangle, `widgets::glass_over`.)
#[derive(Debug, Clone)]
pub struct Pane {
    pub id: u32,
    pub look: Theme,
    /// The window's size in logical pixels.
    pub screen: (f32, f32),
    pub unit: f32,
    pub dim: f32,
    /// Corner radius and edge width in logical pixels.
    pub radius: f32,
    pub edge: f32,
}

static NEXT_PANE: AtomicU32 = AtomicU32::new(0);

/// A fresh slot for a pane's uniforms (kept clear of the backdrops' ids).
pub fn next_pane_id() -> u32 {
    (1 << 20) + NEXT_PANE.fetch_add(1, Ordering::Relaxed) % 4096
}

#[derive(Debug)]
pub struct PanePrimitive(Pane);

impl shader::Primitive for PanePrimitive {
    type Pipeline = Pl<PaneKind>;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let s = viewport.scale_factor();
        let p = &self.0;
        let t = &p.look;
        let mut w = vec![p.screen.0 * s, p.screen.1 * s, p.unit * s, p.dim];
        w.extend([
            bounds.x * s,
            bounds.y * s,
            bounds.width * s,
            bounds.height * s,
        ]);
        w.extend([p.radius * s, p.edge * s, t.fade, 0.0]);
        w.extend(rgb(t.ground_base));
        w.extend(rgb(t.ground_light));
        w.extend(rgb(t.glass));
        w.extend([t.text.r, t.text.g, t.text.b, 0.025 * t.text.a]);
        w.extend(rgb(t.panel_edge));
        w.extend(rgb(t.dim_ink));
        w.extend([t.vignette, 0.0, 0.0, 0.0]);
        pipeline.upload(device, queue, p.id, &w);
    }

    fn draw(&self, pipeline: &Self::Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pipeline.draw(self.0.id, pass)
    }
}

impl<M> shader::Program<M> for Pane {
    type State = ();
    type Primitive = PanePrimitive;

    fn draw(&self, _state: &(), _cursor: mouse::Cursor, _bounds: Rectangle) -> Self::Primitive {
        PanePrimitive(self.clone())
    }
}

impl<M> canvas::Program<M> for Pane {
    type State = ();

    /// The software path: one flat colour, the ground's under the pane's middle with the tint.
    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &IcedTheme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let t = &self.look;
        let mid = bounds.center();
        let mut col = ground_at(t, self.screen.0, self.screen.1, mid.x, mid.y, 0.055);
        col = over(
            col,
            Color {
                a: self.dim * t.dim_ink.a,
                ..t.dim_ink
            },
        );
        col = over(col, t.glass);
        col = over(
            col,
            Color {
                a: 0.025 * t.text.a,
                ..t.text
            },
        );
        let path = Path::rounded_rectangle(Point::ORIGIN, bounds.size(), self.radius.into());
        f.fill(&path, Color { a: t.fade, ..col });
        let inset = self.edge / 2.0;
        let edge_path = Path::rounded_rectangle(
            Point::new(inset, inset),
            Size::new(bounds.width - self.edge, bounds.height - self.edge),
            (self.radius - inset).max(0.0).into(),
        );
        f.stroke(
            &edge_path,
            canvas::Stroke::default()
                .with_width(self.edge)
                .with_color(t.panel_edge),
        );
        vec![f.into_geometry()]
    }
}

/// A glass pane filling its space (`widgets::glass` sizes it).
pub fn pane<'a, M: 'a>(p: Pane, w: f32, h: f32) -> Element<'a, M> {
    if soft() {
        Canvas::new(p).width(w).height(h).into()
    } else {
        Shader::new(p).width(w).height(h).into()
    }
}

// ---- radial glows ----

pub struct GlowKind;

impl Kind for GlowKind {
    const SOURCE: &'static str = include_str!("glow.wgsl");
    // size | colour | stop positions | stop alphas
    const UNIFORM_BYTES: u64 = 16 + 16 * 3;
}

/// Where the streaks' turn 0 lies (radians clockwise from three o'clock; glow.wgsl has the same).
const STREAK_START: f32 = std::f32::consts::PI * 0.3;

/// A soft pool of one colour on a round area: alpha `stops` are (distance from the centre as a
/// fraction of the radius, alpha), at most three, rising in distance; beyond the last it is clear.
#[derive(Debug, Clone)]
pub struct Glow {
    pub id: u32,
    pub color: Color,
    pub stops: [(f32, f32); 3],
    /// Instead of a pool: two still, soft streaks across the ring of a turning label (the light
    /// on it); `stops` and the colour's alpha are the streaks' strength then.
    pub streaks: bool,
}

#[derive(Debug)]
pub struct GlowPrimitive(Glow);

impl shader::Primitive for GlowPrimitive {
    type Pipeline = Pl<GlowKind>;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let s = viewport.scale_factor();
        let g = &self.0;
        let mut w = vec![
            bounds.width * s,
            bounds.height * s,
            if g.streaks { 1.0 } else { 0.0 },
            0.0,
        ];
        w.extend(rgb(g.color));
        w.extend([g.stops[0].0, g.stops[1].0, g.stops[2].0, 0.0]);
        w.extend([g.stops[0].1, g.stops[1].1, g.stops[2].1, g.color.a]);
        pipeline.upload(device, queue, g.id, &w);
    }

    fn draw(&self, pipeline: &Self::Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pipeline.draw(self.0.id, pass)
    }
}

impl<M> shader::Program<M> for Glow {
    type State = ();
    type Primitive = GlowPrimitive;

    fn draw(&self, _state: &(), _cursor: mouse::Cursor, _bounds: Rectangle) -> Self::Primitive {
        GlowPrimitive(self.clone())
    }
}

impl Glow {
    /// The alpha at `d` (0 centre, 1 rim); the shader does the same.
    pub fn alpha_at(&self, d: f32) -> f32 {
        let [(p0, a0), (p1, a1), (p2, a2)] = self.stops;
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        if d <= p0 {
            a0
        } else if d <= p1 {
            lerp(a0, a1, (d - p0) / (p1 - p0).max(1e-4))
        } else if d <= p2 {
            lerp(a1, a2, (d - p1) / (p2 - p1).max(1e-4))
        } else {
            0.0
        }
    }
}

impl<M> canvas::Program<M> for Glow {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &IcedTheme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut f = Frame::new(renderer, bounds.size());
        let c = bounds.center() - bounds.position();
        let r = bounds.width.min(bounds.height) / 2.0;
        if self.streaks {
            // Two thin wedges of the ring, at the shader's turn positions.
            for (at, a) in [(0.25f32, 0.55f32), (0.75, 0.35)] {
                let path = Path::new(|b| {
                    let pt = |turn: f32, rad: f32| {
                        let ang = turn * std::f32::consts::TAU + STREAK_START;
                        Point::new(c.x + ang.cos() * r * rad, c.y + ang.sin() * r * rad)
                    };
                    b.move_to(pt(at - 0.02, 0.17));
                    b.line_to(pt(at - 0.02, 0.97));
                    b.line_to(pt(at + 0.02, 0.97));
                    b.line_to(pt(at + 0.02, 0.17));
                    b.close();
                });
                f.fill(
                    &path,
                    Color {
                        a: a * 0.5 * self.color.a,
                        ..self.color
                    },
                );
            }
            return vec![f.into_geometry()];
        }
        // Rings from the outside in: each disc is laid over the ones outside it, so its own alpha
        // is what takes the pile up to the pool's alpha at its edge (the pool without a gradient).
        let steps = 64;
        let mut below = 0.0f32;
        for n in 0..steps {
            let d = 1.0 - n as f32 / steps as f32;
            let want = (self.alpha_at(d - 0.5 / steps as f32) * self.color.a).min(0.999);
            if want <= below {
                continue;
            }
            let own = 1.0 - (1.0 - want) / (1.0 - below);
            below = want;
            f.fill(
                &Path::circle(Point::new(c.x, c.y), r * d),
                Color {
                    a: own,
                    ..self.color
                },
            );
        }
        vec![f.into_geometry()]
    }
}

/// A radial glow filling a square of `size` px.
pub fn glow<'a, M: 'a>(g: Glow, size: f32) -> Element<'a, M> {
    if soft() {
        Canvas::new(g).width(size).height(size).into()
    } else {
        Shader::new(g).width(size).height(size).into()
    }
}

/// Unused size marker so the compiler keeps `Size` imported for canvases of fixed size.
#[allow(dead_code)]
fn _size(_: Size) {}
