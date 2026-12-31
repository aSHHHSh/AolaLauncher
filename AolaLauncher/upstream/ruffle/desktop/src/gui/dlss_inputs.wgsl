// Experimental inputs for a flattened 2D movie. Matching cannot recover layer
// identities, disocclusions, animation cuts or motion inside blended sprites.
// Both source textures contain complete, unjittered, premultiplied RGBA frames.
struct Params {
    jitter_reset: vec4f,
    input_size: vec2f, // Size of the three low-resolution render targets.
    padding: vec2f,
}

@group(0) @binding(0) var current: texture_2d<f32>;
@group(0) @binding(1) var previous: texture_2d<f32>;
@group(0) @binding(2) var linear_clamp: sampler;
@group(0) @binding(3) var<uniform> params: Params;

struct Inputs {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
    @location(2) depth: f32,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
}

fn difference(a: vec4f, b: vec4f) -> f32 {
    let d = abs(a - b);
    return max(max(d.x, d.y), max(d.z, d.w));
}

fn match_motion(uv: vec2f, step_uv: vec2f, center: vec4f) -> vec2f {
    // Fetch both frames at the same subpixel phase. Do not subtract the
    // previous frame's jitter again. Static pixels take just one extra tap.
    let stationary = difference(center, textureSampleLevel(previous, linear_clamp, uv, 0.0));
    let dx = vec2f(step_uv.x, 0.0);
    let dy = vec2f(0.0, step_uv.y);
    if (stationary < 0.012 || any(uv < step_uv) || any(uv > vec2f(1.0) - step_uv)) {
        return vec2f(0.0);
    }

    let left = textureSampleLevel(current, linear_clamp, uv - dx, 0.0);
    let right = textureSampleLevel(current, linear_clamp, uv + dx, 0.0);
    let up = textureSampleLevel(current, linear_clamp, uv - dy, 0.0);
    let down = textureSampleLevel(current, linear_clamp, uv + dy, 0.0);
    let contrast = max(max(difference(left, center), difference(right, center)),
                       max(difference(up, center), difference(down, center)));
    if (contrast < 0.025) {
        return vec2f(0.0);
    }

    // A bounded search in input pixels. Reject bad center matches before
    // comparing a five-tap cross. Repeated patterns must have a clear winner.
    var best = 10.0;
    var second = 10.0;
    var motion = vec2f(0.0);
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let offset = vec2f(f32(x), f32(y));
            let q = uv + offset * step_uv;
            if (any(q < step_uv) || any(q > vec2f(1.0) - step_uv)) {
                continue;
            }
            let mid = difference(center, textureSampleLevel(previous, linear_clamp, q, 0.0));
            if (mid > 0.12 || 2.0 * mid >= second) {
                continue;
            }
            let score = 2.0 * mid
                + difference(left, textureSampleLevel(previous, linear_clamp, q - dx, 0.0))
                + difference(right, textureSampleLevel(previous, linear_clamp, q + dx, 0.0))
                + difference(up, textureSampleLevel(previous, linear_clamp, q - dy, 0.0))
                + difference(down, textureSampleLevel(previous, linear_clamp, q + dy, 0.0));
            if (score < best) {
                second = best;
                best = score;
                motion = offset;
            } else {
                second = min(second, score);
            }
        }
    }
    if (best > 0.36 || best + 0.025 >= 0.85 * second || best >= 1.5 * stationary) {
        return vec2f(0.0);
    }
    // Pixel coordinates have a top-left origin. Previous position = current + motion.
    return motion;
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> Inputs {
    let step_uv = vec2f(1.0) / params.input_size;
    // A positive viewport translation moves geometry right/down, so the
    // corresponding lookup in the unshifted source moves left/up.
    let uv = (pos.xy - params.jitter_reset.xy) * step_uv;
    let color = textureSampleLevel(current, linear_clamp, uv, 0.0);
    // One orthographic plane. Alpha identifies uncovered background only.
    let covered = color.a > 0.0;
    var motion = vec2f(0.0);
    if (covered && params.jitter_reset.z < 0.5) {
        motion = match_motion(uv, step_uv, color);
    }
    return Inputs(color, motion, select(1.0, 0.5, covered));
}
