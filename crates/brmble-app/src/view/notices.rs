//! The messages above the page.

use accesskit::Live;
use gpui::{Context, Div, FontWeight, Role, div, prelude::*, px, rgb};

use super::View;
use super::look::{COBALT_SOFT, INK, LINE, RED, RED_LIGHT, RED_SOFT};
use super::pages::other_button;
use super::part::{Part, part};
use crate::link::Intent;
use crate::notice::{Act, Notice};
use crate::words::clean;

impl View {
    pub(super) fn notices(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let notices = self.model.notices();
        div()
            .flex_none()
            .children(notices.iter().map(|notice| self.notice(notice, narrow, cx)))
    }

    fn notice(&self, notice: &Notice, narrow: bool, cx: &mut Context<Self>) -> Part {
        let kind = notice.kind();
        let text = clean(&notice.text());
        let back = if notice.is_trouble() {
            RED_SOFT
        } else {
            COBALT_SOFT
        };
        part(format!("notice-{kind}"), Role::Status, text.clone())
            .a11y_synthetic_children(|tree| tree.parent_node().set_live(Live::Polite))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(if narrow { 20. } else { 32. }))
            .py(px(6.))
            .min_h(px(44.))
            .border_b_1()
            .border_color(rgb(if notice.is_trouble() { RED_LIGHT } else { LINE }))
            .bg(rgb(back))
            .text_size(px(15.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if notice.is_trouble() { RED } else { INK }))
                    .child(text),
            )
            .children(
                notice
                    .acts()
                    .iter()
                    .zip(["act", "other"])
                    .map(|(act, place)| {
                        let act = *act;
                        other_button(format!("notice-{kind}-{place}"), act.text())
                            .h(px(32.))
                            .on_click(cx.listener(move |this, _, window, cx| match act {
                                Act::TryNow => this.send(Intent::Retry, cx),
                                Act::UseHeadset => this.send(Intent::UseHeadset, cx),
                                Act::ChooseDevice => this.show_settings(true, window, cx),
                                Act::Close => this.send(Intent::Close(kind), cx),
                            }))
                    }),
            )
    }
}
