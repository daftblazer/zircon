// A soft round pool of one colour: alpha by distance from the centre through up to three stops.

struct U {
    size: vec2<f32>,
    pad: vec2<f32>,
    color: vec4<f32>,
    pos: vec4<f32>,    // the three stops' distances (fraction of the radius)
    alpha: vec4<f32>,  // the three stops' alphas; w: the whole pool's opacity
};

@group(0) @binding(0) var<uniform> u: U;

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

@fragment
fn fs(in: V) -> @location(0) vec4<f32> {
    let d = length(in.uv - vec2<f32>(0.5, 0.5)) * 2.0;
    if (u.pad.x > 0.5) {
        // Two still streaks across the ring of a label (pad.x is the mode): a triangle in the
        // turn around the disc, clockwise from three o'clock plus 0.3 pi, 0.07 of a turn wide.
        if (d > 0.97 || d < 0.17) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        let p = in.uv - vec2<f32>(0.5, 0.5);
        let turn = fract((atan2(p.y, p.x) - 0.9424778) / 6.2831855);
        let s1 = max(0.0, 1.0 - abs(turn - 0.25) / 0.07) * 0.55;
        let s2 = max(0.0, 1.0 - abs(turn - 0.75) / 0.07) * 0.35;
        return vec4<f32>(u.color.rgb, max(s1, s2) * u.alpha.w);
    }
    var a = 0.0;
    if (d <= u.pos.x) {
        a = u.alpha.x;
    } else if (d <= u.pos.y) {
        a = mix(u.alpha.x, u.alpha.y, (d - u.pos.x) / max(u.pos.y - u.pos.x, 0.0001));
    } else if (d <= u.pos.z) {
        a = mix(u.alpha.y, u.alpha.z, (d - u.pos.y) / max(u.pos.z - u.pos.y, 0.0001));
    }
    if (d > 1.0) {
        a = 0.0;
    }
    return vec4<f32>(u.color.rgb, a * u.alpha.w);
}
