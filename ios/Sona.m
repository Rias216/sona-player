#import "Sona.h"
#import <QuartzCore/QuartzCore.h>

void *gpui_ios_get_window(void);
UIViewController *gpui_ios_view_controller(void *);
bool gpui_ios_request_frame(void *);
void gpui_ios_set_frame_waker(void *, void (*)(void *), void *);
void gpui_ios_did_become_active(void *);
void gpui_ios_will_resign_active(void *);

@interface SonaScene : UIResponder <UIWindowSceneDelegate>
@property(nonatomic, strong) UIWindow *window;
@property(nonatomic, strong) CADisplayLink *display;
@property(nonatomic, strong) UIScreenEdgePanGestureRecognizer *back;
@property(nonatomic) void *gpui;
@property(nonatomic) BOOL active;
@end

static __weak SonaScene *scene;

UIViewController *sona_controller(void) {
    return scene.window.rootViewController;
}

void sona_feedback(int32_t kind) {
    if (kind) [[[UIImpactFeedbackGenerator alloc] initWithStyle:UIImpactFeedbackStyleLight] impactOccurred];
    else [[[UISelectionFeedbackGenerator alloc] init] selectionChanged];
}

void sona_back_enabled(bool enabled) {
    scene.back.enabled = enabled;
}

void sona_copy(const char *text) {
    [UIPasteboard.generalPasteboard setItems:@[@{@"public.utf8-plain-text": @(text)}]
        options:@{UIPasteboardOptionLocalOnly: @YES,
                  UIPasteboardOptionExpirationDate: [NSDate dateWithTimeIntervalSinceNow:300]}];
}

char *sona_paste(void) {
    const char *text = UIPasteboard.generalPasteboard.string.UTF8String;
    return text ? strdup(text) : NULL;
}

bool sona_share(const char *link) {
    UIViewController *root = sona_controller();
    NSURL *url = [NSURL URLWithString:@(link)];
    if (!url || !root || root.presentedViewController) return false;
    UIActivityViewController *vc = [[UIActivityViewController alloc]
        initWithActivityItems:@[url] applicationActivities:nil];
    vc.popoverPresentationController.sourceView = root.view;
    vc.popoverPresentationController.sourceRect = CGRectMake(CGRectGetMidX(root.view.bounds),
        CGRectGetMidY(root.view.bounds), 1, 1);
    [root presentViewController:vc animated:YES completion:nil];
    return true;
}

static void wake(void *context) {
    if (scene.active) scene.display.paused = NO;
}

void sona_ready(void) {
    sona_controller().view.accessibilityIdentifier = @"Sona";
}

void sona_page(const char *name) {
    UIView *view = sona_controller().view;
    NSString *label = @(name);
    if (![view.accessibilityLabel isEqualToString:label]) {
        view.accessibilityLabel = label;
        UIAccessibilityPostNotification(UIAccessibilityScreenChangedNotification, label);
    }
}

static void openLinks(NSSet<UIOpenURLContext *> *contexts) {
    for (UIOpenURLContext *context in contexts) {
        NSURL *url = context.URL;
        NSString *text = nil;
        if ([url.scheme isEqualToString:@"sona-theme"]) text = url.absoluteString;
        if ([url.scheme isEqualToString:@"sona"] && [url.host isEqualToString:@"open"]) {
            for (NSURLQueryItem *item in [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO].queryItems)
                if ([item.name isEqualToString:@"url"]) text = item.value;
        }
        if (text.length && text.length <= 8192) sona_link(text.UTF8String, false);
    }
}

