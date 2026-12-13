// The ground: the lattice, lit from the upper right (ground.wgsl), as faint triangular facets of
// slightly different brightness with hairline edges, and a fine grain so the light doesn't band.
// One triangle, everything computed per pixel. The prelude (ground.wgsl) comes first.

struct U {
    size: vec2<f32>,   // the area in physical pixels
    unit: f32,         // physical pixels per unit (window height / 1080)
    dim: f32,
    base: vec4<f32>,
    light: vec4<f32>,
    line: vec4<f32>,   // the facet lines' colour
    dim_ink: vec4<f32>,
    params: vec4<f32>, // x: the whole picture's opacity, y: the vignette's strength
};

@group(0) @binding(0) var<uniform> u: U;

struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    // One triangle covering the area.
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var v: V;
    v.pos = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    v.uv = p;
    return v;
}

@fragment
fn fs(in: V) -> @location(0) vec4<f32> {
    let p = in.uv * u.size;

    // The facets: rows of triangles `s` wide, alternately pointing down and up.
    let s = 210.0 * u.unit;
    let th = s * 0.8660254;
    let cx = u.size.x / 2.0;
    let row = floor(p.y / th);
    let ty = (p.y - row * th) / th;
    let off = select(0.0, s * 0.5, (i32(row) & 1) == 1);
    let px = p.x - cx - off;
    let ci = floor(px / s);
    let fx = (px - ci * s) / s;
    var ii = ci;
    var k = 0.0;
    if (fx < ty * 0.5) {
        ii = ci - 1.0;
        k = 1.0;
    } else if (fx > 1.0 - ty * 0.5) {
        k = 1.0;
    }
    let h = hash3(ii, row, k);
    var col = ground_at(p, u.size, u.unit, u.base.rgb, u.light.rgb, u.params.y, 0.11 * h);

    // Hairlines along the facets' edges: three families of parallel lines, `th` apart.
    let q = vec2<f32>(p.x - cx, p.y);
    let c1 = dot(q, vec2<f32>(0.8660254, -0.5));
    let c2 = dot(q, vec2<f32>(0.8660254, 0.5));
    let d0 = abs(fract(q.y / th + 0.5) - 0.5) * th;
    let d1 = abs(fract(c1 / th + 0.5) - 0.5) * th;
    let d2 = abs(fract(c2 / th + 0.5) - 0.5) * th;
    let d = min(d0, min(d1, d2));
    let hw = 0.5 * max(u.unit, 1.0);
    let cover = 1.0 - smoothstep(hw - 0.5, hw + 0.5, d);
    let t = light_t(p, u.size, u.unit);
    let a = (0.012 + 0.05 * t + 0.02 * h) * cover * u.line.a;
    col = mix(col, u.line.rgb, a);

    col = mix(col, u.dim_ink.rgb, u.dim * u.dim_ink.a);
    col = col + (grain(floor(p)) - 0.5) * (3.0 / 255.0);
    return vec4<f32>(col, u.params.x);
}
