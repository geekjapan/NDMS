// SPDX-License-Identifier: AGPL-3.0-only
// Observer handoff adapted from Nota's PluginHost_mac.mm.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#include <AudioToolbox/AudioToolbox.h>
#include <Block.h>
#include <CoreAudio/CoreAudio.h>
#include <os/workgroup.h>
#include <stdlib.h>

typedef struct {
    AURenderContextObserver observer;
    os_workgroup_t group;
} Binding API_AVAILABLE(macos(12.0));

// Use the SDK's block calling convention and zero all reserved context fields.
// This mirrors Nota's direct invocation, which Apple documents as system-only.
API_AVAILABLE(macos(12.0))
static void notify(Binding *binding, os_workgroup_t group) {
    struct AudioUnitRenderContext context = { .workgroup = group };
    binding->observer(&context);
}

API_AVAILABLE(macos(12.0))
void *ndms_au_attach(AudioUnit unit, CFStringRef uid) {
    AURenderContextObserver observer = NULL;
    UInt32 size = sizeof(observer);
    if (AudioUnitGetProperty(unit, kAudioUnitProperty_RenderContextObserver,
                             kAudioUnitScope_Global, 0, &observer, &size) != noErr ||
        size != sizeof(observer) || !observer) return NULL;

    AudioObjectPropertyAddress address = {
        kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyScopeGlobal, 0
    };
    AudioDeviceID device = kAudioObjectUnknown;
    size = sizeof(device);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, sizeof(uid), &uid,
                                   &size, &device) != noErr ||
        size != sizeof(device) || device == kAudioObjectUnknown) return NULL;

    address.mSelector = kAudioDevicePropertyIOThreadOSWorkgroup;
    os_workgroup_t group = NULL;
    size = sizeof(group);
    if (AudioObjectGetPropertyData(device, &address, 0, NULL, &size, &group) != noErr ||
        size != sizeof(group) || !group) return NULL;

    Binding *binding = malloc(sizeof(*binding));
    if (!binding || !(binding->observer = Block_copy(observer))) {
        free(binding);
        os_release(group);
        return NULL;
    }
    binding->group = group;
    notify(binding, group);
    return binding;
}

API_AVAILABLE(macos(12.0))
void ndms_au_detach(void *raw) {
    Binding *binding = raw;
    notify(binding, NULL);
    Block_release(binding->observer);
    os_release(binding->group);
    free(binding);
}
