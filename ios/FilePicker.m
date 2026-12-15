// iOS Files picker for "Mods & Resource Packs → Import".
//
// The Rust side (src/mods/mod.rs) calls rc_present_import_picker() with the
// path of Documents/mods/.inbox. Picked files (.lua, .png, .zip, .json) are
// copied there; the game polls the inbox and imports them.
#import <UIKit/UIKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

@interface RCImportDelegate : NSObject <UIDocumentPickerDelegate>
@property(nonatomic, copy) NSString *destination;
@end

static RCImportDelegate *rc_delegate = nil;

@implementation RCImportDelegate

- (void)documentPicker:(UIDocumentPickerViewController *)controller
    didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    NSFileManager *fm = [NSFileManager defaultManager];
    [fm createDirectoryAtPath:self.destination withIntermediateDirectories:YES attributes:nil error:nil];
    for (NSURL *url in urls) {
        BOOL scoped = [url startAccessingSecurityScopedResource];
        NSString *target = [self.destination stringByAppendingPathComponent:url.lastPathComponent];
        [fm removeItemAtPath:target error:nil];
        NSError *error = nil;
        if (![fm copyItemAtURL:url toURL:[NSURL fileURLWithPath:target] error:&error]) {
            NSLog(@"RustCraft: could not import %@: %@", url.lastPathComponent, error);
        }
        if (scoped) {
            [url stopAccessingSecurityScopedResource];
        }
    }
    rc_delegate = nil;
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)controller {
    rc_delegate = nil;
}

@end

static UIViewController *rc_top_view_controller(void) {
    UIWindow *window = nil;
    for (UIScene *scene in [UIApplication sharedApplication].connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        for (UIWindow *w in ((UIWindowScene *)scene).windows) {
            if (w.isKeyWindow || window == nil) {
                window = w;
            }
        }
    }
    UIViewController *vc = window.rootViewController;
    while (vc.presentedViewController != nil) {
        vc = vc.presentedViewController;
    }
    return vc;
}

void rc_present_import_picker(const char *destination) {
    if (destination == NULL) {
        return;
    }
    NSString *path = [NSString stringWithUTF8String:destination];
    dispatch_async(dispatch_get_main_queue(), ^{
        UIViewController *top = rc_top_view_controller();
        if (top == nil || rc_delegate != nil) {
            return;
        }
        NSMutableArray<UTType *> *types = [NSMutableArray arrayWithObjects:UTTypeZIP, UTTypePNG, UTTypeJSON,
                                                                           UTTypePlainText, nil];
        UTType *lua = [UTType typeWithFilenameExtension:@"lua"];
        if (lua != nil) {
            [types addObject:lua];
        }
        [types addObject:UTTypeData];
        UIDocumentPickerViewController *picker =
            [[UIDocumentPickerViewController alloc] initForOpeningContentTypes:types asCopy:YES];
        picker.allowsMultipleSelection = YES;
        rc_delegate = [RCImportDelegate new];
        rc_delegate.destination = path;
        picker.delegate = rc_delegate;
        [top presentViewController:picker animated:YES completion:nil];
    });
}
