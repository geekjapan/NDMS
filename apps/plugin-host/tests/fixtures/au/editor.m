// SPDX-License-Identifier: AGPL-3.0-only
#import <AppKit/AppKit.h>
#import <AudioToolbox/AudioToolbox.h>
#if __has_include(<AudioToolbox/AUCocoaUIView.h>)
#import <AudioToolbox/AUCocoaUIView.h>
#else
#import <AudioUnit/AUCocoaUIView.h>
#endif
#include <dlfcn.h>

@interface NDMSNoteViewFactory : NSObject <AUCocoaUIBase>
@end

@implementation NDMSNoteViewFactory
- (unsigned)interfaceVersion { return 0; }
- (NSView *)uiViewForAudioUnit:(AudioUnit)unit withSize:(NSSize)size {
    AudioUnitParameterValue gain = 0;
    if (AudioUnitGetParameter(unit, 0, kAudioUnitScope_Global, 0, &gain) != noErr) return nil;
    if (gain == 0.25f) return nil;
    if (gain == 0.125f) return [[[NSView alloc] initWithFrame:NSZeroRect] autorelease];
    AudioUnitSetParameter(unit, 7, kAudioUnitScope_Global, 0, gain, 0);
    return [[[NSView alloc] initWithFrame:NSMakeRect(0, 0, 337, 119)] autorelease];
}
@end

void ndms_editor_info(AudioUnitCocoaViewInfo *info) {
    Class factory = [NDMSNoteViewFactory class];
    Dl_info image;
    if (!dladdr((void *)ndms_editor_info, &image)) return;
    NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:image.dli_fname]];
    for (int i = 0; i < 3; ++i) url = [url URLByDeletingLastPathComponent];
    info->mCocoaAUViewBundleLocation = (CFURLRef)[url retain];
    CFStringRef *names = info->mCocoaAUViewClass;
    names[0] = CFRetain(CFSTR("NDMSAbsentFactory"));
    names[1] = (CFStringRef)[NSStringFromClass(factory) copy];
}
