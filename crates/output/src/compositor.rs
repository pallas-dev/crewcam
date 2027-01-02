//! GPU compositor: draws each source's crop into its slot on a transparent
//! BGRA canvas. Sources stay NV12 on the GPU; the pixel shader converts
//! BT.709 limited-range YUV to RGB, enlarges crops with Catmull-Rom bicubic
//! and box-filters shrunk ones so they stay smooth. An optional frame picture
//! is laid over each slot (and the strip for its name) in the same pass,
//! hiding the video outside its border, then names are blended on top.

use crate::labels::{self, Label, LabelStyle, Labels};
use crate::{Faceless, Frame, Layout, Light, Mask, Picture};
use crewcam_decode::{GpuFrame, Nv12, nv12, open_shared, shared_nv12};
use crewcam_layout::{Pose, Rect, Split, mark_left, picture_area, picture_strength};
use thiserror::Error;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, D3D_SRV_DIMENSION_TEXTURE2D, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::{Interface, PCSTR};

#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("셰이더 컴파일 실패: {0}")]
    Shader(String),
    #[error("GPU 리소스: {0}")]
    Resource(String),
}

fn res(e: windows::core::Error) -> CompositorError {
    CompositorError::Resource(e.to_string())
}

const SHADER: &str = r#"
cbuffer Slot : register(b0) {
    float4 dst; // x0, y0, x1, y1 in clip space
    float4 src; // u0, v0, u1, v1
    float4 params; // x: 1 for a circle, yz: video size in pixels, w: 1 for solid black, 2 for the picture
    float4 extra; // x: sharpening, 0 (off) to 1; y: 1 to lay the frame over; z: 1 to mask by it
    float4 video; // x0, y0, x1, y1 of the video within dst, 0 to 1
    float4 cut; // x: 0 none, 1 across the width, 2 the height; y: in the picture, z: in dst
    float4 light; // rgb: colour of the light around it, w: how bright, 0 (off) to 1
    float4 reach; // x: how far the light reaches, in pixels; yz: size of dst in pixels
    float4 style; // of the light: x: which, a bit for each; y: seconds, z: marks go 1 right, -1 left; w: pixels per drawn pixel
};
struct VOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; float2 local : TEXCOORD1; };
VOut vs(uint id : SV_VertexID) {
    float2 t = float2(id & 1, id >> 1);
    VOut o;
    o.pos = float4(lerp(dst.x, dst.z, t.x), lerp(dst.y, dst.w, t.y), 0, 1);
    o.uv = lerp(src.xy, src.zw, t);
    o.local = t;
    return o;
}
Texture2D<float> texY : register(t0);
Texture2D<float2> texUV : register(t1);
Texture2D<float4> texLabel : register(t2);
// Premultiplied, with mipmaps so thin lines survive being shrunk.
Texture2D<float4> texFrame : register(t3);
// Where the video may show under the frame.
Texture2D<float> texMask : register(t4);
// Shown while there is no face; premultiplied like the frame.
Texture2D<float4> texPicture : register(t5);
SamplerState samp : register(s0);
float3 to_rgb(float y, float2 c) {
    y = (y - 16.0 / 255.0) * (255.0 / 219.0);
    c = (c - 128.0 / 255.0) * (255.0 / 224.0);
    return saturate(float3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x));
}
// Catmull-Rom bicubic in nine bilinear taps (the 4x4 kernel folded so the
// middle two taps per axis share one bilinear fetch). Sharper than bilinear
// when a small part of the frame is enlarged to fill a slot.
struct Taps { float2 p0, p12, p3, w0, w12, w3; };
Taps catmull(float2 uv, float2 size) {
    float2 s = uv * size;
    float2 p1 = floor(s - 0.5) + 0.5;
    float2 f = s - p1;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);
    Taps t;
    t.w0 = w0;
    t.w12 = w1 + w2;
    t.w3 = w3;
    t.p0 = (p1 - 1.0) / size;
    t.p12 = (p1 + w2 / t.w12) / size;
    t.p3 = (p1 + 2.0) / size;
    return t;
}
float bicubic_y(float2 uv, float2 size) {
    Taps t = catmull(uv, size);
    float r = 0;
    r += (texY.SampleLevel(samp, float2(t.p0.x, t.p0.y), 0) * t.w0.x
        + texY.SampleLevel(samp, float2(t.p12.x, t.p0.y), 0) * t.w12.x
        + texY.SampleLevel(samp, float2(t.p3.x, t.p0.y), 0) * t.w3.x) * t.w0.y;
    r += (texY.SampleLevel(samp, float2(t.p0.x, t.p12.y), 0) * t.w0.x
        + texY.SampleLevel(samp, float2(t.p12.x, t.p12.y), 0) * t.w12.x
        + texY.SampleLevel(samp, float2(t.p3.x, t.p12.y), 0) * t.w3.x) * t.w12.y;
    r += (texY.SampleLevel(samp, float2(t.p0.x, t.p3.y), 0) * t.w0.x
        + texY.SampleLevel(samp, float2(t.p12.x, t.p3.y), 0) * t.w12.x
        + texY.SampleLevel(samp, float2(t.p3.x, t.p3.y), 0) * t.w3.x) * t.w3.y;
    return r;
}
float2 bicubic_uv(float2 uv, float2 size) {
    Taps t = catmull(uv, size);
    float2 r = 0;
    r += (texUV.SampleLevel(samp, float2(t.p0.x, t.p0.y), 0) * t.w0.x
        + texUV.SampleLevel(samp, float2(t.p12.x, t.p0.y), 0) * t.w12.x
        + texUV.SampleLevel(samp, float2(t.p3.x, t.p0.y), 0) * t.w3.x) * t.w0.y;
    r += (texUV.SampleLevel(samp, float2(t.p0.x, t.p12.y), 0) * t.w0.x
        + texUV.SampleLevel(samp, float2(t.p12.x, t.p12.y), 0) * t.w12.x
        + texUV.SampleLevel(samp, float2(t.p3.x, t.p12.y), 0) * t.w3.x) * t.w12.y;
    r += (texUV.SampleLevel(samp, float2(t.p0.x, t.p3.y), 0) * t.w0.x
        + texUV.SampleLevel(samp, float2(t.p12.x, t.p3.y), 0) * t.w12.x
        + texUV.SampleLevel(samp, float2(t.p3.x, t.p3.y), 0) * t.w3.x) * t.w3.y;
    return r;
}
// Where `t` (in dst) falls in the frame's picture: the parts on either side of
// the cut are stretched separately. `scale` is by how much.
float2 in_picture(float2 t, out float2 scale) {
    scale = 1.0;
    if (cut.x > 0.5) {
        float2 pick = cut.x < 1.5 ? float2(1, 0) : float2(0, 1);
        float at = dot(t, pick);
        float before = cut.y / cut.z, after = (1.0 - cut.y) / (1.0 - cut.z);
        float to = at < cut.z ? at * before : cut.y + (at - cut.z) * after;
        t = lerp(t, to, pick);
        scale = lerp(1.0, at < cut.z ? before : after, pick);
    }
    return t;
}
// ---- Lights. `t` is a place in dst, 0 to 1, or beyond it; `p` the same in
// pixels from its middle.
// In the order of `LightStyle::ALL`.
#define GLOW 0
#define DOUBLE 1
#define BREATHE 2
#define NEON 3
#define CORNERS 4
#define FLOOR 5
#define ORBIT 6
#define RIPPLE 7
#define EQUALIZER 8
#define WAVE 9
#define BUBBLE 10
#define DOT 11
bool has(int s) { return (((uint)style.x >> (uint)s) & 1u) != 0u; }
bool is_round() {
    return params.x > 0.5 && all(abs(video - float4(0, 0, 1, 1)) < 0.01);
}
// How far `p` is outside what is lit, in pixels; negative inside.
float outside(float2 p) {
    float2 h = reach.yz * 0.5;
    if (is_round()) return length(p) - min(h.x, h.y);
    float r = extra.y > 0.5 ? min(h.x, h.y) * 0.16 : 0.0;
    float2 q = abs(p) - h + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
// 1 from `x` = 0 on, 0 below, with a soft step a drawn pixel wide.
float from_zero(float x) { return saturate(x / style.w + 0.5); }
float band(float x, float a, float b) { return from_zero(x - a) * from_zero(b - x); }
// Full at the outline of the slot, gone at the end of the light's reach.
float glow(float2 t) {
    if (extra.y < 0.5) {
        float d = saturate(1.0 - outside((t - 0.5) * reach.yz) / reach.x);
        return d * d;
    }
    // A frame has any shape: how much of the surroundings it takes up.
    float2 size, mask_size = 1.0;
    texFrame.GetDimensions(size.x, size.y);
    if (extra.z > 0.5) texMask.GetDimensions(mask_size.x, mask_size.y);
    const int TAPS = 64;
    // Each tap stands for the pixels around it: take them from the mipmaps.
    float2 spacing = reach.x * 0.12 / reach.yz;
    float lod = log2(max(max(spacing.x * size.x, spacing.y * size.y), 1.0));
    float mask_lod = log2(max(max(spacing.x * mask_size.x, spacing.y * mask_size.y), 1.0));
    float sum = 0;
    [loop] for (int k = 0; k < TAPS; k++) {
        float angle = k * 2.39996;
        float2 o = float2(cos(angle), sin(angle)) * sqrt((k + 0.5) / TAPS);
        float2 scale, p = t + o * reach.x / reach.yz;
        // Gradually over the picture's edge, or the taps would show as steps.
        float2 inside = saturate(min(p, 1.0 - p) * reach.yz / (reach.x * 0.25) + 0.5);
        p = in_picture(saturate(p), scale);
        float solid = texFrame.SampleLevel(samp, p, lod).a;
        float shown = extra.z > 0.5 ? texMask.SampleLevel(samp, p, mask_lod) : 1.0;
        sum += max(solid, shown) * inside.x * inside.y;
    }
    // Half of the surroundings at a straight outline.
    float near = saturate(sum / TAPS * 2.0);
    return near * near * (3.0 - 2.0 * near);
}
float breath() { return 0.35 + 0.65 * (0.5 - 0.5 * cos(style.y * 3.93)); }
// How bright the light running around is at `p`: two heads with tails.
float running(float2 p) {
    float2 q = p / (reach.yz * 0.5);
    float at = atan2(q.y, q.x) / 6.2831853 - style.y * 0.4;
    float a = frac(at), b = frac(at + 0.5);
    float2 tail = pow(float2(a, b), 5.0) * smoothstep(0.0, 0.03, 1.0 - float2(a, b));
    return max(tail.x, tail.y);
}
float lower(float2 p) { return saturate(p.y / (reach.z * 0.5)); }
// The light around the slot, 0 to 1: the brightest of them.
float around(float2 t) {
    float2 p = (t - 0.5) * reach.yz;
    float most = 0.0;
    if (has(RIPPLE)) {
        float x = outside(p) / reach.x, sum = 0;
        for (int k = 0; k < 2; k++) {
            float at = frac(style.y * 0.8 + k * 0.5);
            float off = (x - at) / 0.13;
            sum += exp(-off * off) * (1.0 - at);
        }
        most = saturate(sum) * saturate((1.0 - x) * 4.0);
    }
    if (has(GLOW) || has(DOUBLE) || has(BREATHE) || has(NEON) || has(FLOOR) || has(ORBIT)) {
        float g = glow(t), part = 0.0;
        if (has(GLOW)) part = 1.0;
        if (has(DOUBLE)) part = max(part, 0.4);
        if (has(BREATHE)) part = max(part, breath());
        if (has(FLOOR)) part = max(part, lower(p));
        if (has(ORBIT)) part = max(part, running(p));
        most = max(most, g * part);
        if (has(NEON)) most = max(most, pow(max(g, 0.0), 0.6));
    }
    return most;
}
float box(float2 p, float2 h, float r) {
    float2 q = abs(p) - h + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
void lay(inout float4 under, float3 c, float a) {
    float all_a = a + under.a * (1.0 - a);
    under.rgb = lerp(under.rgb, c, a / max(all_a, 1e-4));
    under.a = all_a;
}
// A small mark in a corner of the video, the `n`th there: two to a row.
// `next` is where the one beside it starts.
void corner_mark(inout float4 o, float2 t, int s, int n, inout float next) {
    float time = style.y;
    float2 h = params.yz * 0.5;
    float2 p = (t - (video.xy + video.zw) * 0.5) * reach.yz;
    float small = min(h.x, h.y);
    // Half its size, and how far it keeps from the edges.
    float r = clamp(small * 0.17, 11.0, 52.0);
    float gap = small * (extra.y > 0.5 ? 0.2 : 0.09);
    float2 half_size = s == BUBBLE ? float2(r * 1.35, r * 0.85) : float2(r, r);
    float2 at = h - half_size - gap;
    if (params.x > 0.5) at = small * 0.57 - float2(half_size.x - r, 0.0);
    int row = n / 2;
    if (n - row * 2 == 0) next = 0.0;
    at -= float2(next, row * r * 2.3);
    next += half_size.x * 2.0 + r * 0.3;
    p -= float2(at.x * style.z, -at.y);
    float3 back = float3(0.06, 0.07, 0.09);
    if (s == EQUALIZER) {
        lay(o, back, 0.78 * from_zero(-box(p, half_size, r * 0.35)));
        for (int k = 0; k < 4; k++) {
            float tall = 0.25 + 0.75 * abs(sin(time * (4.3 + k * 1.37) + k * 1.9));
            float2 q = p - float2((k - 1.5) * r * 0.36, r * 0.55 * (1.0 - tall));
            lay(o, light.rgb, from_zero(-box(q, float2(r * 0.12, r * 0.55 * tall), r * 0.06)));
        }
    } else if (s == WAVE) {
        lay(o, back, 0.78 * from_zero(r - length(p)));
        for (int k = 0; k < 5; k++) {
            float most = 0.62 - 0.17 * abs(k - 2);
            float tall = most * (0.45 + 0.55 * abs(sin(time * 6.0 + k * 1.1)));
            float2 q = p - float2((k - 2) * r * 0.27, 0);
            lay(o, light.rgb, from_zero(-box(q, float2(r * 0.085, r * tall), r * 0.085)));
        }
    } else if (s == BUBBLE) {
        float d = box(p, half_size, half_size.y);
        // The tail, towards the speaker.
        float2 q = p - float2(-style.z * r * 0.62, r * 0.72);
        float tail = max(abs(q.x) * 0.8 + q.y * 0.6 - r * 0.2, -q.y - r * 0.2);
        lay(o, back, 0.78 * from_zero(-min(d, tail)));
        for (int k = 0; k < 3; k++) {
            float up = max(sin(time * 7.0 - k * 0.9), 0.0);
            float2 c = float2((k - 1) * r * 0.66, -up * r * 0.22);
            lay(o, light.rgb, from_zero(r * 0.2 - length(p - c)) * (0.55 + 0.45 * up));
        }
    } else {
        float at_ring = frac(time * 0.9), d = length(p);
        lay(o, light.rgb, 0.55 * (1.0 - at_ring) * from_zero(r * (0.45 + 0.55 * at_ring) - d));
        lay(o, back, 0.6 * from_zero(r * 0.55 - d));
        lay(o, light.rgb, from_zero(r * 0.42 - d));
    }
}
// What the lights draw on the slot itself, over each other: colour and how
// much of it.
float4 upon(float2 t) {
    float2 p = (t - 0.5) * reach.yz;
    float d = -outside(p);
    float wide = max(2.0, reach.x * 0.14);
    float near = saturate(1.0 - d / reach.x);
    float shine = near * near * 0.45;
    float edge = band(d, 0.0, wide);
    float3 c = light.rgb;
    float4 o = 0;
    if (has(FLOOR)) {
        float low = lower(p);
        lay(o, c, max(low * low * (0.55 + 0.15 * sin(style.y * 4.0)), edge * low));
    }
    // A frame lights up itself instead, see `tint`.
    if (extra.y < 0.5) {
        float much = has(GLOW) ? 1.0 : has(BREATHE) ? breath() : 0.0;
        lay(o, c, max(edge, shine) * much);
    }
    if (has(RIPPLE)) lay(o, c, edge);
    if (has(NEON)) {
        float core = band(d, wide * 0.3, wide * 1.3);
        lay(o, lerp(c, 1.0, core * 0.75), max(core, near * near * 0.85));
    }
    if (has(DOUBLE)) {
        lay(o, c, max(band(d, 0.0, wide * 0.65), band(d, wide * 1.9, wide * 2.55)));
    }
    if (has(ORBIT)) {
        float run = running(p);
        lay(o, lerp(c, 1.0, run * run * 0.5), max(band(d, 0.0, wide * 1.3) * max(run, 0.2), shine * run));
    }
    if (has(CORNERS)) {
        float in_by = wide * (1.7 + 0.7 * sin(style.y * 5.0));
        float2 q = abs(p) / (reach.yz * 0.5);
        float2 left = reach.yz * 0.5 - abs(p);
        float arm = min(reach.y, reach.z) * 0.24;
        float corner = is_round()
            ? from_zero((0.42 - abs(q.x - q.y)) * reach.y * 0.5)
            : from_zero(arm - max(left.x, left.y));
        lay(o, c, band(d, in_by, in_by + wide * 1.5) * corner);
    }
    int n = 0;
    float next = 0.0;
    [unroll] for (int s = EQUALIZER; s <= DOT; s++) {
        if (has(s)) {
            corner_mark(o, t, s, n, next);
            n++;
        }
    }
    return o;
}
// How much a frame itself is to light up.
float tint() {
    return has(GLOW) || has(NEON) ? 1.0 : has(BREATHE) ? breath() : 0.0;
}
float4 ps_around(VOut i) : SV_Target {
    float a = light.w * around(i.uv);
    clip(a - 0.003);
    return float4(light.rgb, a);
}
float4 ps_upon(VOut i) : SV_Target {
    float2 t = i.local, scale, at = in_picture(t, scale);
    float2 tx = ddx(t) * scale, ty = ddy(t) * scale;
    // Only where there is something of the slot.
    float there = 1.0;
    if (extra.y > 0.5) {
        float2 v = (t - video.xy) / (video.zw - video.xy);
        float filled = all(v >= 0.0) && all(v <= 1.0) ? 1.0 : 0.0;
        if (extra.z > 0.5) filled = texMask.SampleGrad(samp, at, tx, ty);
        there = max(filled, texFrame.SampleGrad(samp, at, tx, ty).a);
    } else if (is_round()) {
        there = from_zero(-outside((t - 0.5) * reach.yz));
    }
    float4 c = upon(t);
    c.a *= there;
    c.a *= light.w;
    clip(c.a - 0.003);
    return c;
}
float4 ps(VOut i) : SV_Target {
    float w, h;
    texY.GetDimensions(w, h);
    float2 size = float2(w, h);
    // Source texels per output pixel along each axis.
    float2 dx = ddx(i.uv), dy = ddy(i.uv);
    float2 step = float2(length(dx * size), length(dy * size));
    float y;
    float2 chroma;
    if (max(step.x, step.y) <= 1.0) {
        // Enlarging (or 1:1): bicubic.
        y = bicubic_y(i.uv, size);
        chroma = bicubic_uv(i.uv, size * 0.5);
    } else {
        // Shrinking: average an n x n grid over the pixel's footprint, so
        // large crops in small slots do not shimmer.
        int n = (int)clamp(ceil(max(step.x, step.y)), 2.0, 6.0);
        y = 0;
        chroma = 0;
        [loop] for (int a = 0; a < n; a++) {
            [loop] for (int b = 0; b < n; b++) {
                float2 o = (float2(a, b) + 0.5) / n - 0.5;
                float2 p = i.uv + dx * o.x + dy * o.y;
                y += texY.SampleLevel(samp, p, 0);
                chroma += texUV.SampleLevel(samp, p, 0);
            }
        }
        y /= n * n;
        chroma /= n * n;
    }
    if (extra.x > 0.0) {
        // Contrast-adaptive sharpening (after AMD's CAS) on luma, one source
        // texel (or one output pixel when shrinking) out: strong where the
        // picture is flat and soft, gentle on edges that are already crisp,
        // so it does not ring.
        float2 ex = float2(max(1.0, step.x) / size.x, 0);
        float2 ey = float2(0, max(1.0, step.y) / size.y);
        float l = texY.SampleLevel(samp, i.uv - ex, 0);
        float r = texY.SampleLevel(samp, i.uv + ex, 0);
        float u = texY.SampleLevel(samp, i.uv - ey, 0);
        float d = texY.SampleLevel(samp, i.uv + ey, 0);
        float mn = min(y, min(min(l, r), min(u, d)));
        float mx = max(y, max(max(l, r), max(u, d)));
        float amp = sqrt(saturate(min(mn, 1.0 - mx) / max(mx, 1e-4)));
        float k = -amp / lerp(8.0, 5.0, saturate(extra.x));
        y = saturate((y + k * (l + r + u + d)) / (1.0 + 4.0 * k));
    }
    float3 c = to_rgb(y, chroma);
    // Position within the video, 0 to 1.
    float2 v = (i.local - video.xy) / (video.zw - video.xy);
    float alpha = 1.0;
    if (params.x > 0.5) {
        // Anti-aliased circle inscribed in the video.
        float2 p = (v - 0.5) * params.yz;
        alpha = saturate(min(params.y, params.z) * 0.5 - length(p) + 0.5);
    } else if (cut.x < 0.5) {
        // Nothing in the strip for the name. (With a name plate the video
        // runs on under its edge, so no gap shows; the mask ends it there.)
        alpha = all(v >= 0.0) && all(v <= 1.0) ? 1.0 : 0.0;
    }
    if (params.w > 1.5) {
        float4 f = texPicture.SampleGrad(samp, i.uv, dx, dy);
        c = f.rgb / max(f.a, 1e-4);
        alpha *= f.a;
    } else if (params.w > 0.5) {
        c = float3(0, 0, 0);
    }
    bool lit = light.w > 0.002;
    if (extra.y > 0.5) {
        float2 scale, t = in_picture(i.local, scale);
        float2 tx = ddx(i.local) * scale, ty = ddy(i.local) * scale;
        if (extra.z > 0.5) alpha *= texMask.SampleGrad(samp, t, tx, ty);
        // The frame over the video, not cut to the circle: it may reach into
        // the corners.
        float4 f = texFrame.SampleGrad(samp, t, tx, ty);
        // The frame itself lights up, its drawing still showing.
        if (lit) f.rgb += light.rgb * (f.a - f.rgb) * light.w * tint() * 0.25;
        float a = f.a + alpha * (1.0 - f.a);
        c = (f.rgb + c * alpha * (1.0 - f.a)) / max(a, 1e-4);
        alpha = a;
    }
    clip(alpha - 0.001);
    if (lit && alpha < 0.999) {
        // Slots replace what is under them: soft edges keep their light.
        float g = light.w * around(i.local) * (1.0 - alpha);
        if (g > 0.0) c = (c * alpha + light.rgb * g) / (alpha + g);
        alpha += g;
    }
    // Straight (not premultiplied) alpha, as OBS blends by default.
    return float4(c, alpha);
}
float4 ps_label(VOut i) : SV_Target {
    float4 c = texLabel.Sample(samp, i.uv);
    clip(c.a - 0.002);
    // Direct2D drew it premultiplied; blending wants it straight.
    return float4(c.rgb / c.a, c.a * light.w);
}
"#;

fn compile(entry: &str, target: &str) -> Result<ID3DBlob, CompositorError> {
    let entry = std::ffi::CString::new(entry).expect("ascii");
    let target = std::ffi::CString::new(target).expect("ascii");
    let (mut code, mut errors) = (None, None);
    let r = unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr().cast()),
            PCSTR(target.as_ptr().cast()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        let msg = errors
            .map(|b: ID3DBlob| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                ))
                .into_owned()
            })
            .unwrap_or_else(|| e.to_string());
        return Err(CompositorError::Shader(msg));
    }
    code.ok_or_else(|| CompositorError::Shader("빈 결과".into()))
}

fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()) }
}

/// Pixels kept around what is shown of a frame, and steps of texture sizes.
const ROOM: u32 = 16;
const STEP: u32 = 128;

/// What a source's frame shows around the face, NV12 on the GPU, with views
/// on both planes. Only that: whole frames waiting for 16 sources would take
/// gigabytes.
#[derive(Clone)]
pub struct SourceTexture {
    texture: ID3D11Texture2D,
    /// The same texture on the device frames come from, if it is another one.
    opened: Option<(usize, ID3D11Texture2D)>,
    pub y: ID3D11ShaderResourceView,
    pub uv: ID3D11ShaderResourceView,
    pub width: u32,
    pub height: u32,
    /// Size of the frame, and where in it this part starts.
    pub frame: (u32, u32),
    origin: (u32, u32),
}

// SAFETY: D3D11 resources are free-threaded; the context they are used with
// is protected by ID3D11Multithread.
unsafe impl Send for SourceTexture {}

impl SourceTexture {
    /// `width`/`height` are rounded down to even (NV12 requirement). With
    /// `shared`, frames on other devices can be copied in.
    pub fn new(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        shared: bool,
    ) -> Result<Self, CompositorError> {
        let (width, height) = (width.max(2) & !1, height.max(2) & !1);
        let texture = match shared {
            true => shared_nv12(device, width, height),
            false => nv12(device, width, height, 0),
        }
        .map_err(res)?;
        // In D3D11 the view format picks the plane: R8 = luma, R8G8 = chroma.
        let view = |format| -> Result<ID3D11ShaderResourceView, CompositorError> {
            let d = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut v = None;
            unsafe { device.CreateShaderResourceView(&texture, Some(&d), Some(&mut v)) }
                .map_err(res)?;
            v.ok_or_else(|| CompositorError::Resource("SRV".into()))
        };
        Ok(Self {
            y: view(DXGI_FORMAT_R8_UNORM)?,
            uv: view(DXGI_FORMAT_R8G8_UNORM)?,
            texture,
            width,
            height,
            opened: None,
            frame: (width, height),
            origin: (0, 0),
        })
    }

