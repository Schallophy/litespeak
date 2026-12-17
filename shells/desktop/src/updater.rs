//! Sparkle runs on the AppKit thread. Load it from the packaged app so a
//! regular Cargo build has no dependency on the macOS distribution SDK.

#![allow(deprecated, unexpected_cfgs)]

use std::cell::Cell;

use cocoa::base::{BOOL, YES, id, nil};
use objc::{class, msg_send, runtime::Class, sel, sel_impl};

thread_local! {
    // The controller is retained for the lifetime of the application.
    static CONTROLLER: Cell<id> = const { Cell::new(nil) };
}

pub(crate) fn start() {
    // GPUI calls this once on the main thread before creating its menus.
    unsafe {
        let main: id = msg_send![class!(NSBundle), mainBundle];
        let feed: id = msg_send![main, objectForInfoDictionaryKey: ns_string(c"SUFeedURL")];
        if feed == nil {
            return;
        }
        let frameworks: id = msg_send![main, privateFrameworksPath];
        let path: id =
            msg_send![frameworks, stringByAppendingPathComponent: ns_string(c"Sparkle.framework")];
        let framework: id = msg_send![class!(NSBundle), bundleWithPath: path];
        let loaded: BOOL = msg_send![framework, load];
        if loaded != YES {
            log::error!("Could not load the bundled Sparkle framework");
            return;
        }
        let Some(class) = Class::get("SPUStandardUpdaterController") else {
            return;
        };
        let controller: id = msg_send![class, alloc];
        let controller: id = msg_send![controller,
            initWithStartingUpdater: YES
            updaterDelegate: nil
            userDriverDelegate: nil
        ];
        CONTROLLER.set(controller);
    }
}

pub(crate) fn available() -> bool {
    CONTROLLER.get() != nil
}

pub(crate) fn check() {
    let controller = CONTROLLER.get();
    if controller != nil {
        // Sparkle handles progress, repeated requests and installation UI.
        unsafe {
            let _: () = msg_send![controller, checkForUpdates: nil];
        }
    }
}

unsafe fn ns_string(value: &std::ffi::CStr) -> id {
    unsafe { msg_send![class!(NSString), stringWithUTF8String: value.as_ptr()] }
}
