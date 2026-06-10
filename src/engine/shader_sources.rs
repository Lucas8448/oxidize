pub const BLOCK_WORLD_VERT: &str = r#"#version 330 core
layout (location = 0) in vec3 aPos;
layout (location = 1) in vec2 aUV;
layout (location = 2) in vec2 aLightAlpha; // x = baked light (face shade * AO), y = alpha
uniform mat4 uViewProj;
uniform mat4 uModel;
out vec3 vWorldPos;
out vec2 vUV;
out float vLight;
out float vAlpha;
void main() {
    vec4 world = uModel * vec4(aPos, 1.0);
    vWorldPos = world.xyz;
    vUV = aUV;
    vLight = aLightAlpha.x;
    vAlpha = aLightAlpha.y;
    gl_Position = uViewProj * world;
}"#;

pub const BLOCK_WORLD_FRAG: &str = r#"#version 330 core
in vec3 vWorldPos;
in vec2 vUV;
in float vLight;
in float vAlpha;
out vec4 FragColor;
uniform vec3 uCameraPos;
uniform sampler2D uTexture;
uniform vec2 uFog; // x = fog start, y = fog end (world units)

// Warm sun, cool sky bounce. Directional shading + AO is baked per-vertex
// into vLight; here we tint it so lit faces feel warm and shadowed faces cool.
const vec3 SUN_COLOR  = vec3(1.00, 0.97, 0.90);
const vec3 SKY_COLOR  = vec3(0.62, 0.76, 0.95); // matches glClearColor
const vec3 FOG_COLOR  = vec3(0.62, 0.76, 0.95);

void main() {
    vec4 texColor = texture(uTexture, vUV);

    // Cutout transparency (leaf holes)
    if (texColor.a < 0.35) discard;

    // Work in linear space for correct light math
    vec3 albedo = pow(texColor.rgb, vec3(2.2));

    // Baked light: blend between a cool ambient floor and warm sunlight.
    float light = vLight;
    vec3 ambient = albedo * (SKY_COLOR * 0.35);
    vec3 sunlit  = albedo * SUN_COLOR;
    vec3 lit = mix(ambient, sunlit, light);

    // Smooth distance fog that dissolves terrain into the sky
    float dist = length(vWorldPos - uCameraPos);
    float fog = smoothstep(uFog.x, uFog.y, dist);
    vec3 fogLinear = pow(FOG_COLOR, vec3(2.2));
    vec3 color = mix(lit, fogLinear, fog);

    // Back to gamma space
    color = pow(color, vec3(1.0 / 2.2));

    FragColor = vec4(color, texColor.a * vAlpha);
}"#;
