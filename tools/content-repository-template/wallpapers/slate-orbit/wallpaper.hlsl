// param: glow 0.1 1.4 0.65 -- Intensidade dos anéis
float4 ps_main(float4 pos : SV_Position) : SV_Target {
    float2 uv = frag_p(pos);
    float t = T() * 0.2;
    float2 p = float2(uv.x + uv.y * 0.32, uv.y * 2.1);
    float r = length(p);
    float phase = atan2(p.y, p.x);
    float rings = (1.0 - smoothstep(0.005, 0.021, abs(frac((r - 0.08 * sin(phase + t)) * 4.0) - 0.5)));
    rings *= (1.0 - smoothstep(0.25, 1.65, r)) * smoothstep(0.18, 0.42, r);
    float2 satellite = float2(cos(t) * 0.74, sin(t) * 0.36);
    float moon = 1.0 - smoothstep(0.035, 0.043, length(uv - satellite));
    float3 sky = lerp(float3(0.022, 0.029, 0.058), float3(0.09, 0.16, 0.23), saturate(0.8 - r * 0.35));
    return float4(sky + rings * float3(0.19, 0.54, 0.72) * P(0) + moon * float3(0.55, 0.81, 0.85), 1);
}
