#import "doudive_theme.h"
#import <os/lock.h>
#import <stdatomic.h>

NSNotificationName const DDThemeDidChange = @"DoudiveThemeDidChange";
static NSString *const PaletteKey = @"DoudivePalette";
static NSString *const ModeKey = @"DoudiveAppearance";
static NSString *const BarStyleKey = @"DoudiveBarStyle";
static _Atomic NSInteger currentPalette = DDBay;
static DDAppearanceMode currentMode = DDFollowSystem;
static _Atomic NSInteger currentBarStyle = DDBarStyleIsland;
// These keys are persisted by earlier builds. Keep each user’s selected slot.
static NSArray<NSString *> *paletteIDs(void) { return @[@"bay", @"jade", @"dusk", @"sunset"]; }
static NSArray<NSString *> *modeIDs(void) { return @[@"system", @"light", @"dark"]; }
static NSArray<NSString *> *barStyleIDs(void) { return @[@"island", @"pill"]; }

NSString *DDPaletteID(DDPalette palette) { return paletteIDs()[palette]; }
DDPalette DDCurrentPalette(void) { return atomic_load(&currentPalette); }
DDAppearanceMode DDCurrentMode(void) { return currentMode; }
DDBarStyle DDCurrentBarStyle(void) { return (DDBarStyle)atomic_load(&currentBarStyle); }
NSString *DDPaletteName(DDPalette palette) { return @[@"海湾蓝", @"极光青", @"星云紫", @"日落橙"][palette]; }

BOOL DDDark(NSAppearance *appearance) {
    return [[appearance bestMatchFromAppearancesWithNames:@[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]]
        isEqualToString:NSAppearanceNameDarkAqua];
}