    /// How big a texture to take for what `crop` (normalized) shows of a frame
    /// of `width`×`height`: with room for filters that look around a pixel, and
    /// in steps, so that a slow zoom does not need another one every time.
    pub fn size_for((width, height): (u32, u32), crop: [f32; 4]) -> (u32, u32) {
        let side = |part: f32, all: u32| {
            let all = all.max(2) & !1;
            let need = (part.clamp(0.0, 1.0) * all as f32) as u32 + 2 * ROOM;
            (need.div_ceil(STEP) * STEP).min(all)
        };
        (side(crop[2], width), side(crop[3], height))
    }

    /// Whether what needs `size` fits without wasting much.
    pub fn fits(&self, (width, height): (u32, u32)) -> bool {
        (width..=width + STEP).contains(&self.width)
            && (height..=height + STEP).contains(&self.height)
    }

    /// Chooses the part of a frame of `frame` pixels to hold: around `crop`,
    /// and all of it inside the frame, so that its edges are the frame's.
    fn aim(&mut self, frame: (u32, u32), crop: [f32; 4]) -> bool {
        let frame = (frame.0 & !1, frame.1 & !1);
        if self.width > frame.0 || self.height > frame.1 {
            return false;
        }
        let start = |at: f32, len: f32, part: u32, all: u32| {
            let from = (at + len / 2.0) * all as f32 - part as f32 / 2.0;
            (from.max(0.0) as u32).min(all - part) & !1
        };
        self.frame = frame;
        self.origin = (
            start(crop[0], crop[2], self.width, frame.0),
            start(crop[1], crop[3], self.height, frame.1),
        );
        true
    }

