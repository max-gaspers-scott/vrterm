#version 450
// Fullscreen triangle. Prerotation: `m0`/`m1` map normalized framebuffer coordinates
// (swapchain image space, native display orientation) to *logical* pixels (the
// orientation the user sees). The fragment shader works purely in logical pixels.

layout(push_constant) uniform Push {
    vec4 m0;      // logical.x = dot(m0.xyz, vec3(u, v, 1))
    vec4 m1;      // logical.y = dot(m1.xyz, vec3(u, v, 1))
    vec4 term;    // xy: terminal offset (logical px), zw: 1 / scale
    vec4 tex;     // xy: terminal texture size (px), z: mode (0 direct, 1 uv map), w: 1 = encode sRGB in shader
    vec4 bg;      // linear background (margins / outside the UV map)
} pc;

layout(location = 0) out vec2 v_logical; // logical pixel coordinates

void main() {
    vec2 uv = vec2(float((gl_VertexIndex << 1) & 2), float(gl_VertexIndex & 2));
    vec3 h = vec3(uv, 1.0);
    v_logical = vec2(dot(pc.m0.xyz, h), dot(pc.m1.xyz, h));
    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}
