// A response or persistent in-place brief is selectable rich text rendered natively via AppKit.
// Never parse HTML, load remote attachments, or make links auto-executable.
//
// Full-snapshot invariants:
// - Rust (`TaskLedger`) is the sole source of truth for brief/checklist content and verification ticks.
// - Monotonic `(briefSessionGen, briefDisplayRev)` reject late/out-of-order updates after session clear.
// - Updating the same `brief_id` reuses the existing NSPanel/NSScrollView/NSTextView in place,
//   preserving scroll offset, text selection, and collapse state without stealing keyboard focus.

- (void)positionAnswer:(NSRect)bar {
    NSPanel *panel = self.answerPanel;
    if (!panel) return;
    if (self.briefPersistent) {
        [self positionBriefPanelWithAnchor:self.briefAnchor ?: @"auto"];
        return;
    }
    NSRect safe = NSInsetRect((self.floatingPanel.screen ?: NSScreen.mainScreen).visibleFrame, 12, 12);
    CGFloat w = NSWidth(panel.frame), h = NSHeight(panel.frame);
    CGFloat gap = self.bar.islandMode ? 6 : (self.bar.active ? 38 : 4);
    CGFloat x = MIN(MAX(NSMinX(safe), round(NSMidX(bar) - w / 2)), NSMaxX(safe) - w);
    CGFloat below = NSMinY(bar) - gap - h, above = NSMaxY(bar) + gap;
    CGFloat y = below;
    if (y < NSMinY(safe)) y = above;
    if (y + h > NSMaxY(safe)) y = below;
    [panel setFrameOrigin:NSMakePoint(x, MIN(MAX(y, NSMinY(safe)), NSMaxY(safe) - h))];
    [self syncPillGeometryCache];
}

- (void)positionBriefPanelWithAnchor:(NSString *)anchor {
    NSPanel *panel = self.answerPanel;
    if (!panel) return;
    NSScreen *screen = self.floatingPanel.screen ?: NSScreen.mainScreen;
    NSRect safe = NSInsetRect(screen.visibleFrame, 18, 18);
    CGFloat w = NSWidth(panel.frame), h = NSHeight(panel.frame);
    CGFloat x;
    if ([anchor isEqualToString:@"left"]) {
        x = NSMinX(safe) + 8;
    } else if ([anchor isEqualToString:@"right"]) {
        x = NSMaxX(safe) - w - 8;
    } else {
        double rect[4];
        NSRect avoid = doudive_callout_avoid_rect(rect) ? NSMakeRect(rect[0], rect[1], rect[2], rect[3])
            : NSInsetRect((NSRect){NSEvent.mouseLocation, NSZeroSize}, -40, -40);
        NSRect left = NSMakeRect(NSMinX(safe)+8, NSMaxY(safe)-72-h, w, h);
        NSRect right = NSMakeRect(NSMaxX(safe)-w-8, NSMinY(left), w, h);
        NSRect l = NSIntersectionRect(avoid, left), r = NSIntersectionRect(avoid, right);
        x = NSWidth(r)*NSHeight(r) > NSWidth(l)*NSHeight(l) ? NSMinX(left) : NSMinX(right);
    }
    CGFloat topLimit = NSMaxY(safe) - 72;
    CGFloat y = MAX(NSMinY(safe), topLimit - h);
    [panel setFrameOrigin:NSMakePoint(round(MIN(MAX(x, NSMinX(safe)), NSMaxX(safe) - w)), round(y))];
    [self syncPillGeometryCache];
}

- (void)dismissAnswer:(id)sender {
    // User clicking close (sender != nil) marks the persistent brief collapsed inside the same
    // session so it can be reopened via `reopenAnswer:`; background refreshes keep it collapsed.
    if (sender != nil && self.briefPersistent) {
        self.briefCollapsedByUser = YES;
    }
    [self.answerProgressTimer invalidate];
    self.answerProgressTimer = nil;
    self.answerProgressFill = nil;
    NSPanel *panel = self.answerPanel;
    self.answerPanel = nil;
    self.answerTextView = nil;
    self.answerScrollView = nil;
    self.answerTitleLabel = nil;
    self.answerBodyPane = nil;
    self.answerGlassView = nil;
    self.answerHeaderDivider = nil;
    self.answerHeaderBadge = nil;
    self.answerCopyBtn = nil;
    self.answerCloseBtn = nil;
    self.briefControls = nil;
    self.briefButtons = nil;
    self.applySelection = nil;
    self.briefActionContext = nil;
    [panel orderOut:nil];
    [self syncPillGeometryCache];
}

- (void)clearSessionBriefAndAnswers:(uint64_t)newSessionGen {
    if (newSessionGen > self.briefSessionGen) {
        self.briefSessionGen = newSessionGen;
    } else {
        self.briefSessionGen += 1;
    }
    self.briefDisplayRev = 0;
    self.lastAnswer = nil;
    self.lastBriefJson = nil;
    self.currentBriefId = nil;
    self.briefBoundBundleId = nil;
    self.briefAnchor = @"auto";
    self.briefPersistent = NO;
    self.briefCollapsedByUser = NO;
    self.briefSnapshotCollapsed = NO;
    self.briefHiddenByAppSwitch = NO;
    self.answerVersion++;
    [self dismissAnswer:nil];
    doudive_skydive_canvas_clear();
}

- (void)ensureBriefAppSwitchObserver {
    if (self.briefAppSwitchObserver) return;
    __weak typeof(self) weak = self;
    self.briefAppSwitchObserver = [NSWorkspace.sharedWorkspace.notificationCenter
        addObserverForName:NSWorkspaceDidActivateApplicationNotification
                    object:nil
                     queue:NSOperationQueue.mainQueue
                usingBlock:^(NSNotification *note) {
        __strong typeof(self) s = weak;
        if (!s || !s.briefPersistent || !s.briefBoundBundleId.length) return;
        NSRunningApplication *app = note.userInfo[NSWorkspaceApplicationKey];
        NSString *bid = app.bundleIdentifier ?: @"";
        if (!bid.length || [bid isEqualToString:NSBundle.mainBundle.bundleIdentifier]) return;
        BOOL related = [bid isEqualToString:s.briefBoundBundleId]
            || ([s.briefBoundBundleId isEqualToString:@"com.tencent.xinWeChat"] && [bid isEqualToString:@"com.microsoft.Word"])
            || ([s.briefBoundBundleId isEqualToString:@"com.microsoft.Word"] && [bid isEqualToString:@"com.tencent.xinWeChat"]);
        if (!related && s.answerPanel.visible) {
            s.briefHiddenByAppSwitch = YES;
            [s.answerPanel orderOut:nil];
            [s syncPillGeometryCache];
        } else if (related && s.briefHiddenByAppSwitch && !s.briefCollapsedByUser && s.answerPanel) {
            s.briefHiddenByAppSwitch = NO;
            [s.answerPanel orderFrontRegardless];
            [s syncPillGeometryCache];
        }
    }];
}

- (void)scheduleAnswerAutoHideForVersion:(NSUInteger)version delay:(double)seconds {
    [self.answerProgressTimer invalidate];
    self.answerProgressTimer = nil;
    if (self.briefPersistent) return;
    self.answerAutoHideTotal = MAX(1.0, seconds);
    self.answerAutoHideRemaining = self.answerAutoHideTotal;
    __weak typeof(self) weak = self;
    self.answerProgressTimer = [NSTimer scheduledTimerWithTimeInterval:0.2 repeats:YES block:^(NSTimer *timer) {
        __strong typeof(self) s = weak;
        if (!s || s.answerVersion != version || !s.answerPanel || s.briefPersistent) {
            [timer invalidate];
            return;
        }
        NSRect hot = NSInsetRect(s.answerPanel.frame, -8, -8);
        BOOL hovered = NSPointInRect(NSEvent.mouseLocation, hot);
        if (!hovered) {
            s.answerAutoHideRemaining = MAX(0.0, s.answerAutoHideRemaining - 0.2);
        }
        if (s.answerProgressFill && s.answerProgressFill.superview) {
            CGFloat totalW = NSWidth(s.answerProgressFill.superview.bounds);
            CGFloat ratio = s.answerAutoHideTotal > 0 ? (s.answerAutoHideRemaining / s.answerAutoHideTotal) : 0;
            NSRect pf = s.answerProgressFill.frame;
            pf.size.width = round(totalW * MIN(1.0, MAX(0.0, ratio)));
            s.answerProgressFill.frame = pf;
            s.answerProgressFill.alphaValue = hovered ? 1.0 : 0.68;
        }
        if (s.answerAutoHideRemaining <= 0.01) {
            [timer invalidate];
            s.answerProgressTimer = nil;
            NSPanel *panel = s.answerPanel;
            [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
                ctx.duration = 0.22;
                panel.animator.alphaValue = 0.0;
            } completionHandler:^{
                if (s && s.answerVersion == version && s.answerPanel == panel && !s.briefPersistent) {
                    [s dismissAnswer:nil];
                }
            }];
        }
    }];
}