    /// `crop` of the frame, in this part of it.
    pub fn crop(&self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let (fw, fh) = (self.frame.0 as f32, self.frame.1 as f32);
        let (tw, th) = (self.width as f32, self.height as f32);
        [
            (x * fw - self.origin.0 as f32) / tw,
            (y * fh - self.origin.1 as f32) / th,
            w * fw / tw,
            h * fh / th,
        ]
    }

    /// GPU copy of what `crop` shows of a decoded frame (must be called before
    /// the decoder reuses it); false if it failed.
    pub fn copy_from(&mut self, frame: &GpuFrame<'_>, crop: [f32; 4]) -> bool {
        if !self.aim((frame.width, frame.height), crop) {
            return false;
        }
        let from = frame.device.as_raw() as usize;
        let own = unsafe { self.texture.GetDevice() };
        let to = if own.is_ok_and(|d| d.as_raw() as usize == from) {
            &self.texture
        } else {
            if self.opened.as_ref().is_none_or(|(d, _)| *d != from) {
                let Ok(t) = open_shared(frame.device, &self.texture) else {
                    return false;
                };
                self.opened = Some((from, t));
            }
            match &self.opened {
                Some((_, t)) => t,
                None => return false,
            }
        };
        let (left, top) = self.origin;
        let b = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + self.width,
            bottom: top + self.height,
            back: 1,
        };
        unsafe {
            frame.context.CopySubresourceRegion(
                to,
                0,
                0,
                0,
                0,
                frame.texture,
                frame.subresource,
                Some(&b),
            );
            // Another device only sees it once it is on its way. It is shown
            // much later than that.
            if self.opened.is_some() {
                frame.context.Flush();
            }
        }
        true
    }

    /// Upload of what `crop` shows of a CPU frame (software decoding).
    pub fn upload(&mut self, ctx: &ID3D11DeviceContext, src: &Nv12<'_>, crop: [f32; 4]) -> bool {
        if !self.aim((src.width, src.height), crop) {
            return false;
        }
        let (x, y) = (self.origin.0 as usize, self.origin.1 as usize);
        let (w, h) = (self.width as usize, self.height as usize);
        // Tightly packed Y plane followed by the UV plane, as UpdateSubresource
        // expects for planar formats.
        let mut packed = vec![0u8; w * h * 3 / 2];
        for (i, to) in packed.chunks_exact_mut(w).enumerate() {
            let s = match i < h {
                true => (y + i) * src.pitch,
                false => src.uv_offset + (y / 2 + i - h) * src.pitch,
            };
            if let Some(row) = src.data.get(s + x..s + x + w) {
                to.copy_from_slice(row);
            }
        }
        unsafe {
            ctx.UpdateSubresource(&self.texture, 0, None, packed.as_ptr().cast(), w as u32, 0);
        }
        true
    }
}

