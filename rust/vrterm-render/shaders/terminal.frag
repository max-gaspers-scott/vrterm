#version 450
// Coverage from the R8 atlas (exact texel, no filtering). The color attachment is sRGB, so
// the fixed-function blend (src_alpha, 1 - src_alpha) happens in linear light.

layout(set = 0, binding = 0) uniform sampler2D u_atlas;

layout(location = 0) in vec2 v_uv;
layout(location = 1) flat in vec4 v_color;

layout(location = 0) out vec4 o_color;

void main() {
    float coverage = 1.0;
    if (v_color.a < 0.5) {
        // Glyph quads never leave their atlas rect, but out-of-range texelFetch is
        // undefined (no robustness features), so clamp defensively.
        ivec2 t = clamp(ivec2(floor(v_uv)), ivec2(0), textureSize(u_atlas, 0) - 1);
        coverage = texelFetch(u_atlas, t, 0).r;
    }
    o_color = vec4(v_color.rgb, coverage);
}