- (void)copyAnswer:(NSButton *)sender {
    NSString *visible = self.answerTextView ? self.answerTextView.string
        : (self.lastAnswer.length ? [self styledAnswer:self.lastAnswer].string : nil);
    if (!visible.length) return;
#ifdef DD_ANSWER_TEST_PASTEBOARD
    NSPasteboard *pb = DD_ANSWER_TEST_PASTEBOARD;
#else
    NSPasteboard *pb = NSPasteboard.generalPasteboard;
#endif
    [pb clearContents];
    if ([pb setString:visible forType:NSPasteboardTypeString]) {
        sender.image = DDSymbol(@"checkmark", 13, NSFontWeightMedium);
        sender.toolTip = @"已复制";
        if (self.briefPersistent) {
            // Never auto-dismiss a persistent brief after copying! Just restore icon gently.
            __weak NSButton *weakBtn = sender;
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.5 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
                if (weakBtn) {
                    weakBtn.image = DDSymbol(@"doc.on.doc", 13, NSFontWeightMedium);
                    weakBtn.toolTip = @"复制内容";
                }
            });
        } else {
            NSUInteger v = ++self.answerVersion;
            [self scheduleAnswerAutoHideForVersion:v delay:2.5];
        }
    }
}

- (void)reopenAnswer:(id)sender {
    (void)sender;
    if (self.lastBriefJson.length) {
        self.briefCollapsedByUser = NO;
        self.briefHiddenByAppSwitch = NO;
        [self.floatingPanel orderFrontRegardless];
        [self presentBriefFromJson:self.lastBriefJson forceReopen:YES];
        return;
    }
    if (!self.lastAnswer.length) {
        doudive_overlay_tip("本次会话还没有可查看的回答");
        return;
    }
    [self.floatingPanel orderFrontRegardless];
    [self displayAnswer:self.lastAnswer];
}

static NSString *DDStripTrailingSkydiveDot(NSString *raw) {
    NSString *s = [raw ?: @"" stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    while ([s hasSuffix:@"●"]) {
        s = [[s substringToIndex:s.length - 1] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
    }
    return s;
}

// Inline Markdown formatter for a single logical line (outside fenced code blocks).
// Renders `inline code` pills, **bold** (including padded **bold **), and readable [label](url) links.
static NSMutableAttributedString *DDStyleInlineMarkdown(NSString *line, NSFont *baseFont, NSColor *baseColor, NSParagraphStyle *para) {
    static NSRegularExpression *inlineCodeRe, *boldRe, *linkRe;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        inlineCodeRe = [NSRegularExpression regularExpressionWithPattern:@"`([^`\r\n]{1,240})`" options:0 error:nil];
        boldRe = [NSRegularExpression regularExpressionWithPattern:@"(?<![*\\\\])[*]{2}([^*\r\n]{1,180})[*]{2}(?![*])" options:0 error:nil];
        linkRe = [NSRegularExpression regularExpressionWithPattern:@"\\[([^\\]\r\n]{1,120})\\]\\((https?://[^)\\s]{1,240})\\)" options:0 error:nil];
    });
    NSDictionary *baseAttrs = @{
        NSFontAttributeName: baseFont,
        NSForegroundColorAttributeName: baseColor,
        NSParagraphStyleAttributeName: para
    };
    NSDictionary *codeAttrs = @{
        NSFontAttributeName: [NSFont monospacedSystemFontOfSize:MAX(11.5, baseFont.pointSize - 1.0) weight:NSFontWeightRegular],
        NSForegroundColorAttributeName: baseColor,
        NSBackgroundColorAttributeName: [DDColor(DDControl) colorWithAlphaComponent:0.65],
        NSParagraphStyleAttributeName: para
    };
    NSFont *boldFont = [NSFont systemFontOfSize:baseFont.pointSize weight:NSFontWeightSemibold];

    NSMutableAttributedString *out = [[NSMutableAttributedString alloc] init];
    NSArray<NSTextCheckingResult *> *codes = [inlineCodeRe matchesInString:line options:0 range:NSMakeRange(0, line.length)];
    NSUInteger cursor = 0;

    void (^appendProse)(NSString *) = ^(NSString *seg) {
        if (!seg.length) return;
        NSMutableAttributedString *part = [[NSMutableAttributedString alloc] initWithString:seg attributes:baseAttrs];
        NSArray<NSTextCheckingResult *> *links = [linkRe matchesInString:part.string options:0 range:NSMakeRange(0, part.length)];
        for (NSTextCheckingResult *hit in links.reverseObjectEnumerator) {
            NSString *label = [part.string substringWithRange:[hit rangeAtIndex:1]];
            NSAttributedString *styledLabel = [[NSAttributedString alloc] initWithString:label attributes:@{
                NSFontAttributeName: [NSFont systemFontOfSize:baseFont.pointSize weight:NSFontWeightMedium],
                NSForegroundColorAttributeName: DDAccent(),
                NSParagraphStyleAttributeName: para
            }];
            [part replaceCharactersInRange:hit.range withAttributedString:styledLabel];
        }
        NSArray<NSTextCheckingResult *> *bolds = [boldRe matchesInString:part.string options:0 range:NSMakeRange(0, part.length)];
        for (NSTextCheckingResult *hit in bolds.reverseObjectEnumerator) {
            NSString *innerText = [[part.string substringWithRange:[hit rangeAtIndex:1]]
                stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
            if (!innerText.length) {
                [part deleteCharactersInRange:hit.range];
            } else {
                NSAttributedString *styledBold = [[NSAttributedString alloc] initWithString:innerText attributes:@{
                    NSFontAttributeName: boldFont,
                    NSForegroundColorAttributeName: baseColor,
                    NSParagraphStyleAttributeName: para
                }];
                [part replaceCharactersInRange:hit.range withAttributedString:styledBold];
            }
        }
        [out appendAttributedString:part];
    };

    for (NSTextCheckingResult *hit in codes) {
        if (hit.range.location > cursor) {
            appendProse([line substringWithRange:NSMakeRange(cursor, hit.range.location - cursor)]);
        }
        NSString *code = [line substringWithRange:[hit rangeAtIndex:1]];
        NSString *padded = [NSString stringWithFormat:@" %@ ", code];
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:padded attributes:codeAttrs]];
        cursor = NSMaxRange(hit.range);
    }
    if (cursor < line.length) {
        appendProse([line substringFromIndex:cursor]);
    }
    return out;
}

static NSMutableAttributedString *DDStyleInlineMarkdownMultiline(NSString *text, NSFont *baseFont, NSColor *baseColor, NSParagraphStyle *para) {
    NSString *clean = [DDStripTrailingSkydiveDot(text) stringByReplacingOccurrencesOfString:@"\r\n" withString:@"\n"];
    NSMutableAttributedString *out = [[NSMutableAttributedString alloc] init];
    NSArray<NSString *> *lines = [clean componentsSeparatedByString:@"\n"];
    for (NSUInteger i = 0; i < lines.count; i++) {
        if (i > 0) {
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n" attributes:@{
                NSFontAttributeName: baseFont,
                NSParagraphStyleAttributeName: para
            }]];
        }
        [out appendAttributedString:DDStyleInlineMarkdown(lines[i], baseFont, baseColor, para)];
    }
    return out;
}

static NSString *DDChecklistBadgeForStatus(NSString *status) {
    if ([status isEqualToString:@"selected"]) return @"○ 已选";
    if ([status isEqualToString:@"in_progress"]) return @"🔄 进行中";
    if ([status isEqualToString:@"verified_in_draft"]) return @"✅ 稿内已核对";
    if ([status isEqualToString:@"saved_revision"]) return @"✅ 修订稿已保存";
    if ([status isEqualToString:@"send_confirmed"]) return @"✅ 发送已确认";
    if ([status isEqualToString:@"skipped"]) return @"⊘ 保持原样";
    if ([status isEqualToString:@"cancelled"]) return @"⊘ 已取消";
    if ([status isEqualToString:@"needs_check"]) return @"⚠ 待核对";
    return @"○";
}

