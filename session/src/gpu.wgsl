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

// The pixel `sample_pointer` in damage.rs picks, so a click lands on what is shown.
fn sample_axis(value: u32, remote: u32, pixels: u32) -> u32 {
    if 1u < pixels && pixels < remote {
        let span = pixels - 1u;
        return (value * (remote - 1u) + span / 2u) / span;
    }
    return value * remote / pixels;
}

fn nearest(position: vec2<f32>) -> vec4<f32> {
    let size = textureDimensions(picture);
    let area = vec2<u32>(quad.area.zw);
    let at = min(vec2<u32>(position - quad.area.xy), area - 1u);
    let column = sample_axis(at.x, size.x, area.x);
    let row = sample_axis(at.y, size.y, area.y);
    return textureLoad(picture, vec2<u32>(column, row), 0);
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
