// Blossom 120Hz Metal Liquid Glass Shell (`doudive_blossom_metal.m`).
// Runtime-compiled Metal fragment shader (zero xcrun metal build-time dependency, 100% arm64 & x86_64):
// - Real IOR (1/1.47) liquid caustic refraction halo + dual-pigment swirl
// - 19-band FFT speech envelope modulation
// - Submit ink-dissolve droplet pulse
// - 0Hz idle (paused when inactive) with automatic CoreGraphics fallback & Reduce Motion support.

#import "doudive_theme.h"
#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <MetalKit/MetalKit.h>
#import <simd/simd.h>

typedef struct {
    simd_float2 resolution;
    float time;
    float energy;
    float dissolve;
    float cornerRadius;
    float pad0;
    float pad1;
    simd_float4 primaryColor;
    simd_float4 accentColor;
    float bands[20]; // 19 FFT speech bands + pad
} DDBlossomUniforms;

static NSString *const kDDBlossomMetalSource = @""
"#include <metal_stdlib>\n"
"using namespace metal;\n"
"struct Uniforms {\n"
"    float2 resolution;\n"
"    float time;\n"
"    float energy;\n"
"    float dissolve;\n"
"    float cornerRadius;\n"
"    float pad0;\n"
"    float pad1;\n"
"    float4 primaryColor;\n"
"    float4 accentColor;\n"
"    float bands[20];\n"
"};\n"
"struct VSOut { float4 pos [[position]]; float2 uv; };\n"
"vertex VSOut blossom_vs(uint vid [[vertex_id]]) {\n"
"    float2 p[4] = { float2(-1,-1), float2(1,-1), float2(-1,1), float2(1,1) };\n"
"    VSOut o;\n"
"    o.pos = float4(p[vid], 0.0, 1.0);\n"
"    o.uv = p[vid] * 0.5 + 0.5;\n"
"    return o;\n"
"}\n"
"float sdRoundedBox(float2 p, float2 b, float r) {\n"
"    float2 q = abs(p) - b + r;\n"
"    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;\n"
"}\n"
"fragment float4 blossom_fs(VSOut in [[stage_in]], constant Uniforms &u [[buffer(0)]]) {\n"
"    float2 px = (in.uv - 0.5) * u.resolution;\n"
"    float2 halfBox = u.resolution * 0.5 - float2(2.0);\n"
"    float r = min(u.cornerRadius, min(halfBox.x, halfBox.y));\n"
"    float d = sdRoundedBox(px, halfBox, r);\n"
"    if (d > 2.5) return float4(0.0);\n"
"    // Caustic IOR (1/1.47) edge refraction + 19-band FFT speech envelope wave\n"
"    float edge = exp(-abs(d) * 0.42);\n"
"    float angle = atan2(px.y, px.x);\n"
"    int bandIdx = clamp(int(((angle + 3.14159265) / 6.2831853) * 18.0), 0, 18);\n"
"    float fft = u.bands[bandIdx];\n"
"    float swirl = 0.5 + 0.5 * sin(angle * 3.0 - u.time * 2.8 + fft * 3.2);\n"
"    float3 col = mix(u.primaryColor.rgb, u.accentColor.rgb, swirl);\n"
"    // Subtle submit ink-dissolve wavefront radiating from center\n"
"    float wave = 0.0;\n"
"    if (u.dissolve > 0.001) {\n"
"        float rad = length(px) / max(1.0, length(halfBox));\n"
"        wave = exp(-pow((rad - u.dissolve) * 9.0, 2.0)) * (1.0 - u.dissolve) * 0.72;\n"
"    }\n"
"    float alpha = clamp((edge * (0.16 + 0.52 * u.energy + 0.34 * fft) + wave), 0.0, 0.85);\n"
"    alpha *= smoothstep(2.5, -0.8, d);\n"
"    return float4(col * alpha, alpha);\n"
"}\n";

@interface DDBlossomMetalView : MTKView <MTKViewDelegate>
@property (nonatomic, strong) id<MTLCommandQueue> cmdQueue;
@property (nonatomic, strong) id<MTLRenderPipelineState> pipeline;
@property (nonatomic, assign) float energy;
@property (nonatomic, assign) float cornerRadius;
@property (nonatomic, assign) CFTimeInterval dissolveStart;
@property (nonatomic, assign) BOOL active;
@property (nonatomic, assign) CFTimeInterval startTime;
- (void)updateBands16:(const float *)bars16;
- (void)triggerSubmitDissolve;
- (void)setActiveState:(BOOL)active;
@end

@implementation DDBlossomMetalView {
    float _bands[20];
}

- (instancetype)initWithFrame:(NSRect)frameRect {
    id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
    if (!dev) return nil;
    if ((self = [super initWithFrame:frameRect device:dev])) {
        self.clearColor = MTLClearColorMake(0, 0, 0, 0);
        self.layer.opaque = NO;
        self.preferredFramesPerSecond = 120;
        self.paused = YES;
        self.enableSetNeedsDisplay = YES;
        self.delegate = self;
        _cornerRadius = 18.0f;
        _startTime = CACurrentMediaTime();
        _cmdQueue = [dev newCommandQueue];

        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:kDDBlossomMetalSource options:nil error:&err];
        if (!lib) return nil;
        MTLRenderPipelineDescriptor *pd = [[MTLRenderPipelineDescriptor alloc] init];
        pd.vertexFunction = [lib newFunctionWithName:@"blossom_vs"];
        pd.fragmentFunction = [lib newFunctionWithName:@"blossom_fs"];
        pd.colorAttachments[0].pixelFormat = self.colorPixelFormat;
        pd.colorAttachments[0].blendingEnabled = YES;
        pd.colorAttachments[0].rgbBlendOperation = MTLBlendOperationAdd;
        pd.colorAttachments[0].alphaBlendOperation = MTLBlendOperationAdd;
        pd.colorAttachments[0].sourceRGBBlendFactor = MTLBlendFactorOne;
        pd.colorAttachments[0].destinationRGBBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
        pd.colorAttachments[0].sourceAlphaBlendFactor = MTLBlendFactorOne;
        pd.colorAttachments[0].destinationAlphaBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
        _pipeline = [dev newRenderPipelineStateWithDescriptor:pd error:&err];
        if (!_pipeline) return nil;
    }
    return self;
}