static NSString *DDCircledNumber(NSInteger n) {
    static NSArray<NSString *> *nums;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ nums = @[@"①", @"②", @"③", @"④", @"⑤", @"⑥", @"⑦", @"⑧", @"⑨"]; });
    if (n >= 1 && n <= (NSInteger)nums.count) return nums[n - 1];
    return [NSString stringWithFormat:@"%ld.", (long)n];
}

// Formats a Rust-authoritative `BriefSnapshot` dictionary into Skydive-inspired clean native
// typography: crisp accent section headings, high-contrast body, stable numbered checklist with
// verified status pills, pending question highlight, and bottom source references.
- (NSAttributedString *)styledBriefFromDict:(NSDictionary *)dict inkColor:(NSColor *)ink mutedColor:(NSColor *)muted {
    NSDictionary *style = [dict[@"style"] isKindOfClass:NSDictionary.class] ? dict[@"style"] : @{};
    CGFloat scale = [style[@"font_scale"] respondsToSelector:@selector(doubleValue)] ? [style[@"font_scale"] doubleValue] : 1.0;
    scale = MIN(1.6, MAX(0.8, scale));

    NSFont *headingFont = [NSFont systemFontOfSize:round(15.5 * scale * 2) / 2 weight:NSFontWeightSemibold];
    NSFont *bodyFont = [NSFont systemFontOfSize:round(15.0 * scale * 2) / 2 weight:NSFontWeightRegular];
    NSFont *itemFont = [NSFont systemFontOfSize:round(15.0 * scale * 2) / 2 weight:NSFontWeightMedium];
    NSFont *metaFont = [NSFont systemFontOfSize:round(12.5 * scale * 2) / 2 weight:NSFontWeightRegular];
    NSColor *accent = DDAccent();

    NSMutableParagraphStyle *hPara = [NSMutableParagraphStyle new];
    hPara.paragraphSpacingBefore = 10.0;
    hPara.paragraphSpacing = 4.5;
    hPara.lineSpacing = 3.5;

    NSMutableParagraphStyle *bPara = [NSMutableParagraphStyle new];
    bPara.lineSpacing = 6.0;
    bPara.paragraphSpacing = 7.0;

    NSMutableParagraphStyle *itemPara = [NSMutableParagraphStyle new];
    itemPara.lineSpacing = 5.0;
    itemPara.paragraphSpacing = 6.0;
    itemPara.firstLineHeadIndent = 2.0;
    itemPara.headIndent = 22.0;

    NSMutableAttributedString *out = [[NSMutableAttributedString alloc] init];
    void (^appendNewline)(void) = ^{
        if (out.length > 0) {
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:@"\n" attributes:@{ NSFontAttributeName: bodyFont }]];
        }
    };

    // Pending question renders directly under the single unified Liquid Glass title —
    // no redundant "待您确认" sub-heading, and full inline Markdown formatting (**bold** / `code`).
    NSDictionary *pq = [dict[@"pending_question"] isKindOfClass:NSDictionary.class] ? dict[@"pending_question"] : nil;
    if (pq) {
        NSString *qText = [pq[@"question"] isKindOfClass:NSString.class] ? pq[@"question"] : @"";
        if (qText.length) {
            appendNewline();
            [out appendAttributedString:DDStyleInlineMarkdownMultiline(qText, itemFont, ink, bPara)];
        }
    }

    // 1) Sections (accent headings + crisp body)
    NSArray *sections = [dict[@"sections"] isKindOfClass:NSArray.class] ? dict[@"sections"] : @[];
    for (id rawSec in sections) {
        if (![rawSec isKindOfClass:NSDictionary.class]) continue;
        NSString *heading = [rawSec[@"heading"] isKindOfClass:NSString.class] ? rawSec[@"heading"] : @"";
        NSString *body = [rawSec[@"body"] isKindOfClass:NSString.class] ? rawSec[@"body"] : @"";
        if (heading.length) {
            appendNewline();
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:heading attributes:@{
                NSFontAttributeName: headingFont,
                NSForegroundColorAttributeName: accent,
                NSParagraphStyleAttributeName: hPara
            }]];
        }
        if (body.length) {
            appendNewline();
            [out appendAttributedString:DDStyleInlineMarkdownMultiline(body, bodyFont, ink, bPara)];
        }
    }

    // 2) Checklist items with stable numbers and Rust-verified status badges
    NSArray *checklist = [dict[@"checklist"] isKindOfClass:NSArray.class] ? dict[@"checklist"] : @[];
    if (checklist.count > 0) {
        appendNewline();
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:@"任务与建议清单" attributes:@{
            NSFontAttributeName: headingFont,
            NSForegroundColorAttributeName: accent,
            NSParagraphStyleAttributeName: hPara
        }]];
        for (id rawItem in checklist) {
            if (![rawItem isKindOfClass:NSDictionary.class]) continue;
            NSInteger num = [rawItem[@"number"] respondsToSelector:@selector(integerValue)] ? [rawItem[@"number"] integerValue] : 1;
            NSString *label = [rawItem[@"label"] isKindOfClass:NSString.class] ? rawItem[@"label"] : @"";
            NSString *detail = [rawItem[@"detail"] isKindOfClass:NSString.class] ? rawItem[@"detail"] : @"";
            NSString *status = [rawItem[@"status"] isKindOfClass:NSString.class] ? rawItem[@"status"] : @"proposed";
            NSString *badge = DDChecklistBadgeForStatus(status);
            BOOL dimmed = [status isEqualToString:@"skipped"] || [status isEqualToString:@"cancelled"];
            NSColor *rowColor = dimmed ? muted : ink;
            NSColor *badgeColor = ([status isEqualToString:@"verified_in_draft"] || [status isEqualToString:@"saved_revision"] || [status isEqualToString:@"send_confirmed"])
                ? DDColor(DDSuccess)
                : ([status isEqualToString:@"in_progress"] ? accent : muted);
            appendNewline();
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:[NSString stringWithFormat:@"%@ ", DDCircledNumber(num)] attributes:@{
                NSFontAttributeName: itemFont,
                NSForegroundColorAttributeName: dimmed ? muted : accent,
                NSParagraphStyleAttributeName: itemPara
            }]];
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:label attributes:@{
                NSFontAttributeName: itemFont,
                NSForegroundColorAttributeName: rowColor,
                NSParagraphStyleAttributeName: itemPara
            }]];
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:[NSString stringWithFormat:@"  %@", badge] attributes:@{
                NSFontAttributeName: metaFont,
                NSForegroundColorAttributeName: badgeColor,
                NSParagraphStyleAttributeName: itemPara
            }]];
            if (detail.length) {
                [out appendAttributedString:[[NSAttributedString alloc] initWithString:[NSString stringWithFormat:@"\n%@", detail] attributes:@{
                    NSFontAttributeName: metaFont,
                    NSForegroundColorAttributeName: muted,
                    NSParagraphStyleAttributeName: itemPara
                }]];
            }
        }
    }

    // 4) Status note (e.g. "只读了当前页，未打开或修改文件" / local progress report)
    NSString *statusNote = [dict[@"status_note"] isKindOfClass:NSString.class] ? dict[@"status_note"] : @"";
    if (statusNote.length) {
        appendNewline();
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:statusNote attributes:@{
            NSFontAttributeName: metaFont,
            NSForegroundColorAttributeName: muted,
            NSParagraphStyleAttributeName: bPara
        }]];
    }

    // 5) Each link refers to a verified local source. Model text,
    // Markdown links and URLs never become active links.
    NSArray *sources=[dict[@"sources"] isKindOfClass:NSArray.class] ? dict[@"sources"] : @[];
    BOOL haveSource=NO;
    for (NSDictionary *src in sources) {
        if (![src isKindOfClass:NSDictionary.class] || ![src[@"label"] isKindOfClass:NSString.class] ||
            ![src[@"id"] isKindOfClass:NSString.class] || ![src[@"number"] isKindOfClass:NSNumber.class]) continue;
        if (!haveSource) {
            appendNewline();
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:@"依据  " attributes:@{
                NSFontAttributeName:metaFont,NSForegroundColorAttributeName:muted,NSParagraphStyleAttributeName:bPara}]];
        } else {
            [out appendAttributedString:[[NSAttributedString alloc] initWithString:@"   " attributes:@{NSFontAttributeName:metaFont}]];
        }
        haveSource=YES;
        NSString *caption=[NSString stringWithFormat:@"%@ %@",DDCircledNumber([src[@"number"] integerValue]),src[@"label"]];
        NSMutableDictionary *attributes=[@{NSFontAttributeName:metaFont,NSForegroundColorAttributeName:muted,
            NSParagraphStyleAttributeName:bPara} mutableCopy];
        if (![dict[@"pending_question"] isKindOfClass:NSDictionary.class] && dict[@"task_id"]) {
            NSDictionary *binding=@{@"session_gen":dict[@"session_gen"] ?: @0, @"task_id":dict[@"task_id"],
                @"display_rev":dict[@"display_rev"] ?: @0,@"list_rev":dict[@"list_rev"] ?: @0,@"source_id":src[@"id"]};
            attributes[@"DoudiveSourceBinding"]=binding;
            attributes[NSLinkAttributeName]=[NSString stringWithFormat:@"doudive-source:%@/%@/%@",binding[@"session_gen"],binding[@"display_rev"],src[@"number"]];
            attributes[NSToolTipAttributeName]=[src[@"rect"] isKindOfClass:NSArray.class] ? @"在屏幕上指出这条依据" : @"查看对应段落";
            attributes[NSForegroundColorAttributeName]=accent;
        }
        [out appendAttributedString:[[NSAttributedString alloc] initWithString:caption attributes:attributes]];
    }

    return out;
}

