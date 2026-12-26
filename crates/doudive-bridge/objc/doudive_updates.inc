// Imported inside DoudiveUIController. A developer build has no release feed.
- (void)showDoudiveAbout:(id)sender {
    NSBundle *app = NSBundle.mainBundle;
    NSString *source = [app objectForInfoDictionaryKey:@"DoudiveSourceURL"];
    NSMutableAttributedString *credits = [NSMutableAttributedString new];
    NSURL *repository = source.length ? [NSURL URLWithString:source] : nil;
    if (repository) {
        NSString *label = [repository.host stringByAppendingString:repository.path];
        [credits appendAttributedString:[[NSAttributedString alloc] initWithString:label
            attributes:@{NSLinkAttributeName:repository}]];
        [credits appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n"]];
    }
    NSURL *license = [app URLForResource:@"LICENSE" withExtension:nil];
    [credits appendAttributedString:[[NSAttributedString alloc] initWithString:@"MIT 许可"
        attributes:license ? @{NSLinkAttributeName:license} : @{}]];
    NSURL *notices = [app URLForResource:@"THIRD_PARTY_NOTICES" withExtension:@"txt"];
    if (notices) {
        [credits appendAttributedString:[[NSAttributedString alloc] initWithString:@"   ·   "]];
        [credits appendAttributedString:[[NSAttributedString alloc] initWithString:@"第三方许可"
            attributes:@{NSLinkAttributeName:notices}]];
    }
    NSMutableParagraphStyle *style = [NSMutableParagraphStyle new];
    style.alignment = NSTextAlignmentCenter;
    style.lineSpacing = 3;
    [credits addAttributes:@{NSParagraphStyleAttributeName:style, NSFontAttributeName:[NSFont systemFontOfSize:11]}
                     range:NSMakeRange(0, credits.length)];
    [NSApp activateIgnoringOtherApps:YES];
#if defined(__arm64__)
    NSString *cpu = @"Apple 芯片 · arm64";
#else
    NSString *cpu = @"Intel · x86_64";
#endif
    NSString *version = [app objectForInfoDictionaryKey:@"CFBundleShortVersionString"] ?: @"";
    [NSApp orderFrontStandardAboutPanelWithOptions:@{
        NSAboutPanelOptionCredits:credits,
        NSAboutPanelOptionApplicationVersion:[NSString stringWithFormat:@"%@ · %@", version, cpu]
    }];
}

- (void)startUpdates {
#ifdef DOUDIVE_SPARKLE
    if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"SUFeedURL"]) return;
    self.updates = [[SPUStandardUpdaterController alloc] initWithStartingUpdater:YES
                                                              updaterDelegate:self
                                                           userDriverDelegate:nil];
#endif
}

- (void)addAboutAndUpdatesToMenu:(NSMenu *)menu icons:(BOOL)icons {
    NSMenuItem *about = [menu addItemWithTitle:@"关于 Doudive" action:@selector(showDoudiveAbout:) keyEquivalent:@""];
    about.target = self;
    if (icons) about.image = DDSymbol(@"info.circle", 14, NSFontWeightRegular);
#ifdef DOUDIVE_SPARKLE
    if (self.updates) {
        NSMenuItem *check = [menu addItemWithTitle:@"检查更新…" action:@selector(checkForUpdates:) keyEquivalent:@""];
        check.target = self.updates;
        if (icons) check.image = DDSymbol(@"arrow.triangle.2.circlepath", 14, NSFontWeightRegular);
        NSMenuItem *automatic = [menu addItemWithTitle:@"自动更新" action:@selector(toggleUpdates:) keyEquivalent:@""];
        automatic.target = self;
        automatic.toolTip = @"后台检查并下载，退出应用时安装";
    }
#endif
    [menu addItem:NSMenuItem.separatorItem];
}

- (BOOL)validateMenuItem:(NSMenuItem *)item {
    if (item.action == @selector(onToggleFastTierMenu:)) {
        return self.backendSeg.selectedSegment == 1 && [self.astraCostMode isEqualToString:@"full"];
    }
#ifdef DOUDIVE_SPARKLE
    if (item.action == @selector(toggleUpdates:)) {
        SPUUpdater *updater = self.updates.updater;
        item.state = updater.automaticallyChecksForUpdates && updater.automaticallyDownloadsUpdates
            ? NSControlStateValueOn : NSControlStateValueOff;
    }
#endif
    return YES;
}

#ifdef DOUDIVE_SPARKLE
- (void)toggleUpdates:(NSMenuItem *)item {
    SPUUpdater *updater = self.updates.updater;
    BOOL enable = item.state != NSControlStateValueOn;
    if (enable) updater.automaticallyChecksForUpdates = YES;
    updater.automaticallyDownloadsUpdates = enable;
    if (!enable) updater.automaticallyChecksForUpdates = NO;
}

// A manual relaunch must not cut off a command, active mic or confirmation.
// Sparkle can still finish installing on a normal quit.
- (BOOL)updaterShouldRelaunchApplication:(SPUUpdater *)updater {
    (void)updater;
    return !self.voiceMode && !self.bar.active && !self.confirmPanel.isVisible;
}
#endif
