// FidelityFX Super Resolution Sample
//
// Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files(the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and / or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions :
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.
// WGSL adaptation of FsrEasuF in GPUOpen-Effects/FidelityFX-FSR (ffx_fsr1.h).
// The movie occupies the entire input texture. Both textures contain perceptual
// RGBA8 values. RCAS and the surface transfer function run in aola-blit.wgsl.

@group(0) @binding(0) var movie: texture_2d<f32>;

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn fullscreen(@builtin(vertex_index) index: u32) -> Vertex {
    // The intermediate has no menu strip. Pixel centers map to
    // (outputPixel + 0.5) * sourceSize / destinationSize - 0.5.
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), uv);
}

fn fetch(p: vec2<i32>, last: vec2<i32>) -> vec4<f32> {
    return textureLoad(movie, clamp(p, vec2<i32>(0), last), 0);
}

fn luma(c: vec4<f32>) -> f32 {
    return dot(c.rgb, vec3<f32>(0.5, 1.0, 0.5));
}

// xy = local gradient, z = squared directional agreement in the two axes.
fn edge(up: f32, left: f32, mid: f32, right: f32, down: f32) -> vec3<f32> {
    let lo = vec2<f32>(left, up);
    let hi = vec2<f32>(right, down);
    let delta = hi - lo;
    let peak = max(abs(hi - mid), abs(lo - mid));
    let agreement = min(abs(delta) / max(peak, vec2<f32>(1e-6)), vec2<f32>(1.0));
    return vec3<f32>(delta, dot(agreement, agreement));
}

struct Kernel {
    offset: vec2<f32>,
    axis: vec2<f32>,
    scale: vec2<f32>,
    lobe: f32,
    cutoff: f32,
}

// Accumulate RGB and the signed weight together. The polynomial approximates
// the Lanczos window with a negative lobe that narrows at coherent edges.
fn tap(k: Kernel, pos: vec2<f32>, c: vec4<f32>) -> vec4<f32> {
    let d = pos - k.offset;
    let v = vec2<f32>(dot(d, k.axis), dot(d, vec2<f32>(-k.axis.y, k.axis.x))) * k.scale;
    let r2 = min(dot(v, v), k.cutoff);
    let a = k.lobe * r2 - 1.0;
    let b = 0.4 * r2 - 1.0;
    let weight = (1.5625 * b * b - 0.5625) * a * a;
    return vec4<f32>(c.rgb, 1.0) * weight;
}

@fragment
fn easu(in: Vertex) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(movie, 0));
    let last = dims - vec2<i32>(1);
    let p = in.uv * vec2<f32>(dims) - 0.5;
    let base = vec2<i32>(floor(p));
    let q = fract(p);

    //     b c
    //   e f g h
    //   i j k l
    //     n o
    let b = fetch(base + vec2<i32>( 0, -1), last);
    let c = fetch(base + vec2<i32>( 1, -1), last);
    let e = fetch(base + vec2<i32>(-1,  0), last);
    let f = fetch(base, last);
    let g = fetch(base + vec2<i32>( 1,  0), last);
    let h = fetch(base + vec2<i32>( 2,  0), last);
    let i = fetch(base + vec2<i32>(-1,  1), last);
    let j = fetch(base + vec2<i32>( 0,  1), last);
    let k = fetch(base + vec2<i32>( 1,  1), last);
    let l = fetch(base + vec2<i32>( 2,  1), last);
    let n = fetch(base + vec2<i32>( 0,  2), last);
    let o = fetch(base + vec2<i32>( 1,  2), last);

    let top = mix(edge(luma(b), luma(e), luma(f), luma(g), luma(j)),
                  edge(luma(c), luma(f), luma(g), luma(h), luma(k)), q.x);
    let bottom = mix(edge(luma(f), luma(i), luma(j), luma(k), luma(n)),
                     edge(luma(g), luma(j), luma(k), luma(l), luma(o)), q.x);
    let field = mix(top, bottom, q.y);
    let mag2 = dot(field.xy, field.xy);
    let axis = select(vec2<f32>(1.0, 0.0), field.xy * inverseSqrt(max(mag2, 1e-8)),
                      mag2 >= 1.0 / 32768.0);
    let strength = 0.25 * field.z * field.z;
    let stretch = 1.0 / max(abs(axis.x), abs(axis.y));
    let scale = vec2<f32>(mix(1.0, stretch, strength), 1.0 - 0.5 * strength);
    let lobe = mix(0.5, 0.21, strength);
    let filter_params = Kernel(q, axis, scale, lobe, 1.0 / lobe);
    let sum =
        tap(filter_params, vec2<f32>(0.0, -1.0), b) +
        tap(filter_params, vec2<f32>(1.0, -1.0), c) +
        tap(filter_params, vec2<f32>(-1.0, 0.0), e) +
        tap(filter_params, vec2<f32>(0.0, 0.0), f) +
        tap(filter_params, vec2<f32>(1.0, 0.0), g) +
        tap(filter_params, vec2<f32>(2.0, 0.0), h) +
        tap(filter_params, vec2<f32>(-1.0, 1.0), i) +
        tap(filter_params, vec2<f32>(0.0, 1.0), j) +
        tap(filter_params, vec2<f32>(1.0, 1.0), k) +
        tap(filter_params, vec2<f32>(2.0, 1.0), l) +
        tap(filter_params, vec2<f32>(0.0, 2.0), n) +
        tap(filter_params, vec2<f32>(1.0, 2.0), o);
    // Suppress ringing outside the central 2x2 neighborhood. Flash uses
    // premultiplied alpha, so interpolate coverage separately.
    let lo = min(min(f.rgb, g.rgb), min(j.rgb, k.rgb));
    let hi = max(max(f.rgb, g.rgb), max(j.rgb, k.rgb));
    let rgb = clamp(sum.rgb / max(sum.w, 1e-6), lo, hi);
    let alpha = mix(mix(f.a, g.a, q.x), mix(j.a, k.a, q.x), q.y);
    return vec4<f32>(min(rgb, vec3<f32>(alpha)), alpha);
}
