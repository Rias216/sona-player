#import <TargetConditionals.h>
#if TARGET_OS_OSX
#import <AppKit/AppKit.h>
#endif
#import <AVFoundation/AVFoundation.h>
#import <Metal/Metal.h>
#import <Security/Security.h>
#include <math.h>

#if TARGET_OS_OSX
bool sona_macos_supported(void) {
    @autoreleasepool {
        return [NSProcessInfo.processInfo isOperatingSystemAtLeastVersion:(NSOperatingSystemVersion){13, 0, 0}];
    }
}

bool sona_metal_available(void) {
    @autoreleasepool { return MTLCreateSystemDefaultDevice() != nil; }
}

void sona_show_error(const char *text) {
    // A worker panic can occur while AppKit is waiting for that worker.
    if (!NSThread.isMainThread) return;
    @autoreleasepool {
        [NSApplication sharedApplication];
        NSAlert *alert = [[NSAlert alloc] init];
        alert.alertStyle = NSAlertStyleCritical;
        alert.messageText = @"Sona";
        alert.informativeText = [NSString stringWithUTF8String:text];
        [alert runModal];
    }
}

typedef void (*ColorCallback)(void *, bool, uint32_t);

void sona_sample_color(void *context, ColorCallback complete) {
    NSColorSampler *sampler = [[NSColorSampler alloc] init];
    [sampler showSamplerWithSelectionHandler:^(NSColor *color) {
        NSColor *rgb = [color colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
        uint32_t packed = 0;
        if (rgb) {
            packed = ((uint32_t)round(fmax(0, fmin(1, rgb.redComponent)) * 255) << 16)
                   | ((uint32_t)round(fmax(0, fmin(1, rgb.greenComponent)) * 255) << 8)
                   |  (uint32_t)round(fmax(0, fmin(1, rgb.blueComponent)) * 255);
        }
        complete(context, rgb != nil, packed);
    }];
}

#endif

static NSMutableDictionary *identity_query(const char *account) {
    return [@{
        (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: @"app.sona.player.friends",
        (__bridge id)kSecAttrAccount: [NSString stringWithUTF8String:account],
    } mutableCopy];
}

int32_t sona_store_identity(const char *account, const uint8_t *secret) {
    @autoreleasepool {
        NSMutableDictionary *query = identity_query(account);
#if TARGET_OS_IOS
        query[(__bridge id)kSecAttrAccessible] = (__bridge id)kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly;
#endif
        query[(__bridge id)kSecAttrLabel] = @"Sona Friends identity";
        query[(__bridge id)kSecValueData] = [NSData dataWithBytes:secret length:32];
        return SecItemAdd((__bridge CFDictionaryRef)query, NULL);
    }
}

int32_t sona_read_identity(const char *account, uint8_t *secret) {
    @autoreleasepool {
        NSMutableDictionary *query = identity_query(account);
        query[(__bridge id)kSecReturnData] = @YES;
        CFTypeRef result = NULL;
        OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
        if (status != errSecSuccess) return status;
        NSData *data = CFBridgingRelease(result);
        if (data.length != 32) return errSecDecode;
        [data getBytes:secret length:32];
        return errSecSuccess;
    }
}

typedef enum : int32_t {
    SonaAudioOpened,
    SonaAudioStateChanged,
    SonaAudioSeeked,
    SonaAudioEnded,
    SonaAudioFailed,
} SonaAudioEvent;
typedef void (*AudioCallback)(void *, SonaAudioEvent, const char *);
typedef void (*ReleaseCallback)(void *);

@interface SonaAudioEvents : NSObject
@property (nonatomic) void *context;
@property (nonatomic) AudioCallback callback;
@property (nonatomic) ReleaseCallback releaseContext;
- (void)send:(SonaAudioEvent)event error:(NSError *)error;
@end

@implementation SonaAudioEvents
- (void)send:(SonaAudioEvent)event error:(NSError *)error {
    _callback(_context, event, error.localizedDescription.UTF8String);
}
- (void)dealloc {
    _releaseContext(_context);
}
@end

static void *const item_status_context = (void *)&item_status_context;
static void *const playback_status_context = (void *)&playback_status_context;

@interface SonaMediaPlayer : NSObject
@property (nonatomic, strong) AVPlayer *player;
@property (nonatomic, strong) AVPlayerItem *item;
@property (nonatomic, strong) SonaAudioEvents *events;
@property (nonatomic, strong) id endObserver;
@property (nonatomic, strong) id failureObserver;
- (void)close;
@end

@implementation SonaMediaPlayer
- (void)observeValueForKeyPath:(NSString *)path ofObject:(id)object
                        change:(NSDictionary *)change context:(void *)context {
    if (context == item_status_context) {
        AVPlayerItem *item = object;
        NSInteger status = [change[NSKeyValueChangeNewKey] integerValue];
        if (status == AVPlayerItemStatusReadyToPlay) [_events send:SonaAudioOpened error:nil];
        if (status == AVPlayerItemStatusFailed) [_events send:SonaAudioFailed error:item.error];
    } else if (context == playback_status_context) {
        [_events send:SonaAudioStateChanged error:nil];
    } else {
        [super observeValueForKeyPath:path ofObject:object change:change context:context];
    }
}

- (void)close {
    if (!_item) return;
    [_item removeObserver:self forKeyPath:@"status" context:item_status_context];
    [_player removeObserver:self forKeyPath:@"timeControlStatus" context:playback_status_context];
    [NSNotificationCenter.defaultCenter removeObserver:_endObserver];
    [NSNotificationCenter.defaultCenter removeObserver:_failureObserver];
    [_player pause];
    [_player replaceCurrentItemWithPlayerItem:nil];
    _item = nil;
}
@end

void *sona_player_new(void) {
    @autoreleasepool {
        SonaMediaPlayer *media = [[SonaMediaPlayer alloc] init];
        media.player = [[AVPlayer alloc] init];
        return (__bridge_retained void *)media;
    }
}

void sona_player_close(void *player) {
    @autoreleasepool {
        SonaMediaPlayer *media = (__bridge_transfer SonaMediaPlayer *)player;
        [media close];
    }
}

bool sona_player_open(void *player, const char *url, bool autoplay, double volume,
                      void *context, AudioCallback callback, ReleaseCallback release) {
    @autoreleasepool {
        SonaMediaPlayer *media = (__bridge SonaMediaPlayer *)player;
        SonaAudioEvents *events = [[SonaAudioEvents alloc] init];
        events.context = context;
        events.callback = callback;
        events.releaseContext = release;
        NSURL *source = [NSURL URLWithString:[NSString stringWithUTF8String:url]];
        if (!source) return false;
        AVPlayerItem *item = [AVPlayerItem playerItemWithURL:source];
        media.events = events;
        media.item = item;
        media.player.volume = volume;
        media.endObserver = [NSNotificationCenter.defaultCenter
            addObserverForName:AVPlayerItemDidPlayToEndTimeNotification object:item queue:nil
            usingBlock:^(__unused NSNotification *note) { [events send:SonaAudioEnded error:nil]; }];
        media.failureObserver = [NSNotificationCenter.defaultCenter
            addObserverForName:AVPlayerItemFailedToPlayToEndTimeNotification object:item queue:nil
            usingBlock:^(NSNotification *note) {
                [events send:SonaAudioFailed error:note.userInfo[AVPlayerItemFailedToPlayToEndTimeErrorKey]];
            }];
        [item addObserver:media forKeyPath:@"status" options:NSKeyValueObservingOptionNew | NSKeyValueObservingOptionInitial
                  context:item_status_context];
        [media.player addObserver:media forKeyPath:@"timeControlStatus" options:0 context:playback_status_context];
        [media.player replaceCurrentItemWithPlayerItem:item];
        if (autoplay) [media.player play];
        return true;
    }
}

void sona_player_play(void *player, bool playing) {
    @autoreleasepool {
        AVPlayer *native = ((__bridge SonaMediaPlayer *)player).player;
        if (playing) [native play];
        else [native pause];
    }
}

void sona_player_volume(void *player, double volume) {
    @autoreleasepool {
        ((__bridge SonaMediaPlayer *)player).player.volume = volume;
    }
}

int32_t sona_player_state(void *player) {
    @autoreleasepool {
        SonaMediaPlayer *media = (__bridge SonaMediaPlayer *)player;
        switch (media.player.timeControlStatus) {
            case AVPlayerTimeControlStatusPaused: return 1;
            case AVPlayerTimeControlStatusWaitingToPlayAtSpecifiedRate: return 2;
            case AVPlayerTimeControlStatusPlaying: return 3;
        }
    }
    return 0;
}

double sona_player_time(void *player, bool duration) {
    // Position is polled on the Rust player thread, which has no AppKit pool.
    @autoreleasepool {
        SonaMediaPlayer *media = (__bridge SonaMediaPlayer *)player;
        return CMTimeGetSeconds(duration ? media.item.duration : media.player.currentTime);
    }
}

void sona_player_seek(void *player, double seconds) {
    @autoreleasepool {
        SonaMediaPlayer *media = (__bridge SonaMediaPlayer *)player;
        SonaAudioEvents *events = media.events;
        [media.player seekToTime:CMTimeMakeWithSeconds(seconds, 1000000)
                 toleranceBefore:kCMTimeZero toleranceAfter:kCMTimeZero
               completionHandler:^(BOOL finished) {
                   if (finished) [events send:SonaAudioSeeked error:nil];
               }];
    }
}