/// Uploads `rgba` premultiplied, so its mipmaps and filtering don't pick up
/// the colour of see-through pixels.
fn upload_rgba(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    size: (u32, u32),
    rgba: &[u8],
) -> windows::core::Result<ID3D11ShaderResourceView> {
    let premultiplied: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as u32;
            let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            [m(p[0]), m(p[1]), m(p[2]), p[3]]
        })
        .collect();
    upload(
        device,
        ctx,
        size,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        4,
        &premultiplied,
    )
}

fn upload_mask(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    mask: &Mask,
) -> windows::core::Result<ID3D11ShaderResourceView> {
    let size = (mask.width, mask.height);
    upload(device, ctx, size, DXGI_FORMAT_R8_UNORM, 1, &mask.data)
}

/// A texture of `data` (`bytes` per pixel) with its mipmaps filled in.
fn upload(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    (w, h): (u32, u32),
    format: DXGI_FORMAT,
    bytes: u32,
    data: &[u8],
) -> windows::core::Result<ID3D11ShaderResourceView> {
    debug_assert_eq!(data.len(), (w * h * bytes) as usize);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 0,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
    };
    unsafe {
        let mut texture = None;
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.ok_or_else(windows::core::Error::empty)?;
        ctx.UpdateSubresource(&texture, 0, None, data.as_ptr().cast(), w * bytes, 0);
        let mut view = None;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        let view = view.ok_or_else(windows::core::Error::empty)?;
        ctx.GenerateMips(&view);
        Ok(view)
    }
}