void DDApplyAppearance(DDPalette palette, DDAppearanceMode mode, NSUserDefaults *defaults) {
    NSCAssert(NSThread.isMainThread, @"Appearance changes are made on the AppKit thread");
    if (palette < 0 || palette >= DDPaletteCount) palette = DDBay;
    if (mode < 0 || mode >= DDModeCount) mode = DDFollowSystem;
    BOOL changed = palette != DDCurrentPalette() || mode != currentMode;
    atomic_store(&currentPalette, palette);
    currentMode = mode;
    [defaults setObject:paletteIDs()[palette] forKey:PaletteKey];
    [defaults setObject:modeIDs()[mode] forKey:ModeKey];
    NSApp.appearance = mode == DDFollowSystem ? nil :
        [NSAppearance appearanceNamed:mode == DDDarkMode ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
    if (changed) [NSNotificationCenter.defaultCenter postNotificationName:DDThemeDidChange object:nil];
}

void DDApplyBarStyle(DDBarStyle style, NSUserDefaults *defaults) {
    NSCAssert(NSThread.isMainThread, @"Bar style changes are made on the AppKit thread");
    if (style < 0 || style >= DDBarStyleCount) style = DDBarStyleIsland;
    BOOL changed = style != DDCurrentBarStyle();
    atomic_store(&currentBarStyle, style);
    if (defaults) [defaults setObject:barStyleIDs()[style] forKey:BarStyleKey];
    if (changed) [NSNotificationCenter.defaultCenter postNotificationName:DDThemeDidChange object:nil];
}

void DDRestoreAppearance(NSUserDefaults *defaults) {
    NSInteger palette = [paletteIDs() indexOfObject:[defaults stringForKey:PaletteKey] ?: @""];
    NSInteger mode = [modeIDs() indexOfObject:[defaults stringForKey:ModeKey] ?: @""];
    NSString *rawStyle = [defaults stringForKey:BarStyleKey];
    NSInteger style = rawStyle.length ? [barStyleIDs() indexOfObject:rawStyle] : DDBarStyleIsland;
    if (style == NSNotFound) style = DDBarStyleIsland;
    atomic_store(&currentBarStyle, style);
    DDApplyAppearance(palette, mode, nil);
}

// Static controls use the high-contrast fill and ink. Only the live pointer,
// its light trail and the glass edge use the wider spectral range.
typedef struct { unsigned light, dark; } DDPair;
static const DDPair shared[DDColorCount] = {
    [DDOnAccent]    = {0xFFFFFF, 0xFFFFFF},
    [DDOnSignal]    = {0x0A1018, 0x080C14},
    [DDSuccess]     = {0x00694C, 0x58E7AE},
    [DDWarning]     = {0x8F4900, 0xFFC170},
    [DDWarningWash] = {0xFFF0DA, 0x422817},
    [DDDanger]      = {0xC12A44, 0xC33148},
    [DDShadow]      = {0x1C143B, 0x020107}
};
static const DDPair schemes[DDPaletteCount][DDColorCount] = {
    // TVBoxOS obsidian dark canvas + macOS clean light surfaces, paired with
    // Doudive's iconic Bay Blue -> Sky Cyan (#1456F0 -> #3EC3F7 -> #CEEAFE) logo ramp.
    [DDBay] = {
        [DDSurface]     = {0xFFFFFF, 0x151820},
        [DDInset]       = {0xF7F8FB, 0x0C0E14},
        [DDControl]     = {0xECEFF5, 0x222632},
        [DDBorder]      = {0xDCE1EB, 0x2A2F3D},
        [DDSeparator]   = {0xE7EBF2, 0x202530},
        [DDInk]         = {0x18202C, 0xF4F6FA},
        [DDSecondary]   = {0x5B6678, 0x9BA5B8},
        [DDCanvas]     = {0xF5F6F9, 0x08090C},
        [DDSidebar]    = {0xECEFF5, 0x101218},
        [DDAccentInk]  = {0x144FCE, 0x8CB8FF},
        [DDAccentFill] = {0x1456F0, 0x2563EB},
        [DDSelection]  = {0xDFEBFD, 0x162542},
        [DDWash]       = {0xEDF4FF, 0x131F36},
        [DDBrandLight] = {0x3EC3F7, 0x5CD4FF},
        [DDBrandDeep]  = {0x1456F0, 0x3B7BFF},
        [DDGlint]      = {0x80A3FF, 0xCEEAFE},
        [DDSignal]     = {0x3EC3F7, 0x5CD4FF},
        [DDOnSignal]   = {0x072B62, 0x062352},
        [DDSuccess]    = {0x087552, 0x56DC9C},
        [DDWarning]    = {0x995006, 0xF5B951},
        [DDWarningWash]= {0xFFF1D9, 0x362614},
        [DDDanger]     = {0xC13345, 0xC9384B},
        [DDShadow]     = {0x0B1E40, 0x020409}
    },
    [DDJade] = {
        [DDCanvas]     = {0xF3F9F8, 0x080F12},
        [DDSidebar]    = {0xE8F3F1, 0x0C171B},
        [DDSurface]    = {0xFFFFFF, 0x122024},
        [DDInset]      = {0xF4FAF9, 0x0B1519},
        [DDControl]    = {0xE4F0EE, 0x24383C},
        [DDBorder]     = {0xD2E4E1, 0x2D4046},
        [DDSeparator]  = {0xE4F0EE, 0x22353B},
        [DDInk]        = {0x0F2126, 0xEFFFFB},
        [DDSecondary]  = {0x456168, 0xA1C1C2},
        [DDAccentInk]  = {0x006060, 0x79F5D8},
        [DDAccentFill] = {0x006F6D, 0x007269},
        [DDSelection]  = {0xC6F3E7, 0x103D3C},
        [DDWash]       = {0xE0FAF1, 0x153B36},
        [DDBrandDeep]  = {0x007ABB, 0x1CA7FF},
        [DDBrandLight] = {0x00B98D, 0x39FFBF},
        [DDGlint]      = {0x97CE21, 0xC6FF61},
        [DDSignal]     = {0xB5ED3B, 0xC7FC50}
    },
    [DDDusk] = {
        [DDCanvas]     = {0xF7F7FC, 0x0C0C13},
        [DDSidebar]    = {0xEFEEF8, 0x11101B},
        [DDSurface]    = {0xFFFFFF, 0x181822},
        [DDInset]      = {0xF8F8FF, 0x0F0F19},
        [DDControl]    = {0xEDECF7, 0x2A293A},
        [DDBorder]     = {0xDFDDEF, 0x343345},
        [DDSeparator]  = {0xECEAF6, 0x2B293B},
        [DDInk]        = {0x1A192D, 0xF8F7FF},
        [DDSecondary]  = {0x5E5B73, 0xB3AFC8},
        [DDAccentInk]  = {0x5634BF, 0xC9B6FF},
        [DDAccentFill] = {0x633DE1, 0x7142DE},
        [DDSelection]  = {0xE3DCFF, 0x302452},
        [DDWash]       = {0xF0ECFF, 0x28233F},
        [DDBrandDeep]  = {0x523CF8, 0x7361FF},
        [DDBrandLight] = {0xBD57F7, 0xEA8EFF},
        [DDGlint]      = {0x427EFF, 0x72C6FF},
        [DDSignal]     = {0x26E898, 0x4BF4AD}
    },
    [DDSunset] = {
        [DDCanvas]     = {0xFCF8F4, 0x120E0F},
        [DDSidebar]    = {0xF8EEE8, 0x1B1313},
        [DDSurface]    = {0xFFFEFB, 0x241B1B},
        [DDInset]      = {0xFFF8F3, 0x180F11},
        [DDControl]    = {0xF8EDE7, 0x392B29},
        [DDBorder]     = {0xECDCD4, 0x483534},
        [DDSeparator]  = {0xF5EAE3, 0x392928},
        [DDInk]        = {0x291912, 0xFFF7EF},
        [DDSecondary]  = {0x765749, 0xCBB2A9},
        [DDAccentInk]  = {0x9D310A, 0xFFB58A},
        [DDAccentFill] = {0xBE3E0F, 0xBD3F18},
        [DDSelection]  = {0xFFE0CC, 0x4F271B},
        [DDWash]       = {0xFFF0E3, 0x46241A},
        [DDBrandDeep]  = {0xEA3274, 0xFF4579},
        [DDBrandLight] = {0xFF720D, 0xFF8737},
        [DDGlint]      = {0xFFB016, 0xFFE574},
        [DDSignal]     = {0xFFB936, 0xFFCF60}
    },
};

static NSColor *rgb(unsigned hex) {
    return [NSColor colorWithSRGBRed:((hex >> 16) & 255) / 255.0
                              green:((hex >> 8) & 255) / 255.0
                               blue:(hex & 255) / 255.0 alpha:1];
}

NSColor *DDPaletteColor(DDPalette palette, DDColorRole role, BOOL dark) {
    static NSColor *colors[DDPaletteCount][DDColorCount][2];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        for (NSInteger p = 0; p < DDPaletteCount; p++) {
            for (NSInteger r = 0; r < DDColorCount; r++) {
                DDPair pair = schemes[p][r].light ? schemes[p][r] : shared[r];
                colors[p][r][0] = rgb(pair.light);
                colors[p][r][1] = rgb(pair.dark);
            }
        }
    });
    return colors[palette][role][dark ? 1 : 0];
}

