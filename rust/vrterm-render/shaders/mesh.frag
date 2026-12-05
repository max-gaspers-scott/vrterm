#version 450
// VR composite fragment: one terminal sample per color channel at that channel's UV
// (lens distortion + chromatic aberration precomputed per mesh vertex), monitor edge
// antialiased from the UV derivatives, lens field-of-view mask, optional calibration
// pattern. All control flow is uniform (push constants), so implicit derivatives / LOD
// are well defined everywhere.

layout(set = 0, binding = 0) uniform sampler2D u_term;

layout(push_constant) uniform Push {
    vec4 m0;
    vec4 m1;
    vec4 term; // x: LOD bias, y: calibration pattern on, z/w: red/blue tan scale
    vec4 tex;  // xy: terminal texture size, z: filter (0 sampler, 1 trilinear, 2 Catmull-Rom), w: encode sRGB
    vec4 bg;
} pc;

layout(location = 0) in vec2 v_uv_r;
layout(location = 1) in vec2 v_uv_g;
layout(location = 2) in vec2 v_uv_b;
layout(location = 3) in vec2 v_tan;
layout(location = 4) in float v_mask;

layout(location = 0) out vec4 o_color;

vec3 linear_to_srgb(vec3 c) {
    bvec3 lo = lessThanEqual(c, vec3(0.0031308));
    return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, lo);
}

// Catmull-Rom bicubic from 5 bilinear taps (the 4 corner taps of the 9-tap version are
// dropped and the weights renormalized; their weights are tiny).
vec3 catmull_rom(vec2 uv) {
    vec2 size = pc.tex.xy;
    vec2 p = uv * size;
    vec2 t1 = floor(p - 0.5) + 0.5;
    vec2 f = p - t1;
    vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    vec2 w3 = f * f * (-0.5 + 0.5 * f);
    vec2 w12 = w1 + w2;
    vec2 t12 = (t1 + w2 / w12) / size;
    vec2 t0 = (t1 - 1.0) / size;
    vec2 t3 = (t1 + 2.0) / size;
    vec3 c = textureLod(u_term, vec2(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y)
           + textureLod(u_term, vec2(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y)
           + textureLod(u_term, t12, 0.0).rgb * (w12.x * w12.y)
           + textureLod(u_term, vec2(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y)
           + textureLod(u_term, vec2(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    float wsum = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(c / wsum, vec3(0.0));
}

// 1 inside the monitor, 0 outside, ~1 px antialiased edge.
float monitor_edge(vec2 uv) {
    vec2 d = min(uv, 1.0 - uv);
    vec2 w = max(fwidth(uv), vec2(1e-7));
    return clamp(min(d.x / w.x, d.y / w.y) + 0.5, 0.0, 1.0);
}

// Calibration grid in eye tan-angle space (straight lines as seen through a correctly
// modelled lens): thin lines every 0.2 tan (~11 deg), bright crosshair through the lens
// center.
float grid(vec2 t) {
    vec2 x = t * 5.0;
    vec2 fw = max(fwidth(x), vec2(1e-6));
    vec2 l = 1.0 - smoothstep(0.5 * fw, 1.5 * fw, abs(x - round(x)));
    float g = 0.7 * max(l.x, l.y);
    vec2 a = 1.0 - smoothstep(1.0 * fw, 2.0 * fw, abs(x));
    // Crosshair arms only within +-0.3 tan of the center, ticks elsewhere stay thin.
    float near = 1.0 - smoothstep(0.25, 0.3, max(abs(t.x), abs(t.y)));
    return max(g, max(a.x, a.y) * mix(0.6, 1.0, near));
}

void main() {
    vec3 c;
    if (pc.tex.z > 1.5) {
        c = vec3(catmull_rom(v_uv_r).r, catmull_rom(v_uv_g).g, catmull_rom(v_uv_b).b);
    } else {
        float bias = pc.tex.z > 0.5 ? pc.term.x : 0.0;
        c = vec3(texture(u_term, v_uv_r, bias).r,
                 texture(u_term, v_uv_g, bias).g,
                 texture(u_term, v_uv_b, bias).b);
    }
    float inside = monitor_edge(v_uv_g);
    c *= inside;
    if (pc.term.y > 0.5) {
        vec3 p = vec3(grid(v_tan * pc.term.z), grid(v_tan), grid(v_tan * pc.term.w));
        // Dimmer behind the legend (the monitor) so the text stays readable.
        c = max(c, p * (1.0 - 0.6 * inside));
    }
    c *= clamp(v_mask, 0.0, 1.0);
    if (pc.tex.w > 0.5) {
        c = linear_to_srgb(clamp(c, 0.0, 1.0));
    }
    o_color = vec4(c, 1.0);
}