/// One slot to draw.
pub struct Draw {
    /// Canvas pixels: the video, what the frame covers (at least the video),
    /// and where the name is aligned.
    pub video: Rect,
    pub frame: Rect,
    pub name: Rect,
    /// Moves all of it.
    pub pose: Pose,
    /// Source crop, normalized: x, y, w, h.
    pub crop: [f32; 4],
    /// Cut the video to the circle inscribed in it.
    pub circle: bool,
    /// Name shown on the slot.
    pub label: Option<String>,
    /// The frame to crop; `None` fills the slot with the layout's picture for
    /// when there is no face, or black.
    pub source: Option<SourceTexture>,
    /// Contrast-adaptive sharpening, 0 (off) to 1.
    pub sharpen: f32,
    /// Brightness of the light around the slot, 0 (off) to 1.
    pub light: f32,
}

/// The part of the canvas that is drawn, and how big.
pub(crate) struct Canvas {
    /// Pixels drawn.
    pub size: (f32, f32),
    /// Where on the canvas it starts.
    pub origin: (f32, f32),
    /// Drawn pixels per canvas pixel.
    pub scale: f32,
}

impl Canvas {
    /// `r` in clip space.
    fn clip(&self, r: Rect) -> [f32; 4] {
        let x = |x: f32| (x - self.origin.0) * self.scale / self.size.0 * 2.0 - 1.0;
        let y = |y: f32| 1.0 - (y - self.origin.1) * self.scale / self.size.1 * 2.0;
        [x(r.x), y(r.y), x(r.right()), y(r.bottom())]
    }
}

/// Which part of a light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Around the slot and under it.
    Around,
    /// On the slot.
    Upon,
}

/// A slot and the light on it.
pub(crate) struct Lit {
    /// Canvas pixels: the video, and what the frame covers.
    pub video: Rect,
    pub frame: Rect,
    pub circle: bool,
    pub split: Option<Split>,
    pub light: Light,
    /// How bright, 0 (off) to 1.
    pub level: f32,
    /// Marks go in the left corner instead of the right one.
    pub left: bool,
    pub secs: f32,
}

impl Lit {
    /// What is drawn of it: without a frame nothing but the video.
    pub fn area(&self, framed: bool) -> Rect {
        if framed { self.frame } else { self.video }
    }

    /// The area, and the constants to draw it, without those of the video.
    fn constants(&self, frame: Option<&FrameViews>, canvas: &Canvas) -> (Rect, SlotConstants) {
        let to = self.area(frame.is_some());
        let on = |yes: bool| if yes { 1.0 } else { 0.0 };
        let (v, l) = (self.video, self.light);
        let [_, red, green, blue] = l.color.to_be_bytes().map(|c| c as f32 / 255.0);
        let c = SlotConstants {
            dst: canvas.clip(to),
            src: [0.0, 0.0, 1.0, 1.0],
            params: [on(self.circle), v.w, v.h, 0.0],
            extra: [
                0.0,
                on(frame.is_some()),
                on(frame.is_some_and(|f| f.mask.is_some())),
                0.0,
            ],
            video: [
                (v.x - to.x) / to.w,
                (v.y - to.y) / to.h,
                (v.right() - to.x) / to.w,
                (v.bottom() - to.y) / to.h,
            ],
            cut: match self.split.filter(|_| frame.is_some()) {
                Some(s) => [if s.vertical { 2.0 } else { 1.0 }, s.from, s.to, 0.0],
                None => [0.0; 4],
            },
            light: [red, green, blue, self.level],
            reach: [light_reach(&to), to.w, to.h, 0.0],
            style: [
                l.styles.bits() as f32,
                self.secs,
                if self.left { -1.0 } else { 1.0 },
                1.0 / canvas.scale,
            ],
        };
        (to, c)
    }
}

/// How far the light around a slot covering `r` reaches, in canvas pixels.
pub(crate) fn light_reach(r: &Rect) -> f32 {
    (r.w.min(r.h) * 0.1).clamp(14.0, 44.0)
}

/// `r` with `by` more on every side.
pub(crate) fn grown(r: Rect, by: f32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + 2.0 * by,
        h: r.h + 2.0 * by,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SlotConstants {
    dst: [f32; 4],
    src: [f32; 4],
    params: [f32; 4],
    extra: [f32; 4],
    video: [f32; 4],
    cut: [f32; 4],
    light: [f32; 4],
    reach: [f32; 4],
    style: [f32; 4],
}

/// A frame as textures: the picture, and its mask if it has one.
#[derive(Clone)]
struct FrameViews {
    picture: ID3D11ShaderResourceView,
    mask: Option<ID3D11ShaderResourceView>,
}

pub(crate) struct Target {
    pub texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    width: u32,
    height: u32,
}

/// The texture in `target`, made anew if it is not `width`×`height`.
pub(crate) fn fit_target<'a>(
    target: &'a mut Option<Target>,
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<&'a Target, CompositorError> {
    if target
        .as_ref()
        .is_none_or(|t| (t.width, t.height) != (width, height))
    {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }.map_err(res)?;
        let texture = texture.ok_or_else(|| CompositorError::Resource("캔버스".into()))?;
        let mut rtv = None;
        unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut rtv)) }.map_err(res)?;
        *target = Some(Target {
            texture,
            rtv: rtv.ok_or_else(|| CompositorError::Resource("RTV".into()))?,
            width,
            height,
        });
    }
    Ok(target.as_ref().expect("target"))
}

pub struct Compositor {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    label_ps: ID3D11PixelShader,
    around_ps: ID3D11PixelShader,
    upon_ps: ID3D11PixelShader,
    /// Alpha blending, for labels over the video.
    blend: ID3D11BlendState,
    /// Keeps the brightest: lights that overlap are of one colour, so this
    /// joins them and leaves the alpha straight.
    brightest: ID3D11BlendState,
    /// `None` when Direct2D/DirectWrite is unavailable: slots go without names.
    labels: Option<Labels>,
    /// The frame last uploaded.
    frame: Option<(Frame, FrameViews)>,
    /// The pictures of the layout as textures.
    pictures: Vec<(Picture, ID3D11ShaderResourceView)>,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
    constants: ID3D11Buffer,
    target: Option<Target>,
}

// SAFETY: see SourceTexture.
unsafe impl Send for Compositor {}

