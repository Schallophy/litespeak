//! The common root for every shell window.
//!
//! Window-level actions live here so a new child window gets them by wrapping
//! its content once, instead of copying the same handlers into every root view.

use gpui::{Context, Entity, Render, Window, div, prelude::*};

pub(crate) struct WindowRoot<V: Render> {
    content: Entity<V>,
}

impl<V: Render> WindowRoot<V> {
    pub(crate) fn new(content: Entity<V>) -> Self {
        Self { content }
    }
}

impl<V: Render> Render for WindowRoot<V> {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .when_some(crate::typography::desktop_font_family(), |root, family| {
                root.font_family(family)
            })
            .on_action(|_: &crate::CloseWindow, window, _| window.remove_window())
            .child(self.content.clone())
    }
}