@implementation SonaScene
- (void)scene:(UIScene *)incoming willConnectToSession:(UISceneSession *)session
      options:(UISceneConnectionOptions *)options {
    scene = self;
    NSURL *dir = [NSFileManager.defaultManager URLsForDirectory:NSApplicationSupportDirectory
                                                     inDomains:NSUserDomainMask].firstObject;
#if DEBUG && TARGET_OS_SIMULATOR
    if (getenv("SONA_UI_TEST")) dir = [dir URLByAppendingPathComponent:@"SimulatorTests"];
#endif
    NSError *error = nil;
    if (![NSFileManager.defaultManager createDirectoryAtURL:dir withIntermediateDirectories:YES
                                                attributes:nil error:&error]) {
        NSLog(@"Cannot open Sona data directory: %@", error);
        return;
    }
    NSURL *downloads = [dir URLByAppendingPathComponent:@"downloads"];
    [NSFileManager.defaultManager createDirectoryAtURL:downloads withIntermediateDirectories:YES
                                            attributes:nil error:nil];
    [downloads setResourceValue:@YES forKey:NSURLIsExcludedFromBackupKey error:nil];
#if DEBUG && TARGET_OS_SIMULATOR
    if (getenv("SONA_UI_TEST")) {
        if (getenv("SONA_SEED")) {
            NSString *identifier = @"sonatest001";
            NSDictionary *track = @{@"id": identifier, @"title": @"Audio check", @"artist": @"Sona", @"duration": @30};
            NSURL *file = [downloads URLByAppendingPathComponent:@"sonatest001.m4a"];
            [NSFileManager.defaultManager removeItemAtURL:file error:nil];
            [NSFileManager.defaultManager copyItemAtURL:[NSBundle.mainBundle URLForResource:@"fixture" withExtension:@"m4a"]
                                                  toURL:file error:&error];
            NSAssert(!error, @"Missing test fixture: %@", error);
            [[NSJSONSerialization dataWithJSONObject:track options:0 error:nil]
                writeToURL:[downloads URLByAppendingPathComponent:@"sonatest001.json"] atomically:YES];
            [[NSJSONSerialization dataWithJSONObject:@[track] options:0 error:nil]
                writeToURL:[dir URLByAppendingPathComponent:@"queue.json"] atomically:YES];
            [NSFileManager.defaultManager removeItemAtURL:[dir URLByAppendingPathComponent:@"cursor.json"] error:nil];
        }
    }
#endif
    self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)incoming];
    self.gpui = sona_start(dir.fileSystemRepresentation);
    if (!self.gpui) { NSLog(@"Could not initialize Sona"); return; }
    UIViewController *root = gpui_ios_view_controller(self.gpui);
    self.window.rootViewController = root;
#if DEBUG && TARGET_OS_SIMULATOR
    if (getenv("SONA_UI_TEST")) root.view.isAccessibilityElement = YES;
#endif
    self.back = [[UIScreenEdgePanGestureRecognizer alloc] initWithTarget:self action:@selector(goBack:)];
    self.back.edges = UIRectEdgeLeft;
    self.back.enabled = NO;
    [root.view addGestureRecognizer:self.back];
    [self.window makeKeyAndVisible];
    self.display = [CADisplayLink displayLinkWithTarget:self selector:@selector(draw:)];
    float hz = self.window.screen.maximumFramesPerSecond;
    self.display.preferredFrameRateRange = CAFrameRateRangeMake(30, hz, hz);
    self.display.paused = YES;
    [self.display addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    gpui_ios_set_frame_waker(self.gpui, wake, NULL);
    sona_install_media();
    openLinks(options.URLContexts);
}

- (void)goBack:(UIScreenEdgePanGestureRecognizer *)gesture {
    if (gesture.state == UIGestureRecognizerStateEnded &&
        ([gesture translationInView:gesture.view].x > 64 || [gesture velocityInView:gesture.view].x > 500))
        sona_back();
}

- (void)draw:(CADisplayLink *)link {
    link.paused = !gpui_ios_request_frame(self.gpui);
}

- (void)scene:(UIScene *)incoming openURLContexts:(NSSet<UIOpenURLContext *> *)contexts {
    openLinks(contexts);
}

- (void)sceneDidBecomeActive:(UIScene *)incoming {
    self.active = YES;
    gpui_ios_did_become_active(NULL);
    self.display.paused = NO;
}

- (void)sceneWillResignActive:(UIScene *)incoming {
    self.active = NO;
    self.display.paused = YES;
    gpui_ios_will_resign_active(NULL);
}

- (void)sceneDidDisconnect:(UIScene *)incoming {
    gpui_ios_set_frame_waker(self.gpui, NULL, NULL);
    [self.display invalidate];
    self.window.rootViewController = nil;
}
@end

@interface SonaApp : UIResponder <UIApplicationDelegate>
@end
@implementation SonaApp
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass(SonaApp.class));
    }
}
