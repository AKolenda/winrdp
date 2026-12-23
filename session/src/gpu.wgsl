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

struct Placement {
    // Where the picture's top left corner lies on the desktop.
    origin: vec2<i32>,
}

@group(0) @binding(0) var<uniform> placement: Placement;
@group(0) @binding(1) var luma: texture_2d<u32>;
@group(0) @binding(2) var chroma_u: texture_2d<u32>;
@group(0) @binding(3) var chroma_v: texture_2d<u32>;
// U and V in one texture, as the GPU decodes them.
@group(0) @binding(2) var chroma_pair: texture_2d<u32>;

@vertex
fn everywhere(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(unit * 4.0 - 1.0, 0.0, 1.0);
}

// The full-range BT.709 transform of MS-RDPEGFX 3.3.8.3.1, with the integers the engine uses,
// so that a picture looks the same whichever of the two converts it.
fn to_rgb(luma: u32, chroma: vec2<u32>) -> vec4<f32> {
    let y = 256 * i32(luma);
    let uv = vec2<i32>(chroma) - 128;
    let color = vec3<i32>(y + 403 * uv.y, y - 48 * uv.x - 120 * uv.y, y + 475 * uv.x) >> vec3<u32>(8u);
    return vec4<f32>(vec3<f32>(clamp(color, vec3<i32>(0), vec3<i32>(255))) / 255.0, 1.0);
}

@fragment
fn convert(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy) - placement.origin;
    let u = textureLoad(chroma_u, at / 2, 0).r;
    let v = textureLoad(chroma_v, at / 2, 0).r;
    return to_rgb(textureLoad(luma, at, 0).r, vec2<u32>(u, v));
}

@fragment
fn convert_pairs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy) - placement.origin;
    return to_rgb(textureLoad(luma, at, 0).r, textureLoad(chroma_pair, at / 2, 0).rg);
}
