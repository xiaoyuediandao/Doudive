// Built only for desktop-check. Local Safari validation uses Accessibility
// geometry. No screen capture, web history, window names or existing tabs.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>

int doudive_qa_safari_window(int pid,double *frame) {
    @autoreleasepool {
        NSArray<NSRunningApplication *> *instances=[NSRunningApplication runningApplicationsWithBundleIdentifier:@"com.apple.Safari"];
        if(!instances.count && !pid)return 0;
        if(instances.count!=1)return -1;
        pid_t actual=instances.firstObject.processIdentifier;
        if(pid && actual!=pid)return -2;
        AXUIElementRef application=AXUIElementCreateApplication(actual);
        if(!application)return -3;
        AXUIElementSetMessagingTimeout(application,0.25f);
        CFTypeRef list=NULL;
        AXError status=AXUIElementCopyAttributeValue(application,kAXWindowsAttribute,&list);
        CFRelease(application);
        if(status!=kAXErrorSuccess|| !list)return -4;
        NSArray *windows=CFBridgingRelease(list);
        if(!pid)return (int)windows.count;
        if(windows.count!=1)return -5;
        AXUIElementRef window=(__bridge AXUIElementRef)windows.firstObject;
        CFTypeRef position=NULL,size=NULL;
        CGPoint origin=CGPointZero; CGSize extent=CGSizeZero;
        AXUIElementCopyAttributeValue(window,kAXPositionAttribute,&position);
        AXUIElementCopyAttributeValue(window,kAXSizeAttribute,&size);
        bool ok=position&&size&&AXValueGetValue(position,kAXValueCGPointType,&origin)&&AXValueGetValue(size,kAXValueCGSizeType,&extent);
        if(position)CFRelease(position);
        if(size)CFRelease(size);
        if(!ok)return -6;
        frame[0]=origin.x;frame[1]=origin.y;frame[2]=extent.width;frame[3]=extent.height;
        return (int)(CFHash(window)&0x3fffffff)+1;
    }
}