impl Compositor {
    pub fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Result<Self, CompositorError> {
        let vs_code = compile("vs", "vs_4_0")?;
        let ps_code = compile("ps", "ps_4_0")?;
        let label_code = compile("ps_label", "ps_4_0")?;
        let around_code = compile("ps_around", "ps_4_0")?;
        let upon_code = compile("ps_upon", "ps_4_0")?;
        unsafe {
            let (mut vs, mut ps, mut label_ps) = (None, None, None);
            let (mut around_ps, mut upon_ps) = (None, None);
            device
                .CreateVertexShader(blob_bytes(&vs_code), None, Some(&mut vs))
                .map_err(res)?;
            device
                .CreatePixelShader(blob_bytes(&ps_code), None, Some(&mut ps))
                .map_err(res)?;
            device
                .CreatePixelShader(blob_bytes(&label_code), None, Some(&mut label_ps))
                .map_err(res)?;
            device
                .CreatePixelShader(blob_bytes(&around_code), None, Some(&mut around_ps))
                .map_err(res)?;
            device
                .CreatePixelShader(blob_bytes(&upon_code), None, Some(&mut upon_ps))
                .map_err(res)?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device
                .CreateBlendState(&bd, Some(&mut blend))
                .map_err(res)?;
            let target = &mut bd.RenderTarget[0];
            (target.SrcBlend, target.DestBlend) = (D3D11_BLEND_ONE, D3D11_BLEND_ONE);
            target.DestBlendAlpha = D3D11_BLEND_ONE;
            (target.BlendOp, target.BlendOpAlpha) = (D3D11_BLEND_OP_MAX, D3D11_BLEND_OP_MAX);
            let mut brightest = None;
            device
                .CreateBlendState(&bd, Some(&mut brightest))
                .map_err(res)?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device
                .CreateSamplerState(&sd, Some(&mut sampler))
                .map_err(res)?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device
                .CreateRasterizerState(&rd, Some(&mut raster))
                .map_err(res)?;
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<SlotConstants>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut constants = None;
            device
                .CreateBuffer(&bd, None, Some(&mut constants))
                .map_err(res)?;
            let missing = || CompositorError::Resource("생성 실패".into());
            Ok(Self {
                device: device.clone(),
                ctx: ctx.clone(),
                vs: vs.ok_or_else(missing)?,
                ps: ps.ok_or_else(missing)?,
                label_ps: label_ps.ok_or_else(missing)?,
                around_ps: around_ps.ok_or_else(missing)?,
                upon_ps: upon_ps.ok_or_else(missing)?,
                blend: blend.ok_or_else(missing)?,
                brightest: brightest.ok_or_else(missing)?,
                labels: Labels::new().ok(),
                frame: None,
                pictures: Vec::new(),
                sampler: sampler.ok_or_else(missing)?,
                raster: raster.ok_or_else(missing)?,
                constants: constants.ok_or_else(missing)?,
                target: None,
            })
        }
    }

    /// `frame` as textures, uploaded once.
    fn frame_views(&mut self, frame: Option<&Frame>) -> Option<FrameViews> {
        let Some(frame) = frame else {
            self.frame = None;
            return None;
        };
        if let Some((f, views)) = &self.frame
            && f == frame
        {
            return Some(views.clone());
        }
        self.frame = None;
        let size = (frame.width(), frame.height());
        let mask = |m| upload_mask(&self.device, &self.ctx, m);
        let views = upload_rgba(&self.device, &self.ctx, size, frame.rgba()).and_then(|picture| {
            Ok(FrameViews {
                picture,
                mask: frame.mask().map(mask).transpose()?,
            })
        });
        match views {
            Ok(views) => {
                self.frame = Some((frame.clone(), views.clone()));
                Some(views)
            }
            Err(e) => {
                eprintln!("crewcam: frame texture: {e}");
                None
            }
        }
    }

    /// `picture` as a texture, uploaded once.
    fn picture_view(&mut self, picture: &Picture) -> Option<ID3D11ShaderResourceView> {
        if let Some((_, view)) = self.pictures.iter().find(|(p, _)| p == picture) {
            return Some(view.clone());
        }
        let size = (picture.width(), picture.height());
        match upload_rgba(&self.device, &self.ctx, size, picture.rgba()) {
            Ok(view) => {
                self.pictures.push((picture.clone(), view.clone()));
                Some(view)
            }
            Err(e) => {
                eprintln!("crewcam: picture texture: {e}");
                None
            }
        }
    }

