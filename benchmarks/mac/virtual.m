// A screen with two pixels per point that is not there, as the first screen, until this ends.
#import <Cocoa/Cocoa.h>
@protocol Any
- (id)initWithWidth:(NSUInteger)w height:(NSUInteger)h refreshRate:(double)r;
- (id)initWithDescriptor:(id)d;
- (BOOL)applySettings:(id)s;
- (CGDirectDisplayID)displayID;
@end
int main(void) { @autoreleasepool {
    setbuf(stdout, NULL);
    CGDirectDisplayID old = CGMainDisplayID();
    id d = [NSClassFromString(@"CGVirtualDisplayDescriptor") new];
    if (!d) { puts("none"); return 1; }
    [d setValue:@"Twice" forKey:@"name"];
    [d setValue:dispatch_get_main_queue() forKey:@"queue"];
    [d setValue:@2880 forKey:@"maxPixelsWide"]; [d setValue:@1800 forKey:@"maxPixelsHigh"];
    [d setValue:[NSValue valueWithSize:NSMakeSize(330, 206)] forKey:@"sizeInMillimeters"];
    [d setValue:@1 forKey:@"productID"]; [d setValue:@1 forKey:@"vendorID"]; [d setValue:@1 forKey:@"serialNum"];
    id v = [(id<Any>)[NSClassFromString(@"CGVirtualDisplay") alloc] initWithDescriptor:d];
    if (!v) { puts("none: not made"); return 1; }
    id s = [NSClassFromString(@"CGVirtualDisplaySettings") new];
    [s setValue:@1 forKey:@"hiDPI"];
    [s setValue:@[[(id<Any>)[NSClassFromString(@"CGVirtualDisplayMode") alloc] initWithWidth:1440 height:900 refreshRate:60]] forKey:@"modes"];
    BOOL ok = [(id<Any>)v applySettings:s];
    CGDirectDisplayID new = [(id<Any>)v displayID];
    [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:3]];
    CGDisplayConfigRef c; CGBeginDisplayConfiguration(&c);
    CGConfigureDisplayOrigin(c, new, 0, 0); CGConfigureDisplayOrigin(c, old, 1440, 0);
    CGError e = CGCompleteDisplayConfiguration(c, kCGConfigureForSession);
    [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:3]];
    CGDisplayModeRef m = CGDisplayCopyDisplayMode(CGMainDisplayID());
    printf("%s applied %d set %d main %zux%zu pixels %zu\n", m && CGMainDisplayID() == new && CGDisplayModeGetPixelWidth(m) == 2 * CGDisplayModeGetWidth(m) ? "retina" : "none",
        ok, e, CGDisplayModeGetWidth(m), CGDisplayModeGetHeight(m), CGDisplayModeGetPixelWidth(m));
    [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1200]];
} return 0; }
