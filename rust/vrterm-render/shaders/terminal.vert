#version 450
// Terminal layer: one instanced quad per background rect / glyph / decoration.
// Positions are in terminal-texture pixels (y down). Glyph quads are clipped vertically to
// their row (clip.xy) so overflowing glyphs never touch neighbouring (possibly not redrawn)
// rows; horizontal overflow into neighbouring cells of the same row is allowed.

layout(location = 0) in vec4 a_rect;    // x0, y0, x1, y1 (px)
layout(location = 1) in vec4 a_uv_clip; // atlas x, y of the rect's top-left texel; clip y0, y1
layout(location = 2) in vec4 a_color;   // sRGB color (unorm); a = 1: solid rect, 0: atlas glyph

layout(push_constant) uniform Push {
    vec2 inv_size; // 1 / terminal texture size
} pc;

layout(location = 0) out vec2 v_uv;
layout(location = 1) flat out vec4 v_color; // linear rgb, a = solid flag

vec3 srgb_to_linear(vec3 c) {
    bvec3 lo = lessThanEqual(c, vec3(0.04045));
    return mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, lo);
}

void main() {
    vec2 corner = vec2(float(gl_VertexIndex & 1), float(gl_VertexIndex >> 1));
    float y0 = max(a_rect.y, a_uv_clip.z);
    float y1 = max(min(a_rect.w, a_uv_clip.w), y0);
    vec2 p = vec2(mix(a_rect.x, a_rect.z, corner.x), mix(y0, y1, corner.y));
    v_uv = a_uv_clip.xy + (p - a_rect.xy);
    v_color = vec4(srgb_to_linear(a_color.rgb), a_color.a);
    gl_Position = vec4(p * pc.inv_size * 2.0 - 1.0, 0.0, 1.0);
}