NSColor *DDColor(DDColorRole role) {
    static NSColor *dynamic[DDColorCount];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        for (NSInteger r = 0; r < DDColorCount; r++) {
            dynamic[r] = [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *appearance) {
                BOOL dark = DDDark(appearance);
                if ([appearance.name isEqualToString:NSAppearanceNameAccessibilityHighContrastAqua] ||
                    [appearance.name isEqualToString:NSAppearanceNameAccessibilityHighContrastDarkAqua]) {
                    if (r == DDSecondary) return DDPaletteColor(DDCurrentPalette(), DDInk, dark);
                    if (r == DDBorder || r == DDSeparator) return DDPaletteColor(DDCurrentPalette(), DDSecondary, dark);
                }
                return DDPaletteColor(DDCurrentPalette(), r, dark);
            }];
        }
    });
    return dynamic[role];
}

typedef struct {
    uint32_t key;
    CGGradientRef gradient;
} DDGlowCacheEntry;

#define DD_GLOW_CACHE_SIZE 32

static CGGradientRef cachedGlowGradient(CGFloat r, CGFloat g, CGFloat b, CGFloat s) {
    uint32_t rk = (uint32_t)lround(MIN(1.0, MAX(0.0, r)) * 255.0);
    uint32_t gk = (uint32_t)lround(MIN(1.0, MAX(0.0, g)) * 255.0);
    uint32_t bk = (uint32_t)lround(MIN(1.0, MAX(0.0, b)) * 255.0);
    // Quantize strength to 64 levels to keep cache hit rate near 100% during animation.
    uint32_t sk = (uint32_t)lround(MIN(1.0, MAX(0.0, s)) * 63.0);
    uint32_t key = (rk << 24) | (gk << 16) | (bk << 8) | sk;

    static os_unfair_lock lock = OS_UNFAIR_LOCK_INIT;
    static DDGlowCacheEntry entries[DD_GLOW_CACHE_SIZE];
    static uint32_t nextSlot = 0;
    static CGColorSpaceRef srgbSpace = NULL;

    os_unfair_lock_lock(&lock);
    for (int i = 0; i < DD_GLOW_CACHE_SIZE; i++) {
        if (entries[i].gradient && entries[i].key == key) {
            CGGradientRef hit = entries[i].gradient;
            CGGradientRetain(hit);
            os_unfair_lock_unlock(&lock);
            return hit;
        }
    }
    if (!srgbSpace) srgbSpace = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGFloat a0 = (CGFloat)sk / 63.0;
    CGFloat components[12] = {
        r, g, b, a0,
        r, g, b, a0 * 0.35,
        r, g, b, 0.0
    };
    CGFloat locations[3] = {0.0, 0.42, 1.0};
    CGGradientRef grad = CGGradientCreateWithColorComponents(srgbSpace, components, locations, 3);
    if (grad) {
        uint32_t slot = nextSlot++ % DD_GLOW_CACHE_SIZE;
        if (entries[slot].gradient) CGGradientRelease(entries[slot].gradient);
        entries[slot].key = key;
        entries[slot].gradient = grad;
        CGGradientRetain(grad);
    }
    os_unfair_lock_unlock(&lock);
    return grad;
}

void DDGlow(NSPoint center,CGFloat rx,CGFloat ry,NSColor *color,CGFloat strength) {
    if(strength<=0 || rx<=0 || ry<=0 || !color)return;
    NSColor *srgb=[color colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    if(!srgb)return;
    CGFloat r=0,g=0,b=0,a=1;
    [srgb getRed:&r green:&g blue:&b alpha:&a];
    CGFloat effective=MIN(1.,strength*a);
    if(effective<=0.004)return;
    CGGradientRef grad=cachedGlowGradient(r,g,b,effective);
    if(!grad)return;
    CGContextRef ctx=NSGraphicsContext.currentContext.CGContext;
    CGContextSaveGState(ctx);
    CGContextTranslateCTM(ctx,center.x,center.y);
    CGContextScaleCTM(ctx,1,ry/rx);
    CGContextDrawRadialGradient(ctx,grad,CGPointZero,0,CGPointZero,rx,0);
    CGContextRestoreGState(ctx);
    CGGradientRelease(grad);
}