- (BOOL)textView:(NSTextView *)view clickedOnLink:(id)link atIndex:(NSUInteger)index {
    // Always consume locally. Only accept the exact binding rendered in this
    // revision. Never hand an arbitrary URL to NSWorkspace.
    if (view!=self.answerTextView || !self.answerPanel.visible || !self.briefPersistent ||
        index>=view.textStorage.length || ![link isKindOfClass:NSString.class]) return YES;
    NSDictionary *attrs=[view.textStorage attributesAtIndex:index effectiveRange:NULL];
    NSDictionary *event=attrs[@"DoudiveSourceBinding"];
    if (!event || ![link isEqual:attrs[NSLinkAttributeName]]) return YES;
    NSData *data=[NSJSONSerialization dataWithJSONObject:event options:0 error:nil];
    NSString *json=[[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    DoudiveCallbacks cb=doudive_get_callbacks();
    if (cb.on_brief_action && json.length) cb.on_brief_action(json.UTF8String);
    return YES;
}

- (void)sendBriefSelection:(NSButton *)sender {
    if (!self.answerPanel.visible || sender.window != self.answerPanel || !sender.enabled
        || !self.briefActionContext || !sender.superview) return;
    NSMutableArray *ids = [NSMutableArray array];
    if (sender == self.applySelection) {
        for (NSButton *button in self.briefButtons) {
            if (button.state == NSControlStateValueOn) [ids addObject:button.identifier];
        }
    } else if ([self.briefButtons containsObject:sender] && [sender isKindOfClass:DDBriefChoice.class]) {
        [ids addObject:((DDBriefChoice *)sender).optionID];
    }
    if (!ids.count) return;
    NSMutableDictionary *event = self.briefActionContext.mutableCopy;
    event[@"ids"] = ids;
    NSData *payload = [NSJSONSerialization dataWithJSONObject:event options:0 error:nil];
    NSString *json = [[NSString alloc] initWithData:payload encoding:NSUTF8StringEncoding];
    DoudiveCallbacks cb = doudive_get_callbacks();
    if (cb.on_brief_action && json.length) cb.on_brief_action(json.UTF8String);
}

- (void)briefItemToggled:(NSButton *)sender {
    if (![self.briefButtons containsObject:sender]) return;
    NSInteger n = 0;
    for (NSButton *button in self.briefButtons) if (button.state == NSControlStateValueOn) ++n;
    self.applySelection.enabled = n != 0;
    self.applySelection.title = n ? [NSString stringWithFormat:@"修改所选 %ld 项", (long)n] : @"修改所选项";
}

static CGFloat DDBriefRowHeight(NSDictionary *item, BOOL question, CGFloat width, CGFloat scale) {
    if (question || ![item[@"detail"] isKindOfClass:NSString.class] || ![item[@"detail"] length]) return ceil(45*scale);
    NSFont *font = [NSFont systemFontOfSize:12*scale];
    NSRect rect = [item[@"detail"] boundingRectWithSize:NSMakeSize(width-42, CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading
        attributes:@{NSFontAttributeName:font} context:nil];
    return ceil(40*scale + NSHeight(rect) + 4);
}

// The footer stays in view while the explanation above it scrolls. Its own
// scroll view keeps any number of choices reachable in a small window.
- (void)installBriefControls:(NSDictionary *)dict options:(NSArray *)items
                     frame:(NSRect)frame question:(BOOL)isQuestion scale:(CGFloat)scale {
    NSMutableSet *selected = [NSMutableSet set];
    if (!isQuestion && [self.briefActionContext[@"list_rev"] isEqual:dict[@"list_rev"]]
        && [self.briefActionContext[@"task_id"] isEqual:dict[@"task_id"]]) {
        for (NSButton *b in self.briefButtons) if (b.state == NSControlStateValueOn && b.identifier) [selected addObject:b.identifier];
    }
    [self.briefControls removeFromSuperview];
    self.briefButtons = nil;
    self.applySelection = nil;
    self.briefControls = nil;
    self.briefActionContext = nil;
    if (!items.count) return;
    NSDictionary *q = isQuestion ? dict[@"pending_question"] : nil;
    NSMutableDictionary *context = [@{@"session_gen":dict[@"session_gen"] ?: @0,
        @"task_id":q[@"task_id"] ?: dict[@"task_id"] ?: @0,
        @"display_rev":dict[@"display_rev"] ?: @0, @"list_rev":dict[@"list_rev"] ?: @0} mutableCopy];
    if (q) context[@"question_id"] = q[@"question_id"] ?: @0;
    self.briefActionContext = context;
    DDPane *container = DDPanel(self.answerBodyPane, frame, nil, 0);
    self.briefControls = container;
    CGFloat width = NSWidth(frame);
    BOOL darkSurface = DDDark(self.answerPanel.appearance ?: NSApp.effectiveAppearance);
    NSView *hairline = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, width, 0.5)];
    hairline.wantsLayer = YES;
    hairline.layer.backgroundColor = darkSurface
        ? [[NSColor whiteColor] colorWithAlphaComponent:0.14].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:0.10].CGColor;
    [container addSubview:hairline];

    NSColor *hintInk = darkSurface
        ? [NSColor colorWithSRGBRed:0.78 green:0.82 blue:0.88 alpha:0.78]
        : [NSColor colorWithSRGBRed:0.32 green:0.36 blue:0.44 alpha:0.82];
    CGFloat y = 0;
    CGFloat listHeight = MAX(42.0, NSHeight(frame) - (isQuestion ? 36.0 : 74.0));
    DDText(container, isQuestion ? @"点击选择，或说出序号" : @"勾选要修改的项目", NSMakeRect(0, 10, width, 18),
        12.5, NSFontWeightMedium, hintInk);
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 34, width, listHeight)];
    scroll.drawsBackground = NO;
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.scrollerStyle = NSScrollerStyleOverlay;
    DDPane *rows = [[DDPane alloc] initWithFrame:NSMakeRect(0,0,width,listHeight)];
    NSMutableArray *buttons = [NSMutableArray array];
    for (NSDictionary *item in items) {
        NSUInteger idx = buttons.count;
        NSString *label = item[@"label"];
        NSButton *button;
        if (isQuestion) {
            DDBriefChoice *choice = [[DDBriefChoice alloc] initWithFrame:NSZeroRect];
            choice.optionID = item[@"id"];
            choice.ordinal = idx + 1;
            choice.title = label;
            choice.target = self;
            choice.action = @selector(sendBriefSelection:);
            if (idx < 9) {
                choice.keyEquivalent = [NSString stringWithFormat:@"%lu", (unsigned long)idx+1];
                choice.keyEquivalentModifierMask = NSEventModifierFlagCommand;
            }
            [choice setAccessibilityLabel:[NSString stringWithFormat:@"选项 %lu，%@", (unsigned long)idx+1, label]];
            button = choice;
        } else {
            button = [NSButton checkboxWithTitle:[NSString stringWithFormat:@"%@  %@", item[@"number"], label]
                target:self action:@selector(briefItemToggled:)];
            button.identifier = item[@"id"];
            button.lineBreakMode = NSLineBreakByTruncatingMiddle;
            button.state = [selected containsObject:item[@"id"]] ? NSControlStateValueOn : NSControlStateValueOff;
        }
        button.font = [NSFont systemFontOfSize:(isQuestion ? 14.0 : 13.5)*scale weight:NSFontWeightMedium];
        button.toolTip = label;
        CGFloat rowH = DDBriefRowHeight(item, isQuestion, width, scale);
        CGFloat buttonH = ceil((isQuestion ? 39 : 32)*scale);
        button.frame = NSMakeRect(0, y + 1, width, buttonH);
        [rows addSubview:button];
        if (!isQuestion && [item[@"detail"] isKindOfClass:NSString.class] && [item[@"detail"] length]) {
            [button setAccessibilityHelp:item[@"detail"]];
            DDWrap(rows, item[@"detail"], NSMakeRect(26,y+buttonH,width-34,rowH-buttonH-6), 12*scale);
        }
        y += rowH;
        [buttons addObject:button];
    }
    self.briefButtons = buttons;
    [rows setFrameSize:NSMakeSize(width, MAX(y, listHeight))];
    scroll.documentView = rows;
    [container addSubview:scroll];
    if (!isQuestion) {
        DDText(container, @"另存修订稿，不发送", NSMakeRect(0, NSHeight(frame)-31, width-158, 22), 12.5, NSFontWeightRegular, hintInk);
        DDButton *apply = [[DDButton alloc] initWithFrame:NSMakeRect(width-148,NSHeight(frame)-36,148,33)];
        apply.target = self;
        apply.action = @selector(sendBriefSelection:);
        apply.title = @"修改所选项";
        [container addSubview:apply];
        self.applySelection = apply;
        [self briefItemToggled:buttons.firstObject];
    }
}

