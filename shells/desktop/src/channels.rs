//! The left-column channel tree for a live session.

use std::collections::HashMap;

use gpui::{Context, Div, div, prelude::*, px, rgb};
use gpui_kit::component::scroll::ScrollableElement;

use crate::app::Desktop;
use crate::theme::*;

impl Desktop {
    /// The channel tree.
    ///
    /// Its width is the panel group's business: the group lays it out at the
    /// width the user gave it and draws the divider beside it.
    pub(crate) fn render_channels(&self, _cx: &mut Context<Self>) -> Div {
        let Some(connection) = &self.connection else {
            return div()
                .size_full()
                .bg(rgb(SIDEBAR))
                .debug_selector(|| "channel-tree".to_string());
        };

        let snapshot = &connection.snapshot;
        let mut channels = HashMap::new();
        for channel in &snapshot.channels {
            channels.insert(channel.id, channel);
        }
        let mut counts = HashMap::new();
        for user in &snapshot.users {
            *counts.entry(user.channel_id).or_insert(0usize) += 1;
        }

        let mut rows = div().flex().flex_col().py(px(4.));
        for node in &snapshot.channel_tree {
            let Some(channel) = channels.get(&node.id) else {
                continue;
            };
            let is_current = snapshot.own_channel_id == Some(channel.id);
            let user_count = counts.get(&channel.id).copied().unwrap_or(0);
            let indent = 12. + node.depth as f32 * 14.;

            rows = rows.child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .pl(px(indent))
                    .pr(px(12.))
                    .when(is_current, |this| this.bg(rgb(SELECTED)))
                    .hover(|this| this.bg(rgb(HOVER)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_sm()
                            .text_color(if is_current { rgb(TEXT) } else { rgb(MUTED) })
                            .truncate()
                            .child(channel.name.clone()),
                    )
                    .when(user_count > 0, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("{user_count}")),
                        )
                    })
                    .when(is_current, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .w(px(2.))
                                .h_full()
                                .bg(rgb(TEXT)),
                        )
                    }),
            );
        }

        div()
            .size_full()
            .bg(rgb(SIDEBAR))
            .flex()
            .flex_col()
            .pt(px(HEADER_HEIGHT))
            .debug_selector(|| "channel-tree".to_string())
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(rows),
            )
    }
}
