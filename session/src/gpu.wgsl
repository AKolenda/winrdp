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
    // The component of `chroma_v` and `more_v` that holds V: the second when they hold U as well.
    v: u32,
    // 1 or 2 for the two ways an AVC444 picture's second view holds its samples.
    arrangement: u32,
    // Where V starts in the luma rows of the second layout.
    half_width: i32,
}

@group(0) @binding(0) var<uniform> placement: Placement;
@group(0) @binding(1) var luma: texture_2d<u32>;
@group(0) @binding(2) var chroma_u: texture_2d<u32>;
@group(0) @binding(3) var chroma_v: texture_2d<u32>;
// The second view of an AVC444 picture.
@group(0) @binding(4) var more_luma: texture_2d<u32>;
@group(0) @binding(5) var more_u: texture_2d<u32>;
@group(0) @binding(6) var more_v: texture_2d<u32>;

@vertex
fn everywhere(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let unit = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(unit * 4.0 - 1.0, 0.0, 1.0);
}

// The full-range BT.709 transform of MS-RDPEGFX 3.3.8.3.1, with the integers the engine uses,
// so that a picture looks the same whichever of the two converts it.
fn to_rgb(luma: u32, chroma: vec2<i32>) -> vec4<f32> {
    let y = 256 * i32(luma);
    let uv = chroma - 128;
    let color = vec3<i32>(y + 403 * uv.y, y - 48 * uv.x - 120 * uv.y, y + 475 * uv.x) >> vec3<u32>(8u);
    return vec4<f32>(vec3<f32>(clamp(color, vec3<i32>(0), vec3<i32>(255))) / 255.0, 1.0);
}

fn main_chroma(at: vec2<i32>) -> vec2<i32> {
    let u = textureLoad(chroma_u, at / 2, 0).r;
    let v = textureLoad(chroma_v, at / 2, 0)[placement.v];
    return vec2<i32>(i32(u), i32(v));
}

@fragment
fn convert(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy) - placement.origin;
    return to_rgb(textureLoad(luma, at, 0).r, main_chroma(at));
}

fn more_luma_at(x: i32, y: i32) -> i32 {
    return i32(textureLoad(more_luma, vec2<i32>(x, y), 0).r);
}

fn more_chroma_at(x: i32, y: i32) -> vec2<i32> {
    let u = textureLoad(more_u, vec2<i32>(x, y), 0).r;
    let v = textureLoad(more_v, vec2<i32>(x, y), 0)[placement.v];
    return vec2<i32>(i32(u), i32(v));
}

// The U and V samples of a pixel, before filtering. The engine's avc444.rs explains the layouts.
fn combined_chroma(at: vec2<i32>) -> vec2<i32> {
    let odd = (at & vec2<i32>(1)) == vec2<i32>(1);
    if placement.arrangement == 1u {
        if odd.y {
            let row = at.y - at.y % 16 + at.y % 16 / 2;
            return vec2<i32>(more_luma_at(at.x, row), more_luma_at(at.x, row + 8));
        }
        if odd.x {
            return more_chroma_at(at.x / 2, at.y / 2);
        }
        return main_chroma(at);
    }
    if odd.x {
        return vec2<i32>(more_luma_at(at.x / 2, at.y), more_luma_at(placement.half_width + at.x / 2, at.y));
    }
    if odd.y {
        let left = more_chroma_at(at.x / 4, at.y / 2);
        let right = more_chroma_at(placement.half_width / 2 + at.x / 4, at.y / 2);
        if (at.x & 2) == 0 {
            return vec2<i32>(left.x, right.x);
        }
        return vec2<i32>(left.y, right.y);
    }
    return main_chroma(at);
}

@fragment
fn convert_views(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy) - placement.origin;
    var chroma = combined_chroma(at);
    if (at.x & 1) == 0 && (at.y & 1) == 0 {
        // This sample is the average of its block. The other three tell what it was.
        let others = combined_chroma(at + vec2<i32>(1, 0))
            + combined_chroma(at + vec2<i32>(0, 1))
            + combined_chroma(at + vec2<i32>(1, 1));
        let reversed = clamp(4 * chroma - others, vec2<i32>(0), vec2<i32>(255));
        // A small change is quantization noise.
        chroma = select(reversed, chroma, abs(reversed - chroma) < vec2<i32>(30));
    }
    return to_rgb(textureLoad(luma, at, 0).r, chroma);
}
