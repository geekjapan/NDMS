// SPDX-License-Identifier: AGPL-3.0-only
#include <AudioToolbox/AudioToolbox.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    AudioComponentPlugInInterface interface;
    AudioComponentDescription description;
    AURenderCallbackStruct input;
    float gain;
    float depth;
    float level;
    float notes[64];
    bool changed[64];
} Note;

static OSStatus open_note(void *self, AudioComponentInstance instance) { return noErr; }
static OSStatus close_note(void *self) { free(self); return noErr; }
static OSStatus ready(void *self) { return noErr; }
static OSStatus reset(void *self, AudioUnitScope scope, AudioUnitElement element) {
    Note *note = self;
    note->level = 0;
    memset(note->changed, 0, sizeof(note->changed));
    return noErr;
}

static CFDictionaryRef state(const Note *note) {
    int type = note->description.componentType;
    int subtype = note->description.componentSubType;
    int manufacturer = note->description.componentManufacturer;
    const void *keys[] = {
        CFSTR("type"), CFSTR("subtype"), CFSTR("manufacturer"), CFSTR("gain"), CFSTR("depth")
    };
    const void *values[] = {
        CFNumberCreate(NULL, kCFNumberIntType, &type),
        CFNumberCreate(NULL, kCFNumberIntType, &subtype),
        CFNumberCreate(NULL, kCFNumberIntType, &manufacturer),
        CFNumberCreate(NULL, kCFNumberFloatType, &note->gain),
        CFNumberCreate(NULL, kCFNumberFloatType, &note->depth)
    };
    CFDictionaryRef result = CFDictionaryCreate(
        NULL, keys, values, 5, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    for (int i = 0; i < 5; ++i) CFRelease(values[i]);
    return result;
}

static OSStatus property_info(void *self, AudioUnitPropertyID property,
                             AudioUnitScope scope, AudioUnitElement element,
                             UInt32 *size, Boolean *writable) {
#ifdef NDMS_COCOA_FIXTURE
    if (property == kAudioUnitProperty_CocoaUI) {
        if (size) *size = sizeof(AudioUnitCocoaViewInfo) + sizeof(CFStringRef);
        if (writable) *writable = false;
        return noErr;
    }
#endif
    if (property != kAudioUnitProperty_ParameterList) return kAudioUnitErr_InvalidProperty;
    if (size) *size = 2 * sizeof(AudioUnitParameterID);
    if (writable) *writable = false;
    return noErr;
}

static OSStatus get_property(void *self, AudioUnitPropertyID property, AudioUnitScope scope,
                             AudioUnitElement element, void *data, UInt32 *size) {
    switch (property) {
#ifdef NDMS_COCOA_FIXTURE
    case kAudioUnitProperty_CocoaUI: {
        extern void ndms_editor_info(AudioUnitCocoaViewInfo *info);
        if (*size < sizeof(AudioUnitCocoaViewInfo) + sizeof(CFStringRef))
            return kAudioUnitErr_InvalidPropertyValue;
        ndms_editor_info(data);
        *size = sizeof(AudioUnitCocoaViewInfo) + sizeof(CFStringRef);
        return noErr;
    }
#endif
    case kAudioUnitProperty_ParameterList:
        ((AudioUnitParameterID *)data)[0] = 0;
        ((AudioUnitParameterID *)data)[1] = 7;
        *size = 2 * sizeof(AudioUnitParameterID);
        return noErr;
    case kAudioUnitProperty_ParameterInfo: {
        AudioUnitParameterInfo info = {
            .name = "Gain", .minValue = 0, .maxValue = 1, .defaultValue = 0.5f,
            .flags = kAudioUnitParameterFlag_IsWritable | kAudioUnitParameterFlag_IsReadable
        };
        if (element == 7) {
            strcpy(info.name, "Depth");
            info.defaultValue = 0.25f;
        }
        *(AudioUnitParameterInfo *)data = info;
        *size = sizeof(info);
        return noErr;
    }
    case kAudioUnitProperty_Latency:
        *(Float64 *)data = 0;
        *size = sizeof(Float64);
        return noErr;
    case kAudioUnitProperty_ClassInfo:
        *(CFDictionaryRef *)data = state(self);
        *size = sizeof(CFDictionaryRef);
        return noErr;
    default:
        return kAudioUnitErr_InvalidProperty;
    }
}

static OSStatus set_property(void *self, AudioUnitPropertyID property, AudioUnitScope scope,
                             AudioUnitElement element, const void *data, UInt32 size) {
    Note *note = self;
    switch (property) {
    case kAudioUnitProperty_MaximumFramesPerSlice:
        return *(const UInt32 *)data == 64 ? noErr : kAudioUnitErr_InvalidPropertyValue;
    case kAudioUnitProperty_StreamFormat:
        if (scope == kAudioUnitScope_Output) return noErr;
        return scope == kAudioUnitScope_Input && note->description.componentType != kAudioUnitType_MusicDevice
            ? noErr : kAudioUnitErr_InvalidScope;
    case kAudioUnitProperty_SetRenderCallback:
        if (scope != kAudioUnitScope_Input || element != 0 || size != sizeof(note->input)
            || note->description.componentType == kAudioUnitType_MusicDevice)
            return kAudioUnitErr_InvalidPropertyValue;
        note->input = *(const AURenderCallbackStruct *)data;
        return noErr;
    case kAudioUnitProperty_ClassInfo: {
        CFDictionaryRef preset = *(const CFDictionaryRef *)data;
        CFNumberRef gain = CFDictionaryGetValue(preset, CFSTR("gain"));
        CFNumberRef depth = CFDictionaryGetValue(preset, CFSTR("depth"));
        return gain && CFNumberGetValue(gain, kCFNumberFloatType, &note->gain)
            && depth && CFNumberGetValue(depth, kCFNumberFloatType, &note->depth)
            ? noErr : kAudioUnitErr_InvalidPropertyValue;
    }
    default:
        return kAudioUnitErr_InvalidProperty;
    }
}

static OSStatus get_gain(void *self, AudioUnitParameterID id, AudioUnitScope scope,
                         AudioUnitElement element, AudioUnitParameterValue *value) {
    const Note *note = self;
    *value = id == 7 ? note->depth : note->gain;
    return noErr;
}

static OSStatus set_gain(void *self, AudioUnitParameterID id, AudioUnitScope scope,
                         AudioUnitElement element, AudioUnitParameterValue value, UInt32 offset) {
    Note *note = self;
    *(id == 7 ? &note->depth : &note->gain) = value;
    return noErr;
}

static OSStatus midi(void *self, UInt32 status, UInt32 key, UInt32 velocity, UInt32 offset) {
    Note *note = self;
    if (offset >= 64) return kAudioUnitErr_InvalidParameter;
    if ((status & 0xf0) == 0x80 || (status & 0xf0) == 0x90) {
        note->notes[offset] = (status & 0xf0) == 0x90 ? velocity / 64.0f : 0;
        note->changed[offset] = true;
    }
    return noErr;
}

static OSStatus render(void *self, AudioUnitRenderActionFlags *flags, const AudioTimeStamp *time,
                       UInt32 bus, UInt32 frames, AudioBufferList *data) {
    Note *note = self;
    if (frames != 64 || data->mNumberBuffers != 2) return kAudioUnitErr_InvalidParameter;
    if (note->description.componentType != kAudioUnitType_MusicDevice) {
        if (!note->input.inputProc) return kAudioUnitErr_NoConnection;
        OSStatus status = note->input.inputProc(note->input.inputProcRefCon, flags, time, bus, frames, data);
        if (status != noErr) return status;
        for (UInt32 channel = 0; channel < 2; ++channel) {
            float *samples = data->mBuffers[channel].mData;
            for (UInt32 i = 0; i < frames; ++i) samples[i] *= note->gain;
        }
        return noErr;
    }
    for (UInt32 i = 0; i < frames; ++i) {
        if (note->changed[i]) note->level = note->notes[i];
        ((float *)data->mBuffers[0].mData)[i] = note->level * note->gain;
        ((float *)data->mBuffers[1].mData)[i] = note->level * note->gain;
    }
    memset(note->changed, 0, sizeof(note->changed));
    return noErr;
}

static AudioComponentMethod lookup(SInt16 selector) {
    switch (selector) {
    case kAudioUnitInitializeSelect:
    case kAudioUnitUninitializeSelect: return (AudioComponentMethod)ready;
    case kAudioUnitResetSelect: return (AudioComponentMethod)reset;
    case kAudioUnitGetPropertyInfoSelect: return (AudioComponentMethod)property_info;
    case kAudioUnitGetPropertySelect: return (AudioComponentMethod)get_property;
    case kAudioUnitSetPropertySelect: return (AudioComponentMethod)set_property;
    case kAudioUnitGetParameterSelect: return (AudioComponentMethod)get_gain;
    case kAudioUnitSetParameterSelect: return (AudioComponentMethod)set_gain;
    case kAudioUnitRenderSelect: return (AudioComponentMethod)render;
    case kMusicDeviceMIDIEventSelect: return (AudioComponentMethod)midi;
    default: return NULL;
    }
}

static AudioComponentMethod lookup_without_midi(SInt16 selector) {
    return selector == kMusicDeviceMIDIEventSelect ? NULL : lookup(selector);
}

void *NDMSNoteFactory(const AudioComponentDescription *description) {
    Note *note = calloc(1, sizeof(Note));
    if (!note) return NULL;
    note->interface = (AudioComponentPlugInInterface){open_note, close_note, lookup, NULL};
    note->description = *description;
    note->gain = 0.5f;
    note->depth = 0.25f;
    return note;
}

void *NDMSNoteWithoutMidiFactory(const AudioComponentDescription *description) {
    Note *note = NDMSNoteFactory(description);
    if (note) note->interface.Lookup = lookup_without_midi;
    return note;
}

static AudioComponentMethod lookup_without_render(SInt16 selector) {
    return selector == kAudioUnitRenderSelect ? NULL : lookup(selector);
}

void *NDMSNoteWithoutRenderFactory(const AudioComponentDescription *description) {
    Note *note = NDMSNoteFactory(description);
    if (note) note->interface.Lookup = lookup_without_render;
    return note;
}
