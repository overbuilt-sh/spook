// Draws one box for each instance. The formulas are those of software.rs.

struct Box {
    // The pixels that it can have an effect on.
    @location(0) area: vec4f,
    // The box itself, as x, y, width and height.
    @location(1) shape: vec4f,
    // What these are depends on the kind.
    @location(2) sizes: vec4f,
    @location(3) color: vec4f,
    @location(4) line: vec4f,
    // The size of the window, and the kind.
    @location(5) rest: vec4f,
}

struct Corner {
    @builtin(position) at: vec4f,
    @location(0) @interpolate(flat) shape: vec4f,
    @location(1) @interpolate(flat) sizes: vec4f,
    @location(2) @interpolate(flat) color: vec4f,
    @location(3) @interpolate(flat) line: vec4f,
    @location(4) @interpolate(flat) kind: u32,
}

@group(0) @binding(0) var picture: texture_2d<f32>;

@vertex
fn corner(@builtin(vertex_index) index: u32, box: Box) -> Corner {
    let side = vec2f(f32(index & 1u), f32(index >> 1u));
    let at = (box.area.xy + side * box.area.zw) / box.rest.xy;
    let place = vec4f(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
    return Corner(place, box.shape, box.sizes, box.color, box.line, u32(box.rest.z));
}

// How far a point is outside a rounded box; negative inside.
fn distance_to(at: vec2f, shape: vec4f, radius: f32) -> f32 {
    let half = shape.zw / 2.0;
    let out = abs(at - shape.xy - half) - half + radius;
    return length(max(out, vec2f(0.0))) + min(max(out.x, out.y), 0.0) - radius;
}

// How much of a pixel round corners leave. `radii` are for the top and bottom.
fn left_by_corners(at: vec2f, size: vec2f, radii: vec2f) -> f32 {
    let below = size.y - at.y;
    var radius = 0.0;
    if at.y < radii.x {
        radius = radii.x;
    } else if below < radii.y {
        radius = radii.y;
    }
    let side = min(at.x, size.x - at.x);
    if radius == 0.0 || side >= radius {
        return 1.0;
    }
    let out = length(vec2f(radius - side, radius - min(at.y, below))) - radius;
    return clamp(0.5 - out, 0.0, 1.0);
}

@fragment
fn color(box: Corner) -> @location(0) vec4f {
    let at = box.at.xy;
    switch box.kind {
        case 0u: {
            let inside = at - box.shape.xy;
            let texel = textureLoad(picture, vec2i(floor(inside)), 0);
            return vec4f(texel.rgb, 1.0) * left_by_corners(inside, box.shape.zw, box.sizes.xy);
        }
        case 1u: {
            return box.color;
        }
        case 2u: {
            let out = distance_to(at, box.shape, box.sizes.x);
            let inside = clamp(0.5 - (out + box.sizes.y), 0.0, 1.0);
            return mix(box.line, box.color, inside) * clamp(0.5 - out, 0.0, 1.0);
        }
        default: {
            let radius = box.sizes.x;
            let reach = box.sizes.y;
            let away = distance_to(at - vec2f(0.0, reach * 0.15), box.shape, radius);
            let cover = clamp(distance_to(at, box.shape, radius) + 0.5, 0.0, 1.0);
            let fade = max(1.0 - max(away, 0.0) / reach, 0.0);
            return vec4f(0.0, 0.0, 0.0, box.sizes.z * fade * fade * cover);
        }
    }
}
