// The lattice ground's light, shared by the backdrop and the glass panes (which draw its smooth
// part, without the facets). Coordinates are physical pixels of the whole screen; `unit` is the
// pixels per unit (screen height / 1080). The recipe is the mockup's: the dark base mixed towards
// the light by a falloff from the upper right (and a faint pool at the lower left), a glow of the
// light on top, and a vignette towards the edges.

fn hash3(i: f32, j: f32, k: f32) -> f32 {
    let v = sin(i * 127.1 + j * 311.7 + k * 74.7) * 43758.5453;
    return v - floor(v);
}

fn grain(p: vec2<f32>) -> f32 {
    let v = sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453;
    return v - floor(v);
}

// The light's strength at a point: 0.. about 0.5.
fn light_t(p: vec2<f32>, screen: vec2<f32>, unit: f32) -> f32 {
    let q = p / unit;
    let wu = screen.x / unit;
    let hu = screen.y / unit;
    let d1 = length(vec2<f32>(q.x - 0.755 * wu, (q.y - 0.241 * hu) * 1.3));
    let d2 = length(vec2<f32>(q.x - 0.156 * wu, q.y - 0.833 * hu));
    return 0.42 * exp(-d1 / 650.0) + 0.05 * exp(-d2 / 500.0);
}

// The ground colour at a point; `extra` is added to the light's strength (a facet's own).
fn ground_at(p: vec2<f32>, screen: vec2<f32>, unit: f32, base: vec3<f32>, light: vec3<f32>, vignette: f32, extra: f32) -> vec3<f32> {
    let t = clamp(light_t(p, screen, unit) + extra, 0.0, 1.0);
    var col = mix(base, light, t * 0.55);
    let uv = p / screen;
    let glow = 0.18 * (1.0 - clamp(length((uv - vec2<f32>(0.75, 0.22)) / 0.6), 0.0, 1.0));
    col = mix(col, light, glow);
    let v = clamp((length((uv - vec2<f32>(0.5, 0.5)) / 0.75) - 0.55) / 0.45, 0.0, 1.0) * vignette;
    return mix(col, vec3<f32>(0.0), v);
}