- (void)presentBriefFromJson:(NSString *)jsonStr forceReopen:(BOOL)forceReopen {
    if (!jsonStr.length) return;
    NSData *data = [jsonStr dataUsingEncoding:NSUTF8StringEncoding];
    if (!data) return;
    id parsed = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (![parsed isKindOfClass:NSDictionary.class]) return;
    NSDictionary *dict = (NSDictionary *)parsed;

    uint64_t sgen = [dict[@"session_gen"] respondsToSelector:@selector(unsignedLongLongValue)]
        ? [dict[@"session_gen"] unsignedLongLongValue] : 0;
    uint64_t drev = [dict[@"display_rev"] respondsToSelector:@selector(unsignedLongLongValue)]
        ? [dict[@"display_rev"] unsignedLongLongValue] : 0;

    // Monotonic session & display guards: drop late updates from cleared sessions or older revisions!
    if (sgen < self.briefSessionGen) return;
    if (!forceReopen && sgen == self.briefSessionGen && drev > 0 && drev <= self.briefDisplayRev) return;

    self.briefSessionGen = sgen;
    if (drev > 0) self.briefDisplayRev = drev;
    self.lastBriefJson = jsonStr;

    NSString *briefId = [dict[@"brief_id"] isKindOfClass:NSString.class] ? dict[@"brief_id"] : @"brief_default";
    NSString *title = [dict[@"title"] isKindOfClass:NSString.class] ? dict[@"title"] : @"Doudive 简报";
    BOOL ephemeral = [dict[@"ephemeral"] respondsToSelector:@selector(boolValue)] ? [dict[@"ephemeral"] boolValue] : NO;
    BOOL collapsed = [dict[@"collapsed"] respondsToSelector:@selector(boolValue)] ? [dict[@"collapsed"] boolValue] : NO;
    BOOL explicitReopen = [dict[@"reopen"] respondsToSelector:@selector(boolValue)] ? [dict[@"reopen"] boolValue] : NO;
    NSString *boundBundle = [dict[@"bound_bundle_id"] isKindOfClass:NSString.class] ? dict[@"bound_bundle_id"] : nil;
    NSDictionary *style = [dict[@"style"] isKindOfClass:NSDictionary.class] ? dict[@"style"] : @{};
    NSString *theme = [style[@"theme"] isKindOfClass:NSString.class] ? style[@"theme"] : @"auto";
    NSString *anchor = [style[@"anchor"] isKindOfClass:NSString.class] ? style[@"anchor"] : @"auto";

    self.briefPersistent = !ephemeral;
    self.briefBoundBundleId = boundBundle;
    self.briefAnchor = anchor;
    if (collapsed && !forceReopen) {
        self.briefCollapsedByUser = YES;
        self.briefSnapshotCollapsed = YES;
        if (self.answerPanel.visible) {
            [self.answerPanel orderOut:nil];
            [self syncPillGeometryCache];
        }
        return;
    }
    // Distinguish explicit reopen (menu click, `reopen: true`, or snapshot transitioning from
    // collapsed -> open) from background progress updates after a local close-button collapse!
    BOOL shouldReopen = forceReopen || explicitReopen || self.briefSnapshotCollapsed;
    self.briefSnapshotCollapsed = NO;
    if (shouldReopen) {
        self.briefCollapsedByUser = NO;
        self.briefHiddenByAppSwitch = NO;
    }

    BOOL darkSurface = [theme isEqualToString:@"dark"]
        ? YES
        : ([theme isEqualToString:@"light"] ? NO : DDDark(NSApp.effectiveAppearance));
    NSAppearance *forcedApp = [NSAppearance appearanceNamed:darkSurface ? NSAppearanceNameVibrantDark : NSAppearanceNameVibrantLight];
    NSColor *inkColor = darkSurface
        ? [NSColor colorWithSRGBRed:0.98 green:0.99 blue:1.00 alpha:0.96]
        : [NSColor colorWithSRGBRed:0.08 green:0.09 blue:0.12 alpha:0.95];
    NSColor *mutedColor = darkSurface
        ? [NSColor colorWithSRGBRed:0.78 green:0.82 blue:0.88 alpha:0.78]
        : [NSColor colorWithSRGBRed:0.32 green:0.36 blue:0.44 alpha:0.82];
    NSColor *warnBadgeColor = darkSurface
        ? [NSColor colorWithSRGBRed:0.98 green:0.75 blue:0.14 alpha:1.0]
        : [NSColor colorWithSRGBRed:0.85 green:0.47 blue:0.02 alpha:1.0];
    CGColorRef dividerCg = darkSurface
        ? [[NSColor whiteColor] colorWithAlphaComponent:0.14].CGColor
        : [[NSColor blackColor] colorWithAlphaComponent:0.10].CGColor;

    NSDictionary *question = [dict[@"pending_question"] isKindOfClass:NSDictionary.class] ? dict[@"pending_question"] : nil;
    NSArray *rawControls = question ? question[@"options"] : dict[@"checklist"];
    NSMutableArray *items = [NSMutableArray array];
    if ([rawControls isKindOfClass:NSArray.class]) for (NSDictionary *item in rawControls) {
        if (![item isKindOfClass:NSDictionary.class] || ![item[@"label"] isKindOfClass:NSString.class]
            || ![item[@"id"] isKindOfClass:NSString.class] || ![item[@"id"] length] || ![item[@"label"] length]) continue;
        if (!question && (![@[@"rewrite", @"format_bold", @"format_other"] containsObject:item[@"kind"]]
            || ![item[@"status"] isEqual:@"proposed"] || ![item[@"doc_target"] isKindOfClass:NSString.class]
            || ![item[@"paragraph"] isKindOfClass:NSNumber.class])) continue;
        [items addObject:item];
    }
    NSAttributedString *styled = [self styledBriefFromDict:dict inkColor:inkColor mutedColor:mutedColor];
    self.lastAnswer = styled.string;
    // Keep the full copyable answer, with only one visible row per action.
    if (!question && items.count) {
        NSMutableDictionary *display = [dict mutableCopy];
        NSMutableArray *readOnly = [rawControls mutableCopy];
        [readOnly removeObjectsInArray:items];
        display[@"checklist"] = readOnly;
        styled = [self styledBriefFromDict:display inkColor:inkColor mutedColor:mutedColor];
    }

    // If the user locally collapsed this brief in-session, store the latest snapshot without popping back up.
    if (self.briefCollapsedByUser && !shouldReopen) {
        if (self.answerTextView) {
            [self.answerTextView.textStorage setAttributedString:styled];
        }
        return;
    }
    if (self.confirmPanel.visible || !self.floatingPanel.visible) return;
    doudive_skydive_canvas_clear_text_overlays();
    [self ensureBriefAppSwitchObserver];

    NSScreen *screen = self.floatingPanel.screen ?: NSScreen.mainScreen;
    CGFloat width = MIN(480.0, MAX(360.0, NSWidth(screen.visibleFrame) - 40.0));
    CGFloat padX = 24.0;
    CGFloat padY = 20.0;
    CGFloat innerW = width - padX * 2.0;
    CGFloat contentWidth = innerW;
    NSRect inkRect = [styled boundingRectWithSize:NSMakeSize(contentWidth - 8.0, CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading];
    CGFloat textHeight = MAX(32.0, ceil(NSHeight(inkRect)) + 16.0);
    CGFloat scale = [style[@"font_scale"] respondsToSelector:@selector(doubleValue)] ?
        MAX(1, MIN(1.45,[style[@"font_scale"] doubleValue])) : 1;
    CGFloat maxH = MIN(680.0, floor(NSHeight(screen.visibleFrame) * 0.74));
    CGFloat rowsH = 0;
    for (NSDictionary *item in items) rowsH += DDBriefRowHeight(item, question != nil, innerW, scale);
    CGFloat controlsH = items.count ? MIN(rowsH + (question ? 38.0 : 74.0), MAX(168.0, floor(maxH * 0.56))) : 0.0;
    CGFloat controlsGap = items.count ? 12.0 : 0.0;
    CGFloat headerH = 26.0;
    CGFloat dividerY = padY + headerH + 12.0;
    CGFloat contentTopY = dividerY + 12.0;
    CGFloat viewport = MIN(textHeight, MIN(520.0, MAX(44.0, maxH - contentTopY - controlsGap - controlsH - padY)));
    CGFloat desiredH = ceil(contentTopY + viewport + controlsGap + controlsH + padY);
    NSRect scrollFrame = NSMakeRect(padX - 4.0, contentTopY, innerW + 8.0, viewport);
    NSRect controlsFrame = NSMakeRect(padX, contentTopY + viewport + controlsGap, innerW, controlsH);
    CGFloat titleX = question ? (padX + 26.0) : padX;
    CGFloat titleW = MAX(80.0, width - titleX - 80.0);

    // IN-PLACE REUSE: preserve scroll offset and text selection when updating the same brief!
    if (self.answerPanel && self.answerTextView && self.answerScrollView && self.answerGlassView
        && [self.currentBriefId isEqualToString:briefId]) {
        [self.answerProgressTimer invalidate];
        self.answerProgressTimer = nil;
        if (self.answerProgressFill) self.answerProgressFill.hidden = YES;

        BOOL newQuestion = question && ![question[@"question_id"] isEqual:self.briefActionContext[@"question_id"]];
        NSPoint savedScroll = newQuestion ? NSZeroPoint : self.answerScrollView.contentView.bounds.origin;
        NSArray<NSValue *> *savedSel = newQuestion ? @[] : [self.answerTextView.selectedRanges copy];

        self.answerPanel.appearance = forcedApp;
        self.answerTitleLabel.stringValue = title;
        self.answerTitleLabel.textColor = inkColor;
        self.answerTitleLabel.frame = NSMakeRect(titleX, padY, titleW, headerH);
        if (self.answerHeaderBadge) {
            self.answerHeaderBadge.hidden = (question == nil);
            self.answerHeaderBadge.contentTintColor = warnBadgeColor;
        }
        if (self.answerHeaderDivider) {
            self.answerHeaderDivider.frame = NSMakeRect(padX, dividerY, innerW, 0.5);
            self.answerHeaderDivider.layer.backgroundColor = dividerCg;
        }

        [self.answerTextView.textStorage setAttributedString:styled];

        // Resize gently if needed while preserving scroll & selection.
        NSRect frame = self.answerPanel.frame;
        if (fabs(frame.size.height - desiredH) > 4.0 || fabs(frame.size.width - width) > 4.0) {
            frame.size = NSMakeSize(width, desiredH);
            [self.answerPanel setFrame:frame display:YES];
            self.answerGlassView.frame = NSMakeRect(0, 0, width, desiredH);
            self.answerBodyPane.frame = NSMakeRect(0, 0, width, desiredH);
            self.answerCopyBtn.frame = NSMakeRect(width - 70.0, 14.0, 26.0, 26.0);
            self.answerCloseBtn.frame = NSMakeRect(width - 38.0, 14.0, 26.0, 26.0);
        }
        self.answerScrollView.frame = scrollFrame;
        [self.answerTextView setFrameSize:NSMakeSize(contentWidth, MAX(viewport, textHeight))];
        [self installBriefControls:dict options:items frame:controlsFrame question:question != nil scale:scale];

        // Restore selection clamped to new string bounds
        NSUInteger newLen = self.answerTextView.string.length;
        NSMutableArray<NSValue *> *clampedSel = [NSMutableArray array];
        for (NSValue *v in savedSel) {
            NSRange r = v.rangeValue;
            if (r.location <= newLen) {
                r.length = MIN(r.length, newLen - r.location);
                [clampedSel addObject:[NSValue valueWithRange:r]];
            }
        }
        if (clampedSel.count > 0) {
            [self.answerTextView setSelectedRanges:clampedSel];
        }
        CGFloat maxScrollY = MAX(0.0, NSHeight(self.answerTextView.frame) - NSHeight(self.answerScrollView.contentView.bounds));
        savedScroll.y = MIN(MAX(0.0, savedScroll.y), maxScrollY);
        [self.answerScrollView.contentView scrollToPoint:savedScroll];
        [self.answerScrollView reflectScrolledClipView:self.answerScrollView.contentView];

        [self positionBriefPanelWithAnchor:anchor];
        if (!self.answerPanel.visible && !self.briefHiddenByAppSwitch) {
            [self.answerPanel orderFrontRegardless];
        }
        [self syncPillGeometryCache];
        return;
    }

    // Build a new persistent unified Apple Liquid Glass brief/question panel.
    [self dismissAnswer:nil];
    self.currentBriefId = briefId;
    self.briefPersistent = !ephemeral;
    self.answerVersion++;

    NSRect frame = NSMakeRect(0, 0, width, desiredH);
    DoudiveFloatingPanel *panel = [[DoudiveFloatingPanel alloc] initWithContentRect:frame
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.title = title;
    panel.appearance = forcedApp;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.hidesOnDeactivate = NO;
    // Interactive ask_user/brief sits cleanly above read-only Skydive platters (+2) and below high-risk confirm (+4).
    panel.level = NSFloatingWindowLevel + 3;
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.hasShadow = !DDHasNativeLiquidGlass();
    panel.movableByWindowBackground = YES;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary;

    DDGlassCardHost *body = [[DDGlassCardHost alloc] initWithFrame:frame];
    body.tint = nil;
    body.stroke = nil;

    NSImageView *badge = DDIcon(body, @"questionmark.circle.fill", NSMakeRect(padX, padY + 3.0, 20.0, 20.0), 17.0, warnBadgeColor);
    badge.hidden = (question == nil);

    NSTextField *titleLbl = DDText(body, title, NSMakeRect(titleX, padY, titleW, headerH), 20.0, NSFontWeightSemibold, inkColor);

    NSButton *copyBtn = DDMakeGlassMicroButton(
        NSMakeRect(width - 70.0, 14.0, 26.0, 26.0), @"doc.on.doc", @"复制内容", mutedColor, darkSurface, 0.12, self, @selector(copyAnswer:));
    copyBtn.alphaValue = 0.0;
    [body addSubview:copyBtn];

    NSButton *closeBtn = DDMakeGlassMicroButton(
        NSMakeRect(width - 38.0, 14.0, 26.0, 26.0), @"xmark", @"收起", inkColor, darkSurface, 0.14, self, @selector(dismissAnswer:));
    closeBtn.alphaValue = 0.42;
    [body addSubview:closeBtn];

    __weak NSButton *wCopy = copyBtn;
    __weak NSButton *wClose = closeBtn;
    body.onHoverChanged = ^(BOOL hovering) {
        [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
            ctx.duration = 0.15;
            wCopy.animator.alphaValue = hovering ? 0.95 : 0.0;
            wClose.animator.alphaValue = hovering ? 1.0 : 0.42;
        }];
    };

    NSView *divider = [[NSView alloc] initWithFrame:NSMakeRect(padX, dividerY, innerW, 0.5)];
    divider.wantsLayer = YES;
    divider.layer.backgroundColor = dividerCg;
    [body addSubview:divider];

    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:scrollFrame];
    scroll.drawsBackground = NO;
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.scrollerStyle = NSScrollerStyleOverlay;

    NSTextView *value = [[NSTextView alloc] initWithFrame:NSMakeRect(0, 0, contentWidth, textHeight)];
    value.editable = NO;
    value.selectable = YES;
    value.richText = YES;
    value.drawsBackground = NO;
    value.textContainerInset = NSMakeSize(0, 2);
    value.textContainer.lineFragmentPadding = 4;
    value.textContainer.widthTracksTextView = YES;
    value.verticallyResizable = YES;
    value.autoresizingMask = NSViewWidthSizable;
    [value.textStorage setAttributedString:styled];
    value.delegate = self;
    value.linkTextAttributes = @{NSForegroundColorAttributeName: DDAccent(), NSUnderlineStyleAttributeName: @(NSUnderlineStyleSingle)};
    [value setAccessibilityLabel:@"原位简报与清单"];
    scroll.documentView = value;
    [body addSubview:scroll];

    NSView *glass = DDMakeLiquidGlassContainer(frame, 24.0, YES, body, darkSurface);
    panel.contentView = glass;
    self.answerPanel = panel;
    self.answerGlassView = glass;
    self.answerBodyPane = body;
    self.answerHeaderDivider = divider;
    self.answerHeaderBadge = badge;
    self.answerCopyBtn = copyBtn;
    self.answerCloseBtn = closeBtn;
    self.answerTitleLabel = titleLbl;
    self.answerScrollView = scroll;
    self.answerTextView = value;
    self.answerProgressFill = nil;

    [self installBriefControls:dict options:items frame:controlsFrame question:question != nil scale:scale];
    [self positionBriefPanelWithAnchor:anchor];
    [panel orderFrontRegardless];
    [self syncPillGeometryCache];
}

