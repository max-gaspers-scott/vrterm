#version 450
// VR composite: distortion mesh. Vertices are in logical (landscape) pixels; m0/m1 map
// them to normalized native (swapchain image) coordinates, which implements prerotation.

layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_uv_r;
layout(location = 2) in vec2 a_uv_g;
layout(location = 3) in vec2 a_uv_b;
layout(location = 4) in vec2 a_tan;
layout(location = 5) in float a_mask;

layout(push_constant) uniform Push {
    vec4 m0;   // native.u = dot(m0.xyz, vec3(logical, 1))
    vec4 m1;   // native.v = dot(m1.xyz, vec3(logical, 1))
    vec4 term; // x: LOD bias, y: calibration pattern on, z/w: red/blue tan scale
    vec4 tex;  // xy: terminal texture size, z: filter (0 sampler, 1 trilinear, 2 Catmull-Rom), w: encode sRGB
    vec4 bg;
} pc;

layout(location = 0) out vec2 v_uv_r;
layout(location = 1) out vec2 v_uv_g;
layout(location = 2) out vec2 v_uv_b;
layout(location = 3) out vec2 v_tan;
layout(location = 4) out float v_mask;

void main() {
    vec3 h = vec3(a_pos, 1.0);
    vec2 n = vec2(dot(pc.m0.xyz, h), dot(pc.m1.xyz, h));
    v_uv_r = a_uv_r;
    v_uv_g = a_uv_g;
    v_uv_b = a_uv_b;
    v_tan = a_tan;
    v_mask = a_mask;
    gl_Position = vec4(n * 2.0 - 1.0, 0.0, 1.0);
}