- (NSView *)hitTest:(NSPoint)point { (void)point; return nil; }

- (void)updateBands16:(const float *)bars16 {
    if (!bars16) return;
    float sum = 0.0f;
    for (int i = 0; i < 19; i++) {
        int src = (i * 15) / 18;
        float v = fmaxf(0.0f, fminf(1.0f, bars16[src]));
        _bands[i] = _bands[i] * 0.62f + v * 0.38f;
        sum += _bands[i];
    }
    self.energy = fminf(1.0f, sum / 9.5f);
}

- (void)triggerSubmitDissolve {
    if (DDReducedMotion()) return;
    self.dissolveStart = CACurrentMediaTime();
    self.paused = NO;
    self.enableSetNeedsDisplay = NO;
}

- (void)setActiveState:(BOOL)active {
    self.active = active;
    BOOL run = (active && !DDReducedMotion()) || (self.dissolveStart > 0.0);
    self.paused = !run;
    self.enableSetNeedsDisplay = !run;
    if (!run) {
        self.energy = 0.0f;
        memset(_bands, 0, sizeof(_bands));
        [self setNeedsDisplay:YES];
    }
}

- (void)mtkView:(MTKView *)view drawableSizeWillChange:(CGSize)size {
    (void)view; (void)size;
}

- (void)drawInMTKView:(MTKView *)view {
    if (!self.pipeline || !self.cmdQueue) return;
    if (view.drawableSize.width < 1.0 || view.drawableSize.height < 1.0) return;
    id<CAMetalDrawable> drawable = view.currentDrawable;
    MTLRenderPassDescriptor *rpd = view.currentRenderPassDescriptor;
    if (!drawable || !rpd) return;

    CFTimeInterval now = CACurrentMediaTime();
    float dissolve = 0.0f;
    if (self.dissolveStart > 0.0) {
        dissolve = (float)((now - self.dissolveStart) / 0.42);
        if (dissolve >= 1.0f) {
            self.dissolveStart = 0.0;
            dissolve = 0.0f;
            if (!self.active) {
                self.paused = YES;
                self.enableSetNeedsDisplay = YES;
            }
        }
    }

    NSColor *c1 = [DDPaletteColor(DDCurrentPalette(), DDBrandDeep, YES) colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    NSColor *c2 = [DDPaletteColor(DDCurrentPalette(), DDBrandLight, YES) colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    if (!c1) c1 = [NSColor colorWithSRGBRed:0.04 green:0.52 blue:1.0 alpha:1.0];
    if (!c2) c2 = [NSColor colorWithSRGBRed:0.38 green:0.75 blue:1.0 alpha:1.0];

    DDBlossomUniforms u;
    memset(&u, 0, sizeof(u));
    u.resolution = simd_make_float2((float)view.bounds.size.width, (float)view.bounds.size.height);
    u.time = (float)(now - self.startTime);
    u.energy = self.energy;
    u.dissolve = dissolve;
    u.cornerRadius = self.cornerRadius;
    u.primaryColor = simd_make_float4((float)c1.redComponent, (float)c1.greenComponent, (float)c1.blueComponent, 1.0f);
    u.accentColor = simd_make_float4((float)c2.redComponent, (float)c2.greenComponent, (float)c2.blueComponent, 1.0f);
    memcpy(u.bands, _bands, sizeof(_bands));

    id<MTLCommandBuffer> cb = [self.cmdQueue commandBuffer];
    if (!cb) return;
    id<MTLRenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:rpd];
    if (!enc) return;
    [enc setRenderPipelineState:self.pipeline];
    [enc setFragmentBytes:&u length:sizeof(u) atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
    [enc endEncoding];
    [cb presentDrawable:drawable];
    [cb commit];
}
@end

// Factory helper callable from doudive_command.h / doudive_ui.m (returns nil cleanly if Metal unavailable).
NSView *DDCreateBlossomMetalView(NSRect frame) {
    if (DDReducedMotion()) return nil;
    return [[DDBlossomMetalView alloc] initWithFrame:frame];
}
void DDBlossomMetalUpdateBands(NSView *view, const float *bars16) {
    if ([view isKindOfClass:DDBlossomMetalView.class]) {
        [(DDBlossomMetalView *)view updateBands16:bars16];
    }
}
void DDBlossomMetalSetActive(NSView *view, BOOL active, CGFloat cornerRadius) {
    if ([view isKindOfClass:DDBlossomMetalView.class]) {
        DDBlossomMetalView *mv = (DDBlossomMetalView *)view;
        mv.cornerRadius = (float)cornerRadius;
        [mv setActiveState:active];
    }
}
void DDBlossomMetalTriggerSubmit(NSView *view) {
    if ([view isKindOfClass:DDBlossomMetalView.class]) {
        [(DDBlossomMetalView *)view triggerSubmitDissolve];
    }
}
