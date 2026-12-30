// Isolated NSDocument fixture. No document controller opens a window and
// no save command is dispatched. The test explicitly triggers the auto-save
// callback, not the system timer. Only the test-created file can be written.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

static NSString *const sample = @"你好，星球！  0123\n编号：0042。";
static NSString *const typeName = @"public.utf8-plain-text";
static BOOL inPlace;
static NSURL *destination;
static NSUInteger writes;

@interface DDFixture : NSDocument
@property (copy) NSString *text;
@end

@implementation DDFixture
+ (BOOL)autosavesInPlace { return inPlace; }
+ (BOOL)preservesVersions { return NO; }
+ (BOOL)autosavesDrafts { return NO; }
+ (NSArray *)readableTypes { return @[typeName]; }
+ (NSArray *)writableTypes { return @[typeName]; }
- (BOOL)readFromData:(NSData *)data ofType:(NSString *)type error:(NSError **)error {
    self.text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    return self.text != nil;
}
- (NSData *)dataOfType:(NSString *)type error:(NSError **)error {
    return [self.text dataUsingEncoding:NSUTF8StringEncoding];
}
- (BOOL)writeSafelyToURL:(NSURL *)url ofType:(NSString *)type
         forSaveOperation:(NSSaveOperationType)operation error:(NSError **)error {
    if (![url.URLByResolvingSymlinksInPath isEqual:destination.URLByResolvingSymlinksInPath] ||
        operation != (inPlace ? NSAutosaveInPlaceOperation : NSAutosaveElsewhereOperation) || ++writes != 1) {
        fprintf(stderr,"unexpected destination, count or save operation %lu\n",(unsigned long)operation);
        exit(3);
    }
    return [super writeSafelyToURL:url ofType:type forSaveOperation:operation error:error];
}
@end

static void check(BOOL ok,const char *stage) {
    if (!ok) { fprintf(stderr,"failed at %s\n",stage); exit(1); }
}

int main(int argc,const char *argv[]) {
    @autoreleasepool {
        check(argc==2 && (!strcmp(argv[1],"in-place") || !strcmp(argv[1],"recovery")),"mode");
        inPlace=!strcmp(argv[1],"in-place");
        NSFileManager *fm=NSFileManager.defaultManager;
        NSString *path=fm.currentDirectoryPath;
        NSArray *children=[fm contentsOfDirectoryAtPath:path error:nil];
        check([path.lastPathComponent hasPrefix:@"doudive-auto-"] && children && children.count==0
              && [NSHomeDirectory().stringByResolvingSymlinksInPath isEqual:path.stringByResolvingSymlinksInPath],
              "empty isolated HOME");
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSURL *root=[NSURL fileURLWithPath:path isDirectory:YES];
        NSURL *original=[root URLByAppendingPathComponent:@"document.txt"];
        NSURL *draft=[root URLByAppendingPathComponent:@"recovery.txt"];
        destination=inPlace?original:draft;
        check([[NSData data] writeToURL:original options:NSDataWritingWithoutOverwriting error:nil],"seed");
        DDFixture *doc=[[DDFixture alloc] initWithContentsOfURL:original ofType:typeName error:nil];
        check(doc && [doc.text isEqual:@""] && !doc.hasUnautosavedChanges,"load blank");
        if (!inPlace) doc.autosavedContentsFileURL=draft;
        double start=CACurrentMediaTime();
        doc.text=sample;
        [doc updateChangeCount:NSChangeDone];
        check(doc.hasUnautosavedChanges,"dirty");
        __block BOOL done=NO;
        __block NSError *failure=nil;
        [doc autosaveWithImplicitCancellability:NO completionHandler:^(NSError *error) {
            failure=error;
            done=YES;
        }];
        while (!done && CACurrentMediaTime()-start<3)
            [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.005]];
        if (failure) fprintf(stderr,"autosave error %s/%ld\n",failure.domain.UTF8String,(long)failure.code);
        check(done && !failure && writes==1 && !doc.hasUnautosavedChanges,"autosave");
        NSData *encoded=[sample dataUsingEncoding:NSUTF8StringEncoding];
        NSData *originalBytes=[NSData dataWithContentsOfURL:original];
        check([originalBytes isEqual:inPlace ? encoded : NSData.data],"original bytes");
        check([[NSData dataWithContentsOfURL:destination] isEqual:encoded],"saved bytes");
        DDFixture *reopened=[[DDFixture alloc] initForURL:original withContentsOfURL:destination
                                                  ofType:typeName error:nil];
        check(reopened && [reopened.text isEqualToString:sample],"reopen");
        printf("mode=%s writes=%lu originalBytes=%lu restoredBytes=%lu elapsed_us=%.0f\n",
               argv[1],(unsigned long)writes,(unsigned long)originalBytes.length,
               (unsigned long)encoded.length,(CACurrentMediaTime()-start)*1e6);
        return 0;
    }
}
