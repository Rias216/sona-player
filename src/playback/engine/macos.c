#include <AudioToolbox/AudioToolbox.h>
#include <TargetConditionals.h>
#if TARGET_OS_OSX
#include <CoreAudio/CoreAudio.h>
#endif
#include <errno.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdbool.h>
#include <stdlib.h>

static AudioStreamBasicDescription pcm_format(uint32_t rate, uint32_t channels) {
    return (AudioStreamBasicDescription){
        .mSampleRate = rate,
        .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagsNativeFloatPacked,
        .mBytesPerPacket = channels * sizeof(float),
        .mFramesPerPacket = 1,
        .mBytesPerFrame = channels * sizeof(float),
        .mChannelsPerFrame = channels,
        .mBitsPerChannel = 32,
    };
}

enum { BUFFER_COUNT = 3 };

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef buffers[BUFFER_COUNT];
    bool busy[BUFFER_COUNT];
    uint32_t bytes_per_frame;
    unsigned next_buffer;
} SonaOutput;

static void output_callback(void *context, AudioQueueRef queue, AudioQueueBufferRef buffer) {
    (void)queue;
    SonaOutput *output = context;
    for (unsigned i = 0; i < BUFFER_COUNT; ++i) {
        if (output->buffers[i] == buffer) {
            output->busy[i] = false;
            return;
        }
    }
}

int32_t sona_output_new(uint32_t rate, uint32_t channels, uint32_t frames, SonaOutput **result) {
    OSStatus status;
#if TARGET_OS_OSX
    AudioObjectPropertyAddress address = {
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, 0, NULL, &size, &device);
    if (status != noErr) return status;
    if (device == kAudioObjectUnknown) return kAudioHardwareBadDeviceError;

#endif
    SonaOutput *output = calloc(1, sizeof(*output));
    if (!output) return -ENOMEM;
    AudioStreamBasicDescription format = pcm_format(rate, channels);
    output->bytes_per_frame = format.mBytesPerFrame;
    // The Rust output thread owns the queue and runs its callbacks on this run loop.
    status = AudioQueueNewOutput(&format, output_callback, output, CFRunLoopGetCurrent(),
                                 kCFRunLoopDefaultMode, 0, &output->queue);
    for (unsigned i = 0; status == noErr && i < BUFFER_COUNT; ++i) {
        status = AudioQueueAllocateBuffer(output->queue, frames * output->bytes_per_frame, &output->buffers[i]);
    }
    if (status != noErr) {
        if (output->queue) AudioQueueDispose(output->queue, true);
        free(output);
        return status;
    }
    *result = output;
    return noErr;
}

void sona_output_free(SonaOutput *output) {
    AudioQueueDispose(output->queue, true);
    free(output);
}

void *sona_output_buffer(SonaOutput *output) {
    for (unsigned i = 0; i < BUFFER_COUNT; ++i) {
        if (!output->busy[i]) {
            output->next_buffer = i;
            return output->buffers[i]->mAudioData;
        }
    }
    return NULL;
}

int32_t sona_output_submit(SonaOutput *output, uint32_t frames) {
    unsigned i = output->next_buffer;
    AudioQueueBufferRef buffer = output->buffers[i];
    buffer->mAudioDataByteSize = frames * output->bytes_per_frame;
    OSStatus status = AudioQueueEnqueueBuffer(output->queue, buffer, 0, NULL);
    output->busy[i] = status == noErr;
    return status;
}

int32_t sona_output_start(SonaOutput *output) {
    return AudioQueueStart(output->queue, NULL);
}

void sona_output_pause(SonaOutput *output) {
    AudioQueuePause(output->queue);
}

int32_t sona_output_stop(SonaOutput *output, bool immediate) {
    return AudioQueueStop(output->queue, immediate);
}

bool sona_output_running(SonaOutput *output) {
    UInt32 running = 0;
    UInt32 size = sizeof(running);
    AudioQueueGetProperty(output->queue, kAudioQueueProperty_IsRunning, &running, &size);
    return running != 0;
}

void sona_output_wait(void) {
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.008, true);
}

typedef struct {
    AudioConverterRef converter;
    AudioStreamPacketDescription input_packet;
} SonaDecoder;

int32_t sona_aac_new(const uint8_t *cookie, uint32_t cookie_size,
                     uint32_t *rate, uint32_t *channels, SonaDecoder **result) {
    AudioStreamBasicDescription source = { .mFormatID = kAudioFormatMPEG4AAC };
    UInt32 source_size = sizeof(source);
    OSStatus status = AudioFormatGetProperty(kAudioFormatProperty_FormatInfo, cookie_size, cookie,
                                             &source_size, &source);
    if (status != noErr) return status;
    if (source.mSampleRate <= 0 || source.mSampleRate > 192000 ||
        source.mChannelsPerFrame == 0 || source.mChannelsPerFrame > 8) return kAudioConverterErr_FormatNotSupported;
    *rate = (uint32_t)source.mSampleRate;
    *channels = source.mChannelsPerFrame;
    AudioStreamBasicDescription target = pcm_format(*rate, *channels);
    AudioConverterRef converter = NULL;
    status = AudioConverterNew(&source, &target, &converter);
    if (status != noErr) return status;
    status = AudioConverterSetProperty(converter, kAudioConverterDecompressionMagicCookie,
                                       cookie_size, cookie);
    if (status != noErr) {
        AudioConverterDispose(converter);
        return status;
    }
    SonaDecoder *decoder = calloc(1, sizeof(*decoder));
    if (!decoder) {
        AudioConverterDispose(converter);
        return -ENOMEM;
    }
    decoder->converter = converter;
    *result = decoder;
    return noErr;
}

void sona_aac_reset(SonaDecoder *decoder) {
    AudioConverterReset(decoder->converter);
}

void sona_aac_free(SonaDecoder *decoder) {
    AudioConverterDispose(decoder->converter);
    free(decoder);
}

typedef struct {
    const uint8_t *bytes;
    UInt32 length;
    UInt32 channels;
    bool eof;
    AudioStreamPacketDescription *packet;
} SonaPacket;

// A temporary shortage must leave the converter ready for the next AAC packet.
static const OSStatus need_packet = 'sona';

static OSStatus aac_input(AudioConverterRef converter, UInt32 *packets, AudioBufferList *data,
                          AudioStreamPacketDescription **description, void *context) {
    (void)converter;
    SonaPacket *source = context;
    if (source->length == 0) {
        *packets = 0;
        return source->eof ? noErr : need_packet;
    }
    data->mNumberBuffers = 1;
    data->mBuffers[0] = (AudioBuffer){ source->channels, source->length, (void *)source->bytes };
    *packets = 1;
    if (description) {
        // Keep the description with the converter until it requests the next packet.
        *source->packet = (AudioStreamPacketDescription){ .mDataByteSize = source->length };
        *description = source->packet;
    }
    source->length = 0;
    return noErr;
}

int32_t sona_aac_decode(SonaDecoder *decoder, uint32_t channels, const uint8_t *bytes,
                        uint32_t length, float *pcm, uint32_t *frames, bool *consumed) {
    SonaPacket source = {
        .bytes = bytes, .length = length, .channels = channels, .eof = length == 0,
        .packet = &decoder->input_packet,
    };
    AudioBufferList output = { 1, {{ channels, *frames * channels * sizeof(float), pcm }} };
    OSStatus status = AudioConverterFillComplexBuffer(decoder->converter, aac_input, &source, frames, &output, NULL);
    *consumed = source.length == 0;
    return status == need_packet ? noErr : status;
}
