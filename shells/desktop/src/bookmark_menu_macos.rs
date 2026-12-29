//! Configures native AppKit alternates on the bookmark items built by GPUI.

#![allow(unexpected_cfgs)]

use cocoa::base::{YES, id, nil};
use cocoa::foundation::NSString;
use objc::{class, msg_send, sel, sel_impl};

pub(crate) fn install_alternates(title: &str, bookmark_count: usize) {
    if bookmark_count == 0 {
        return;
    }

    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let main_menu: id = msg_send![app, mainMenu];
        let title = NSString::alloc(nil).init_str(title);
        let root_item: id = msg_send![main_menu, itemWithTitle: title];
        let _: () = msg_send![title, release];
        let menu: id = msg_send![root_item, submenu];
        let count: isize = msg_send![menu, numberOfItems];
        if count as usize != bookmark_count * 2 + 2 {
            return;
        }

        // AppKit folds adjacent items with matching key equivalents (including
        // an empty one) and different modifiers into a single visible row.
        const OPTION: usize = 1 << 19; // NSEventModifierFlagOption
        let key = NSString::alloc(nil).init_str("");
        for index in (0..bookmark_count * 2).step_by(2) {
            let primary: id = msg_send![menu, itemAtIndex: index as isize];
            let alternate: id = msg_send![menu, itemAtIndex: index as isize + 1];
            let _: () = msg_send![primary, setKeyEquivalent: key];
            let _: () = msg_send![primary, setKeyEquivalentModifierMask: 0_usize];
            let _: () = msg_send![alternate, setKeyEquivalent: key];
            let _: () = msg_send![alternate, setKeyEquivalentModifierMask: OPTION];
            let _: () = msg_send![alternate, setAlternate: YES];
        }
        let _: () = msg_send![key, release];
    }
}
