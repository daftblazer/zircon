// A frosted glass pane over the lattice: the ground's own smooth light (ground.wgsl, without the
// facets: that is what blurring the procedural backdrop leaves), the glass tint, the text colour
// at 2.5 % and a hairline edge, in a rounded rectangle (a signed distance). The prelude comes first.

struct P {
    screen: vec2<f32>, // the whole window in physical pixels
    unit: f32,
    dim: f32,          // the dimming of the ground under a dialog
    rect: vec4<f32>,   // the pane: x, y, width, height in physical pixels
    shape: vec4<f32>,  // x: corner radius, y: edge width (pixels), z: the picture's opacity
    base: vec4<f32>,
    light: vec4<f32>,
    tint: vec4<f32>,
    text: vec4<f32>,   // the text colour; its alpha is the plate's strength (2.5 %)
    edge: vec4<f32>,
    dim_ink: vec4<f32>,
    params: vec4<f32>, // x: the vignette's strength
};

@group(0) @binding(0) var<uniform> u: P;

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var v: V;
    v.pos = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    v.uv = p;
    return v;
}

fn rounded_box(p: vec2<f32>, hw: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - hw + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs(in: V) -> @location(0) vec4<f32> {
    let local = in.uv * u.rect.zw;
    let p = u.rect.xy + local;
    let d = rounded_box(local - u.rect.zw * 0.5, u.rect.zw * 0.5, u.shape.x);
    let inside = 1.0 - smoothstep(-0.5, 0.5, d);
    var col = ground_at(p, u.screen, u.unit, u.base.rgb, u.light.rgb, u.params.x, 0.055);
    col = mix(col, u.dim_ink.rgb, u.dim * u.dim_ink.a);
    col = mix(col, u.tint.rgb, u.tint.a);
    col = mix(col, u.text.rgb, u.text.a);
    // The edge: a band of `shape.y` pixels inside the outline.
    let band = 1.0 - smoothstep(0.0, 1.0, abs(d + u.shape.y * 0.5) - u.shape.y * 0.5);
    col = mix(col, u.edge.rgb, u.edge.a * band);
    col = col + (grain(floor(p)) - 0.5) * (3.0 / 255.0);
    return vec4<f32>(col, inside * u.shape.z);
}