// Structured native Markdown renderer: headings, bullets, numbered lists,
// inline code pills, fenced code blocks, and bold emphasis. Safe & theme-aware.
- (NSAttributedString *)styledAnswer:(NSString *)text {
    NSString *clean = DDStripTrailingSkydiveDot([[text ?: @"" stringByReplacingOccurrencesOfString:@"\r\n" withString:@"\n"]
        stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet]);
    if (!clean.length) return [[NSAttributedString alloc] initWithString:@""];

    static NSRegularExpression *headingRe, *bulletRe, *orderedRe;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        headingRe = [NSRegularExpression regularExpressionWithPattern:@"^#{1,4}\\s+(.+)$" options:0 error:nil];
        bulletRe = [NSRegularExpression regularExpressionWithPattern:@"^(\\s*)[-*•]\\s+(.+)$" options:0 error:nil];
        orderedRe = [NSRegularExpression regularExpressionWithPattern:@"^(\\s*)(\\d+[\\.、])\\s*(.+)$" options:0 error:nil];
    });

    NSFont *bodyFont = [NSFont systemFontOfSize:15.0 weight:NSFontWeightRegular];
    NSFont *headingFont = [NSFont systemFontOfSize:17.0 weight:NSFontWeightSemibold];
    NSFont *codeBlockFont = [NSFont monospacedSystemFontOfSize:12.5 weight:NSFontWeightRegular];
    BOOL darkSurface = DDDark(NSApp.effectiveAppearance);
    NSColor *ink = darkSurface
        ? [NSColor colorWithSRGBRed:0.96 green:0.97 blue:0.99 alpha:0.95]
        : [NSColor colorWithSRGBRed:0.09 green:0.10 blue:0.13 alpha:0.94];
    NSColor *accent = DDAccent();
    NSColor *codeBg = [DDColor(DDControl) colorWithAlphaComponent:0.55];

    NSMutableParagraphStyle *bodyPara = [NSMutableParagraphStyle new];
    bodyPara.lineSpacing = 5.5;
    bodyPara.paragraphSpacing = 7.5;
    bodyPara.lineBreakMode = NSLineBreakByWordWrapping;

    NSMutableParagraphStyle *headingPara = [NSMutableParagraphStyle new];
    headingPara.lineSpacing = 4.0;
    headingPara.paragraphSpacingBefore = 6.0;
    headingPara.paragraphSpacing = 4.5;
    headingPara.lineBreakMode = NSLineBreakByWordWrapping;

    NSMutableParagraphStyle *codePara = [NSMutableParagraphStyle new];
    codePara.lineSpacing = 3.5;
    codePara.paragraphSpacing = 3.0;
    codePara.firstLineHeadIndent = 10.0;
    codePara.headIndent = 10.0;
    codePara.tailIndent = -8.0;
    codePara.lineBreakMode = NSLineBreakByCharWrapping;

    NSArray<NSString *> *lines = [clean componentsSeparatedByString:@"\n"];
    NSMutableAttributedString *result = [[NSMutableAttributedString alloc] init];
    BOOL inCodeBlock = NO;
    BOOL hasContent = NO;
    BOOL pendingGap = NO;

    for (NSString *rawLine in lines) {
        NSString *trimmed = [rawLine stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
        if ([trimmed hasPrefix:@"```"]) {
            inCodeBlock = !inCodeBlock;
            if (!inCodeBlock && hasContent) pendingGap = YES;
            continue;
        }
        if (inCodeBlock) {
            if (hasContent) {
                [result appendAttributedString:[[NSAttributedString alloc] initWithString:(pendingGap ? @"\n\n" : @"\n") attributes:@{
                    NSFontAttributeName: [NSFont systemFontOfSize:(pendingGap ? 5.0 : 12.0)],
                    NSParagraphStyleAttributeName: codePara
                }]];
            }
            NSString *codeLine = rawLine.length ? rawLine : @" ";
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:codeLine attributes:@{
                NSFontAttributeName: codeBlockFont,
                NSForegroundColorAttributeName: ink,
                NSBackgroundColorAttributeName: codeBg,
                NSParagraphStyleAttributeName: codePara
            }]];
            hasContent = YES;
            pendingGap = NO;
            continue;
        }
        if (!trimmed.length) {
            if (hasContent) pendingGap = YES;
            continue;
        }

        if (hasContent) {
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:(pendingGap ? @"\n\n" : @"\n") attributes:@{
                NSFontAttributeName: [NSFont systemFontOfSize:(pendingGap ? 6.0 : 13.5)],
                NSParagraphStyleAttributeName: bodyPara
            }]];
        }
        pendingGap = NO;

        NSRange fullRange = NSMakeRange(0, rawLine.length);
        NSTextCheckingResult *hMatch = [headingRe firstMatchInString:trimmed options:0 range:NSMakeRange(0, trimmed.length)];
        NSTextCheckingResult *bMatch = hMatch ? nil : [bulletRe firstMatchInString:rawLine options:0 range:fullRange];
        NSTextCheckingResult *oMatch = (hMatch || bMatch) ? nil : [orderedRe firstMatchInString:rawLine options:0 range:fullRange];

        if (hMatch) {
            NSString *title = [trimmed substringWithRange:[hMatch rangeAtIndex:1]];
            [result appendAttributedString:DDStyleInlineMarkdown(title, headingFont, accent, headingPara)];
        } else if (bMatch) {
            NSUInteger spaces = [bMatch rangeAtIndex:1].length;
            CGFloat level = MIN(2.0, floor((CGFloat)spaces / 2.0));
            NSMutableParagraphStyle *listPara = [NSMutableParagraphStyle new];
            listPara.lineSpacing = 5.0;
            listPara.paragraphSpacing = 5.0;
            listPara.firstLineHeadIndent = 4.0 + level * 12.0;
            listPara.headIndent = 16.0 + level * 12.0;
            listPara.lineBreakMode = NSLineBreakByWordWrapping;
            NSString *item = [rawLine substringWithRange:[bMatch rangeAtIndex:2]];
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:@"• " attributes:@{
                NSFontAttributeName: [NSFont systemFontOfSize:13.5 weight:NSFontWeightBold],
                NSForegroundColorAttributeName: accent,
                NSParagraphStyleAttributeName: listPara
            }]];
            [result appendAttributedString:DDStyleInlineMarkdown(item, bodyFont, ink, listPara)];
        } else if (oMatch) {
            NSUInteger spaces = [oMatch rangeAtIndex:1].length;
            CGFloat level = MIN(2.0, floor((CGFloat)spaces / 2.0));
            NSString *marker = [rawLine substringWithRange:[oMatch rangeAtIndex:2]];
            NSString *item = [rawLine substringWithRange:[oMatch rangeAtIndex:3]];
            NSMutableParagraphStyle *numPara = [NSMutableParagraphStyle new];
            numPara.lineSpacing = 5.0;
            numPara.paragraphSpacing = 5.5;
            numPara.firstLineHeadIndent = 2.0 + level * 12.0;
            numPara.headIndent = 22.0 + level * 12.0;
            numPara.lineBreakMode = NSLineBreakByWordWrapping;
            NSString *prefix = [marker hasSuffix:@"、"] ? marker : [marker stringByAppendingString:@" "];
            [result appendAttributedString:[[NSAttributedString alloc] initWithString:prefix attributes:@{
                NSFontAttributeName: [NSFont monospacedDigitSystemFontOfSize:13.0 weight:NSFontWeightSemibold],
                NSForegroundColorAttributeName: accent,
                NSParagraphStyleAttributeName: numPara
            }]];
            [result appendAttributedString:DDStyleInlineMarkdown(item, bodyFont, ink, numPara)];
        } else {
            [result appendAttributedString:DDStyleInlineMarkdown(trimmed, bodyFont, ink, bodyPara)];
        }
        hasContent = YES;
    }

    return result;
}

