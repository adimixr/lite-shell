// Compiled by build.rs and embedded in the program.

cbuffer Params : register(b0)
{
    float4 region;   // glass shape on the target: x, y, width, height in pixels
    float4 source;   // area the blurred texture covers, same units
    float4 look;     // corner radius, tint, rim strength, refraction in pixels
    float4 sampling; // half a texel of the input (x, y), blur spread, unused
    float4 crop;     // part of the input used by ps_copy: x, y, width, height
};

Texture2D    image : register(t0);
SamplerState linear_clamp : register(s0);

struct Pixel
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// One triangle that covers the viewport.
Pixel vs_main(uint id : SV_VertexID)
{
    Pixel o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.position = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}

float4 ps_copy(Pixel p) : SV_Target
{
    return float4(image.Sample(linear_clamp, crop.xy + p.uv * crop.zw).rgb, 1);
}

// Dual-Kawase blur: a cheap filter while shrinking, another while growing.
float4 ps_down(Pixel p) : SV_Target
{
    float2 d = sampling.xy * sampling.z;
    float3 c = image.Sample(linear_clamp, p.uv).rgb * 4;
    c += image.Sample(linear_clamp, p.uv - d).rgb;
    c += image.Sample(linear_clamp, p.uv + d).rgb;
    c += image.Sample(linear_clamp, p.uv + float2(d.x, -d.y)).rgb;
    c += image.Sample(linear_clamp, p.uv - float2(d.x, -d.y)).rgb;
    return float4(c / 8, 1);
}

float4 ps_up(Pixel p) : SV_Target
{
    float2 d = sampling.xy * sampling.z;
    float3 c = image.Sample(linear_clamp, p.uv + float2(-d.x * 2, 0)).rgb;
    c += image.Sample(linear_clamp, p.uv + float2(d.x * 2, 0)).rgb;
    c += image.Sample(linear_clamp, p.uv + float2(0, -d.y * 2)).rgb;
    c += image.Sample(linear_clamp, p.uv + float2(0, d.y * 2)).rgb;
    c += image.Sample(linear_clamp, p.uv + float2(-d.x, d.y)).rgb * 2;
    c += image.Sample(linear_clamp, p.uv + float2(d.x, d.y)).rgb * 2;
    c += image.Sample(linear_clamp, p.uv + float2(d.x, -d.y)).rgb * 2;
    c += image.Sample(linear_clamp, p.uv + float2(-d.x, -d.y)).rgb * 2;
    return float4(c / 12, 1);
}

// Signed distance to a rounded rectangle: negative inside.
float rounded_box(float2 p, float2 half_size, float radius)
{
    float2 q = abs(p) - half_size + radius;
    return length(max(q, 0)) + min(max(q.x, q.y), 0) - radius;
}

float noise(float2 p)
{
    return frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715))));
}

float4 ps_glass(Pixel p) : SV_Target
{
    float2 half_size = region.zw / 2;
    float2 local = p.position.xy - region.xy - half_size;
    float radius = look.x;
    float d = rounded_box(local, half_size, radius);

    // The outline's direction, from the slope of the distance.
    float2 e = float2(1, 0);
    float2 normal = float2(
        rounded_box(local + e.xy, half_size, radius) - rounded_box(local - e.xy, half_size, radius),
        rounded_box(local + e.yx, half_size, radius) - rounded_box(local - e.yx, half_size, radius));
    normal /= max(length(normal), 0.001);

    // Bends the picture near the edge, like the side of a lens.
    float edge = saturate(1 + d / 14);
    float2 at = p.position.xy - normal * edge * edge * look.w;
    float3 color = image.Sample(linear_clamp, (at - source.xy) / source.zw).rgb;

    float brightness = dot(color, float3(0.2126, 0.7152, 0.0722));
    color = lerp(brightness.xxx, color, 1.25);            // a little more vivid
    color = lerp(color, float3(0.05, 0.05, 0.06), look.y); // dark tint keeps text readable

    // Brighter on dark backgrounds, where a rim is otherwise lost.
    float rim = saturate(1.5 - abs(d + 1)) * look.z * lerp(0.55, 0.25, brightness);
    rim *= 0.6 + 0.4 * saturate(-normal.y);               // lit from above
    color += rim;
    color += (noise(p.position.xy) - 0.5) / 128;          // hides banding

    return float4(saturate(color), saturate(0.5 - d));
}