    /// Draws `draws` on a cleared, transparent `width`×`height` canvas, with
    /// `layout`'s frame over every slot and names in its style, and returns
    /// the canvas texture. Later ones go over earlier ones. `secs` moves the
    /// lights.
    pub fn render(
        &mut self,
        width: u32,
        height: u32,
        draws: &[Draw],
        layout: &Layout,
        secs: f32,
    ) -> Result<ID3D11Texture2D, CompositorError> {
        let frame = self.frame_views(layout.frame.as_ref());
        let faceless = match &layout.faceless {
            Faceless::Picture(p) => Some(p),
            _ => None,
        };
        self.pictures
            .retain(|(p, _)| faceless == Some(p) || layout.effects.contains(p));
        let faceless = faceless.and_then(|p| self.picture_view(p));
        let effects: Vec<_> = layout
            .effects
            .iter()
            .filter_map(|p| self.picture_view(p))
            .collect();
        // Without the picture, black.
        let filler = if faceless.is_some() { 2.0 } else { 1.0 };
        let (texture, rtv) = {
            let t = fit_target(&mut self.target, &self.device, width, height)?;
            (t.texture.clone(), t.rtv.clone())
        };
        // Names first: drawing them uses the device too.
        let names: Vec<Option<(Rect, ID3D11ShaderResourceView)>> = draws
            .iter()
            .map(|d| {
                let text = d.label.as_deref().filter(|t| !t.trim().is_empty())?;
                let labels = self.labels.as_mut()?;
                let l = labels.get(
                    &self.device,
                    text,
                    &layout.label,
                    layout.label.room(&d.name),
                )?;
                let (w, h) = (l.width as f32, l.height as f32);
                let [x, y] = labels::place(d.name, layout.align, (w, h, l.pad));
                let at = d.pose.apply(Rect { x, y, w, h });
                // Names at the canvas edge stay on the canvas.
                let x = at.x.min(width as f32 - at.w).max(0.0);
                let y = at.y.min(height as f32 - at.h).max(0.0);
                Some((Rect { x, y, ..at }, l.view))
            })
            .collect();
        if let Some(labels) = self.labels.as_mut() {
            labels.end_frame();
        }

        let canvas = Canvas {
            size: (width as f32, height as f32),
            origin: (0.0, 0.0),
            scale: 1.0,
        };
        self.begin(&rtv, (width, height), frame.as_ref(), faceless);
        let slots: Vec<(Rect, SlotConstants)> = draws
            .iter()
            .map(|d| {
                let (video, frame_area) = (d.pose.apply(d.video), d.pose.apply(d.frame));
                let lit = Lit {
                    video,
                    frame: frame_area,
                    circle: d.circle,
                    split: layout.split,
                    light: layout.light.unwrap_or_default(),
                    level: layout.light.map_or(0.0, |_| d.light),
                    left: mark_left(layout.align, &d.video, &d.name),
                    secs,
                };
                let (to, mut c) = lit.constants(frame.as_ref(), &canvas);
                let [cx, cy, cw, ch] = d.crop;
                // The crop fills the video; carry it on to the edges of `to`.
                let v = c.video;
                let (sx, sy) = (cw / (v[2] - v[0]), ch / (v[3] - v[1]));
                let (u, v) = (cx - v[0] * sx, cy - v[1] * sy);
                c.src = [u, v, u + sx, v + sy];
                c.params[3] = if d.source.is_some() { 0.0 } else { filler };
                c.extra[0] = d.sharpen;
                (to, c)
            })
            .collect();

        // Lights first, under every slot.
        for (to, c) in slots.iter().filter(|(_, c)| c.light[3] > 0.0) {
            self.draw_around(*to, *c, &canvas);
        }
        let ctx = &self.ctx;
        for ((d, (to, c)), name) in draws.iter().zip(&slots).zip(&names) {
            unsafe {
                ctx.OMSetBlendState(None, None, 0xffff_ffff);
                ctx.PSSetShader(&self.ps, None);
                let planes = match &d.source {
                    Some(s) => [Some(s.y.clone()), Some(s.uv.clone())],
                    None => [None, None],
                };
                ctx.PSSetShaderResources(0, Some(&planes));
                if self.set_constants(*c) {
                    ctx.Draw(4, 0);
                }
                ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
                if c.light[3] > 0.0 {
                    // `dst` and the rest are the slot's already.
                    ctx.PSSetShader(&self.upon_ps, None);
                    ctx.Draw(4, 0);
                }
                // The user's effects, then its name on top.
                if d.light > 0.0 {
                    let strength = picture_strength(d.light, secs);
                    for view in &effects {
                        self.draw_picture(canvas.clip(picture_area(to)), view, strength);
                    }
                }
                if let Some((at, view)) = name {
                    self.draw_picture(canvas.clip(*at), view, 1.0);
                }
            }
        }
        self.end();
        Ok(texture)
    }

    /// `text` in `style` on its own, see [`Labels::get`].
    pub(crate) fn label(
        &mut self,
        text: &str,
        style: &LabelStyle,
        max_width: f32,
    ) -> Option<Label> {
        let labels = self.labels.as_mut()?;
        let label = labels.get(&self.device, text, style, max_width);
        // Whoever asks keeps the picture.
        labels.end_frame();
        label
    }

    /// Draws one layer of a light on its own onto `target`, which shows
    /// `canvas`.
    pub(crate) fn draw_light(
        &mut self,
        target: &Target,
        lit: &Lit,
        frame: Option<&Frame>,
        canvas: &Canvas,
        layer: Layer,
    ) {
        let frame = self.frame_views(frame);
        self.begin(
            &target.rtv,
            (target.width, target.height),
            frame.as_ref(),
            None,
        );
        let (to, c) = lit.constants(frame.as_ref(), canvas);
        match layer {
            Layer::Around => self.draw_around(to, c, canvas),
            Layer::Upon => unsafe {
                self.ctx.PSSetShader(&self.upon_ps, None);
                if self.set_constants(c) {
                    self.ctx.Draw(4, 0);
                }
            },
        }
        self.end();
    }

    /// Blends the whole of `view` over `dst` (clip space), this much of it.
    fn draw_picture(&self, dst: [f32; 4], view: &ID3D11ShaderResourceView, strength: f32) {
        let c = SlotConstants {
            dst,
            src: [0.0, 0.0, 1.0, 1.0],
            light: [0.0, 0.0, 0.0, strength],
            ..SlotConstants::default()
        };
        if self.set_constants(c) {
            unsafe {
                self.ctx.PSSetShader(&self.label_ps, None);
                self.ctx
                    .PSSetShaderResources(2, Some(&[Some(view.clone())]));
                self.ctx.Draw(4, 0);
            }
        }
    }

    /// The part of a light that is around the slot `to`.
    fn draw_around(&self, to: Rect, c: SlotConstants, canvas: &Canvas) {
        let r = c.reach[0];
        let (u, v) = (r / to.w, r / to.h);
        let around = SlotConstants {
            dst: canvas.clip(grown(to, r)),
            src: [-u, -v, 1.0 + u, 1.0 + v],
            ..c
        };
        unsafe {
            self.ctx.OMSetBlendState(&self.brightest, None, 0xffff_ffff);
            self.ctx.PSSetShader(&self.around_ps, None);
            if self.set_constants(around) {
                self.ctx.Draw(4, 0);
            }
        }
    }

    /// Clears `rtv` and sets up what every draw needs.
    fn begin(
        &self,
        rtv: &ID3D11RenderTargetView,
        (width, height): (u32, u32),
        frame: Option<&FrameViews>,
        faceless: Option<ID3D11ShaderResourceView>,
    ) {
        let ctx = &self.ctx;
        let (picture, mask) = match frame {
            Some(f) => (Some(f.picture.clone()), f.mask.clone()),
            None => (None, None),
        };
        unsafe {
            ctx.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0]);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.OMSetBlendState(None, None, 0xffff_ffff);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.RSSetState(&self.raster);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            ctx.PSSetShaderResources(3, Some(&[picture, mask, faceless]));
        }
    }

    /// Unbinds everything, so that it can be written again without hazards.
    fn end(&self) {
        unsafe {
            self.ctx.PSSetShaderResources(0, Some(&[const { None }; 6]));
            self.ctx.OMSetBlendState(None, None, 0xffff_ffff);
            self.ctx.OMSetRenderTargets(None, None);
        }
    }

    /// Fills the constant buffer; false if it could not be mapped.
    fn set_constants(&self, c: SlotConstants) -> bool {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            if self
                .ctx
                .Map(
                    &self.constants,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                )
                .is_err()
            {
                return false;
            }
            std::ptr::write(mapped.pData.cast::<SlotConstants>(), c);
            self.ctx.Unmap(&self.constants, 0);
        }
        true
    }
}
