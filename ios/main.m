// RustCraft iOS entry point.
//
// All game code lives in the Rust static library (librustcraft.a). Bevy's
// #[bevy_main] attribute exports `main_rs`, which creates the UIApplication
// via winit and never returns.
#import <Foundation/Foundation.h>

extern void main_rs(void);

int main(int argc, char *argv[]) {
    @autoreleasepool {
        main_rs();
    }
    return 0;
}
