#import "Sona.h"
#import <AVFoundation/AVFoundation.h>
#import <MediaPlayer/MediaPlayer.h>

// Called from the Rust queue worker before starting a source.
bool sona_activate(void) {
    @autoreleasepool {
        NSError *error = nil;
        AVAudioSession *session = AVAudioSession.sharedInstance;
        if ([session setCategory:AVAudioSessionCategoryPlayback error:&error] &&
            [session setActive:YES error:&error]) return true;
        NSLog(@"Could not activate audio: %@", error);
        return false;
    }
}

static BOOL wasPlaying;
static BOOL resumeAfterInterruption;

static void bindCommand(MPRemoteCommand *command, const char *name) {
    command.enabled = YES;
    [command addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
        uint64_t position = 0;
        if ([event isKindOfClass:MPChangePlaybackPositionCommandEvent.class])
            position = (uint64_t)(MAX(0, ((MPChangePlaybackPositionCommandEvent *)event).positionTime) * 1000);
        return sona_remote(name, position) ? MPRemoteCommandHandlerStatusSuccess
                                           : MPRemoteCommandHandlerStatusCommandFailed;
    }];
}

void sona_install_media(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        MPRemoteCommandCenter *center = MPRemoteCommandCenter.sharedCommandCenter;
        bindCommand(center.playCommand, "play");
        bindCommand(center.pauseCommand, "pause");
        bindCommand(center.togglePlayPauseCommand, "toggle");
        bindCommand(center.nextTrackCommand, "next");
        bindCommand(center.previousTrackCommand, "previous");
        bindCommand(center.changePlaybackPositionCommand, "seek");
        NSNotificationCenter *notifications = NSNotificationCenter.defaultCenter;
        [notifications addObserverForName:AVAudioSessionInterruptionNotification object:nil
            queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
                NSDictionary *info = note.userInfo;
                if ([info[AVAudioSessionInterruptionTypeKey] unsignedIntegerValue] == AVAudioSessionInterruptionTypeBegan) {
                    resumeAfterInterruption = wasPlaying;
                    sona_remote("pause", 0);
                } else {
                    if (resumeAfterInterruption &&
                        ([info[AVAudioSessionInterruptionOptionKey] unsignedIntegerValue] & AVAudioSessionInterruptionOptionShouldResume))
                        sona_remote("play", 0);
                    resumeAfterInterruption = NO;
                }
            }];
        [notifications addObserverForName:AVAudioSessionRouteChangeNotification object:nil
            queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
                if ([note.userInfo[AVAudioSessionRouteChangeReasonKey] unsignedIntegerValue]
                    == AVAudioSessionRouteChangeReasonOldDeviceUnavailable) {
                    resumeAfterInterruption = NO;
                    sona_remote("pause", 0);
                }
            }];
    });
}

void sona_now_playing(const char *metadata, double position, double duration, bool playing) {
    @autoreleasepool {
        NSData *bytes = metadata ? [NSData dataWithBytes:metadata length:strlen(metadata)] : nil;
        NSDictionary *track = bytes ? [NSJSONSerialization JSONObjectWithData:bytes options:0 error:nil] : nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            MPNowPlayingInfoCenter *center = MPNowPlayingInfoCenter.defaultCenter;
            wasPlaying = playing;
#if DEBUG && TARGET_OS_SIMULATOR
            if (getenv("SONA_UI_TEST"))
                sona_controller().view.accessibilityValue = playing ? @"Playing" : track ? @"Paused" : @"Empty";
#endif
            if (!track) { center.nowPlayingInfo = nil; return; }
            NSMutableDictionary *info = [@{
                MPMediaItemPropertyTitle: track[@"title"] ?: @"",
                MPMediaItemPropertyArtist: track[@"artist"] ?: @"",
                MPMediaItemPropertyAlbumTitle: track[@"album"] ?: @"",
                MPMediaItemPropertyPlaybackDuration: @(duration),
                MPNowPlayingInfoPropertyElapsedPlaybackTime: @(position),
                MPNowPlayingInfoPropertyPlaybackRate: @(playing ? 1.0 : 0.0),
                MPNowPlayingInfoPropertyExternalContentIdentifier: track[@"id"],
            } mutableCopy];
            static NSString *current;
            static NSURLSessionDataTask *download;
            if ([current isEqualToString:track[@"id"]]) {
                info[MPMediaItemPropertyArtwork] = center.nowPlayingInfo[MPMediaItemPropertyArtwork];
            } else {
                [download cancel];
                current = track[@"id"];
                NSURL *url = [NSURL URLWithString:track[@"thumbnail"] ?: @""];
                if (![url.scheme isEqualToString:@"https"])
                    url = [NSURL URLWithString:[NSString stringWithFormat:@"https://i.ytimg.com/vi/%@/hqdefault.jpg",current]];
                download = [NSURLSession.sharedSession dataTaskWithURL:url completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {
                    if (!data || data.length > 4194304) return;
                    UIImage *image = [UIImage imageWithData:data];
                    if (!image) return;
                    dispatch_async(dispatch_get_main_queue(), ^{
                        if (![current isEqualToString:track[@"id"]]) return;
                        NSMutableDictionary *updated = [center.nowPlayingInfo mutableCopy];
                        updated[MPMediaItemPropertyArtwork] = [[MPMediaItemArtwork alloc]
                            initWithBoundsSize:image.size requestHandler:^UIImage *(CGSize size) { return image; }];
                        center.nowPlayingInfo = updated;
                    });
                }];
                [download resume];
            }
            center.nowPlayingInfo = info;
        });
    }
}
