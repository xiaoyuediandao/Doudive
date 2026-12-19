#import "doudive_theme.h"
#import <stdatomic.h>

NSNotificationName const DDThemeDidChange = @"DoudiveThemeDidChange";
static NSString *const PaletteKey = @"DoudivePalette";
static NSString *const ModeKey = @"DoudiveAppearance";
static _Atomic NSInteger currentPalette = DDBay;
static DDAppearanceMode currentMode = DDFollowSystem;
static NSArray<NSString *> *paletteIDs(void) { return @[@"bay", @"jade", @"dusk"]; }
static NSArray<NSString *> *modeIDs(void) { return @[@"system", @"light", @"dark"]; }

DDPalette DDCurrentPalette(void) { return atomic_load(&currentPalette); }
DDAppearanceMode DDCurrentMode(void) { return currentMode; }
NSString *DDPaletteName(DDPalette palette) { return @[@"海湾蓝", @"松石青", @"暮光紫"][palette]; }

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

void DDRestoreAppearance(NSUserDefaults *defaults) {
    NSInteger palette = [paletteIDs() indexOfObject:[defaults stringForKey:PaletteKey] ?: @""];
    NSInteger mode = [modeIDs() indexOfObject:[defaults stringForKey:ModeKey] ?: @""];
    DDApplyAppearance(palette, mode, nil);
}

// A single accent per scheme. Separate text, solid and pale treatments keep
// small labels readable. Success, caution and destructive actions stay fixed.
typedef struct { unsigned light, dark; } DDPair;
static const DDPair shared[DDColorCount] = {
    [DDSurface]     = {0xFFFFFF, 0x202630},
    [DDInset]       = {0xF7F9FC, 0x171C25},
    [DDControl]     = {0xEFF2F7, 0x303845},
    [DDBorder]      = {0xDDE3ED, 0x384251},
    [DDSeparator]   = {0xE9EDF4, 0x323B48},
    [DDInk]         = {0x182235, 0xF2F5FA},
    [DDSecondary]   = {0x58667E, 0xB1BDCF},
    [DDOnAccent]    = {0xFFFFFF, 0xFFFFFF},
    [DDSuccess]     = {0x087552, 0x66DBAF},
    [DDWarning]     = {0x995006, 0xFFC27A},
    [DDWarningWash] = {0xFFF1D9, 0x49351F},
    [DDDanger]      = {0xC13345, 0xC9384B},
    [DDShadow]      = {0x0B1E40, 0x030710}
};
static const DDPair schemes[DDPaletteCount][DDColorCount] = {
    [DDBay] = {
        [DDCanvas]     = {0xF7F9FD, 0x131923},
        [DDSidebar]    = {0xEEF3FC, 0x192130},
        [DDAccentInk]  = {0x144FCE, 0x9DBBFF},
        [DDAccentFill] = {0x1456F0, 0x3262DA},
        [DDSelection]  = {0xDCE9FF, 0x223A64},
        [DDWash]       = {0xEBF3FF, 0x1F3250},
        [DDBrandLight] = {0x3EC3F7, 0x60D4FF},
        [DDBrandDeep]  = {0x1456F0, 0x517DFF}
    },
    [DDJade] = {
        [DDCanvas]     = {0xF5FAF9, 0x111C1F},
        [DDSurface]    = {0xFFFFFF, 0x202F32},
        [DDControl]    = {0xEAF2F0, 0x324345},
        [DDInset]      = {0xF6FAF9, 0x162326},
        [DDBorder]     = {0xD6E5E2, 0x354B4C},
        [DDSeparator]  = {0xE5EFED, 0x304244},
        [DDSidebar]    = {0xEAF5F3, 0x162729},
        [DDAccentInk]  = {0x006B65, 0x73E3D3},
        [DDAccentFill] = {0x007B73, 0x087E76},
        [DDSelection]  = {0xCFF0E9, 0x164641},
        [DDWash]       = {0xE1F7F2, 0x173C3C},
        [DDBrandLight] = {0x33D6C0, 0x56EFCE},
        [DDBrandDeep]  = {0x00788B, 0x16A4C0}
    },
    [DDDusk] = {
        [DDCanvas]     = {0xF9F8FD, 0x191724},
        [DDSurface]    = {0xFFFFFF, 0x2A2739},
        [DDControl]    = {0xF0EEF7, 0x39364A},
        [DDInset]      = {0xF9F8FC, 0x201D2D},
        [DDBorder]     = {0xE4DFF0, 0x433F55},
        [DDSeparator]  = {0xEDEAF4, 0x3A374C},
        [DDSidebar]    = {0xF1EEFB, 0x231F33},
        [DDAccentInk]  = {0x5934C6, 0xC7B2FF},
        [DDAccentFill] = {0x6742D8, 0x7651DB},
        [DDSelection]  = {0xE8DFFF, 0x403065},
        [DDWash]       = {0xF1ECFF, 0x342952},
        [DDBrandLight] = {0xB58AFB, 0xD4A6FF},
        [DDBrandDeep]  = {0x5C3FFB, 0x8061FC}
    }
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
