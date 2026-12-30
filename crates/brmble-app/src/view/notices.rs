//! The messages above the page.

use accesskit::Live;
use brmble_update::releases::PAGE;
use gpui::{Context, Div, FontWeight, Pixels, Role, div, prelude::*, px, rgb};

use super::View;
use super::look::{COBALT_SOFT, INK, LINE, RED, RED_LIGHT, RED_SOFT};
use super::pages::other_button;
use super::part::{Part, part};
use super::scroll::SHORT;
use crate::link::Intent;
use crate::notice::{Act, ChatTrouble, Notice};
use crate::words::{clean, start};

/// Four lines.
const HIGHEST: Pixels = px(80.);

impl View {
    pub(super) fn notices(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let notices = self.model.notices(self.known);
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
        let id = format!("notice-{kind}");
        part(id.clone(), Role::Status, start(&text, SHORT))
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
                self.texts
                    .show(format!("{id}-text"), &text, HIGHEST, None, cx)
                    .flex_1()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if notice.is_trouble() { RED } else { INK })),
            )
            .children(
                notice
                    .acts()
                    .iter()
                    .zip(["act", "other"])
                    .map(|(act, place)| {
                        let (act, seen) = (*act, notice.clone());
                        other_button(format!("{id}-{place}"), act.text())
                            .about(notice.about())
                            .h(px(32.))
                            .on_click(cx.listener(move |this, _, window, cx| match act {
                                Act::TryNow => this.send(Intent::Retry, cx),
                                Act::UseHeadset => {
                                    if let Notice::Bluetooth { id, .. } = &seen {
                                        this.send(Intent::UseHeadset(id.clone()), cx);
                                    }
                                }
                                Act::ChooseDevice | Act::ChooseKey => {
                                    this.show_settings(true, window, cx);
                                }
                                Act::TryKey => this.send(Intent::TryKey, cx),
                                Act::TryChat => this.send(Intent::RetryChat, cx),
                                Act::TrustChat => {
                                    if let Notice::Chat(ChatTrouble::Certificate(new)) = &seen {
                                        this.send(Intent::TrustChat(*new), cx);
                                    }
                                }
                                Act::Close | Act::Later => {
                                    this.send(Intent::Close(seen.clone()), cx);
                                }
                                Act::Update | Act::UpdateAgain => this.send(Intent::Update, cx),
                                Act::Restart => this.send(Intent::Restart, cx),
                                Act::OpenPage => cx.open_url(PAGE),
                            }))
                    }),
            )
    }
}
