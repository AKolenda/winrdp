struct Quad {
    // Left, top, width and height in window pixels.
    area: vec4<f32>,
    window: vec2<f32>,
    // Nonzero samples between pixels instead of taking the nearest one.
    filtered: f32,
    // Multiplies the colors, to dim them behind a dialog.
    light: f32,
}

@group(0) @binding(0) var<uniform> quad: Quad;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var between: sampler;

@vertex
fn corner(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    let at = (quad.area.xy + unit * quad.area.zw) / quad.window;
    return vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
}

fn nearest(position: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    let at = (position - quad.area.xy) / quad.area.zw * size;
    return textureLoad(picture, vec2<i32>(clamp(at, vec2<f32>(0.0), size - 1.0)), 0);
}

@fragment
fn desktop(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    var color: vec4<f32>;
    if quad.filtered != 0.0 {
        color = textureSampleLevel(picture, between, (position.xy - quad.area.xy) / quad.area.zw, 0.0);
    } else {
        color = nearest(position.xy);
    }
    return vec4<f32>(color.rgb * quad.light, 1.0);
}

@fragment
fn overlay(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // The colors are premultiplied, so dimming them leaves the coverage alone.
    let color = nearest(position.xy);
    return vec4<f32>(color.rgb * quad.light, color.a);
}
