#version 450
// Composite pass: one fullscreen pass per presented frame.
//
// mode 0 (direct): terminal texel = (logical_px - offset) / scale.
// mode 1 (UV map): per logical pixel, two texels of a precomputed map give the terminal
//   texture UV separately for the R, G and B channels (map0 = R.uv, G.uv; map1 = B.uv,
//   valid mask). Flat mode uploads an identity-like map; the lens pass (M4) uploads a
//   distortion + chromatic-aberration map instead - the shader stays the same.

layout(set = 0, binding = 0) uniform sampler2D u_term;
layout(set = 0, binding = 1) uniform sampler2D u_map0;
layout(set = 0, binding = 2) uniform sampler2D u_map1;

layout(push_constant) uniform Push {
    vec4 m0;
    vec4 m1;
    vec4 term;
    vec4 tex;
    vec4 bg;
} pc;

layout(location = 0) in vec2 v_logical;
layout(location = 0) out vec4 o_color;

vec3 linear_to_srgb(vec3 c) {
    bvec3 lo = lessThanEqual(c, vec3(0.0031308));
    return mix(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, lo);
}

void main() {
    vec3 color;
    if (pc.tex.z < 0.5) {
        vec2 t = (v_logical - pc.term.xy) * pc.term.zw;
        if (any(lessThan(t, vec2(0.0))) || any(greaterThanEqual(t, pc.tex.xy))) {
            color = pc.bg.rgb;
        } else {
            color = texture(u_term, t / pc.tex.xy).rgb;
        }
    } else {
        // Out-of-range texelFetch is undefined without robustness features: clamp.
        ivec2 p = clamp(ivec2(floor(v_logical)), ivec2(0), textureSize(u_map0, 0) - 1);
        vec4 a = texelFetch(u_map0, p, 0);
        vec4 b = texelFetch(u_map1, p, 0);
        if (b.z < 0.5) {
            color = pc.bg.rgb;
        } else {
            color = vec3(texture(u_term, a.xy).r, texture(u_term, a.zw).g, texture(u_term, b.xy).b);
        }
    }
    if (pc.tex.w > 0.5) {
        color = linear_to_srgb(clamp(color, 0.0, 1.0));
    }
    o_color = vec4(color, 1.0);
}