- (void)displayAnswer:(NSString *)text {
    NSString *cleanText = DDStripTrailingSkydiveDot(text);
    if (!cleanText.length) {
        // Temporary empty-string hide only hides transient (non-persistent) replies;
        // explicit session clearing uses `clearSessionBriefAndAnswers:`.
        if (!self.briefPersistent) {
            [self dismissAnswer:nil];
        }
        return;
    }
    self.briefPersistent = NO;
    self.currentBriefId = nil;
    [self dismissAnswer:nil];
    NSUInteger version = ++self.answerVersion;
    self.lastAnswer = cleanText;
    // Structured or longer replies stay persistent until the user dismisses or clears session;
    // short one-line replies keep gentle auto-hide (paused on hover).
    BOOL structured = [cleanText containsString:@"\n"] || cleanText.length > 90;
    if (structured) {
        self.briefPersistent = YES;
    }
    double autoHideSeconds = fmin(22.0, fmax(5.0, 3.5 + (double)cleanText.length * 0.095));
    if (self.confirmPanel.visible || !self.floatingPanel.visible) return;
    doudive_skydive_canvas_clear_text_overlays();
    NSScreen *screen = self.floatingPanel.screen ?: NSScreen.mainScreen;
    BOOL darkSurface = DDDark(NSApp.effectiveAppearance);
    NSColor *inkColor = darkSurface
        ? [NSColor colorWithSRGBRed:0.98 green:0.99 blue:1.00 alpha:0.96]
        : [NSColor colorWithSRGBRed:0.08 green:0.09 blue:0.12 alpha:0.95];
    NSColor *mutedColor = darkSurface
        ? [NSColor colorWithSRGBRed:0.78 green:0.82 blue:0.88 alpha:0.78]
        : [NSColor colorWithSRGBRed:0.32 green:0.36 blue:0.44 alpha:0.82];
    CGFloat width = MIN(structured ? 480.0 : 410.0, NSWidth(screen.visibleFrame) - 32.0);
    CGFloat padX = 24.0;
    CGFloat padY = 20.0;
    CGFloat innerW = width - padX * 2.0;
    NSAttributedString *answer = [self styledAnswer:cleanText];
    NSRect ink = [answer boundingRectWithSize:NSMakeSize(innerW - 8.0, CGFLOAT_MAX)
        options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading];
    CGFloat textHeight = MAX(26.0, ceil(NSHeight(ink)) + 12.0);
    CGFloat viewport = MIN(textHeight, MIN(480.0, floor(NSHeight(screen.visibleFrame) * 0.56)));
    CGFloat totalH = MAX(64.0, ceil(padY * 2.0 + viewport));
    CGFloat effectiveRadius = (totalH <= 72.0 && !structured) ? round(totalH * 0.5) : 24.0;
    effectiveRadius = MIN(effectiveRadius, floor(totalH * 0.5));

    NSRect frame = NSMakeRect(0, 0, width, totalH);
    DoudiveFloatingPanel *panel = [[DoudiveFloatingPanel alloc] initWithContentRect:frame
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.title = @"Doudive 回答";
    panel.appearance = [NSAppearance appearanceNamed:darkSurface ? NSAppearanceNameVibrantDark : NSAppearanceNameVibrantLight];
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.hidesOnDeactivate = NO;
    panel.level = NSFloatingWindowLevel + 2;
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.hasShadow = !DDHasNativeLiquidGlass();
    panel.movableByWindowBackground = YES;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces | NSWindowCollectionBehaviorFullScreenAuxiliary;

    DDGlassCardHost *body = [[DDGlassCardHost alloc] initWithFrame:frame];
    body.tint = nil;
    body.stroke = nil;

    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(padX - 4.0, padY, innerW + 8.0, viewport)];
    scroll.drawsBackground = NO;
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.scrollerStyle = NSScrollerStyleOverlay;
    NSTextView *value = [[NSTextView alloc] initWithFrame:NSMakeRect(0, 0, innerW, textHeight)];
    value.editable = NO;
    value.selectable = YES;
    value.richText = YES;
    value.drawsBackground = NO;
    value.textContainerInset = NSMakeSize(0, 2);
    value.textContainer.lineFragmentPadding = 4;
    value.textContainer.widthTracksTextView = YES;
    value.verticallyResizable = YES;
    value.autoresizingMask = NSViewWidthSizable;
    [value.textStorage setAttributedString:answer];
    [value setAccessibilityLabel:@"回答内容"];
    scroll.documentView = value;
    [body addSubview:scroll];

    // Identical hover-revealed circular micro-actions as Skydive Liquid Glass platters.
    NSButton *copyBtn = DDMakeGlassMicroButton(
        NSMakeRect(width - 70.0, 14.0, 26.0, 26.0), @"doc.on.doc", @"复制回答", mutedColor, darkSurface, 0.12, self, @selector(copyAnswer:));
    copyBtn.alphaValue = 0.0;
    [body addSubview:copyBtn];

    NSButton *closeBtn = DDMakeGlassMicroButton(
        NSMakeRect(width - 38.0, 14.0, 26.0, 26.0), @"xmark", @"收起回答", inkColor, darkSurface, 0.14, self, @selector(dismissAnswer:));
    closeBtn.alphaValue = 0.0;
    [body addSubview:closeBtn];

    __weak NSButton *wCopy = copyBtn;
    __weak NSButton *wClose = closeBtn;
    body.onHoverChanged = ^(BOOL hovering) {
        [NSAnimationContext runAnimationGroup:^(NSAnimationContext *ctx) {
            ctx.duration = 0.15;
            wCopy.animator.alphaValue = hovering ? 0.95 : 0.0;
            wClose.animator.alphaValue = hovering ? 1.0 : 0.0;
        }];
    };

    if (!structured) {
        DDPane *progressTrack = DDPanel(body, NSMakeRect(24, totalH - 4, width - 48, 2), [DDColor(DDSeparator) colorWithAlphaComponent:0.4], 1);
        DDPane *progressFill = DDPanel(progressTrack, progressTrack.bounds, DDColor(DDBrandLight), 1);
        progressFill.alphaValue = 0.65;
        self.answerProgressFill = progressFill;
    } else {
        self.answerProgressFill = nil;
    }

    NSView *glass = DDMakeLiquidGlassContainer(frame, effectiveRadius, YES, body, darkSurface);
    panel.contentView = glass;
    self.answerPanel = panel;
    self.answerGlassView = glass;
    self.answerBodyPane = body;
    self.answerHeaderDivider = nil;
    self.answerHeaderBadge = nil;
    self.answerCopyBtn = copyBtn;
    self.answerCloseBtn = closeBtn;
    self.answerTitleLabel = nil;
    self.answerScrollView = scroll;
    self.answerTextView = value;
    [self positionAnswer:self.floatingPanel.frame];
    [panel orderFrontRegardless];
    if (!structured) {
        [self scheduleAnswerAutoHideForVersion:version delay:autoHideSeconds];
    }
}
