//! The column on the right: the server and its channels, with the people in them.

use gpui::{
    Bounds, ClickEvent, Context, Div, FontWeight, KeyDownEvent, Pixels, Role, ScrollHandle, Window,
    canvas, div, fill, point, prelude::*, px, rgb, size,
};

use super::View;
use super::look::{
    BACKGROUND, COBALT, COBALT_SOFT, FOCUS, HOVER, INK, INK_SOFT, LINE, SIDE, picture,
};
use super::part::{Part, part};
use super::people::{count, sign};
use crate::link::Intent;
use crate::model::{Item, PersonState, Row};

/// Deeper channels move no further to the right, so that something of the name stays.
const DEEPEST: usize = 6;

impl View {
    pub(super) fn side(&self, narrow: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let rows = self.model.rows(&self.folded);
        let cursor = self.cursor_in(&rows);
        let focused = self.channels.is_focused(window);
        let by_keyboard = focused && window.last_input_was_keyboard();
        let server = self.model.server.clone();
        div()
            .w(px(if narrow { 236. } else { 288. }))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(SIDE))
            .border_l_1()
            .border_color(rgb(LINE))
            .child(
                part("server", Role::Label, format!("Server {server}"))
                    .m(px(12.))
                    .h(px(44.))
                    .px(px(12.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(BACKGROUND))
                    .text_size(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .child(picture("server", 16., INK))
                    .child(div().min_w_0().truncate().child(server)),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        part("channels", Role::Tree, "Channels")
                            .track_focus(&self.channels)
                            .on_key_down(cx.listener(Self::channel_key))
                            .track_scroll(&self.scroll)
                            .size_full()
                            .overflow_y_scroll()
                            .px(px(12.))
                            .pb(px(12.))
                            .children(rows.iter().enumerate().map(|(index, row)| {
                                let here = Some(index) == cursor;
                                self.row(*row, here && focused, here && by_keyboard, cx)
                                    .when(here, |row| row.aria_active_descendant())
                                    .aria_selected(here)
                            })),
                    )
                    .child(position(self.scroll.clone())),
            )
    }

    fn row(&self, row: Row, marked: bool, ring: bool, cx: &mut Context<Self>) -> Part {
        let inset = px(16. * (row.depth.min(DEEPEST)) as f32);
        let line = match row.item {
            Item::Channel(id) => self.channel(id, row.open, inset, cx),
            Item::User(session) => self.user(session, inset),
        };
        line.aria_level(row.depth + 1)
            .w_full()
            .pr(px(6.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(6.))
            .border_2()
            .border_color(gpui::transparent_black())
            .hover(|style| style.bg(rgb(HOVER)))
            .when(marked, |line| line.bg(rgb(HOVER)))
            .when(ring, |line| line.border_color(rgb(FOCUS)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.cursor = row.item;
                if event.click_count() == 2 {
                    this.join(cx);
                }
                cx.notify();
            }))
    }

    fn channel(&self, id: u32, open: Option<bool>, inset: Pixels, cx: &mut Context<Self>) -> Part {
        let name = self.model.channel_name(id).to_owned();
        let people = self
            .model
            .users
            .values()
            .filter(|user| user.channel == id)
            .count();
        let ours = self.model.own_channel() == Some(id);
        let colour = if ours { COBALT } else { INK };
        let label = format!(
            "{name}, {}{}",
            count(people),
            if ours { ", you are here" } else { "" }
        );
        part(format!("channel-{id}"), Role::TreeItem, label)
            .when_some(open, |line, open| line.aria_expanded(open))
            .h(px(32.))
            .pl(inset)
            .gap(px(2.))
            .text_color(rgb(colour))
            .font_weight(FontWeight::BOLD)
            .when(ours, |line| line.bg(rgb(COBALT_SOFT)))
            .child(match open {
                // Not a stop for Tab: in the list, Left and Right do this.
                Some(open) => part(
                    format!("channel-{id}-fold"),
                    Role::Button,
                    format!("{} {name}", if open { "Fold" } else { "Unfold" }),
                )
                .size(px(26.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fold(id, open);
                    // Not also a click on the channel.
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(picture(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    16.,
                    colour,
                ))
                .into_any_element(),
                None => div().size(px(26.)).flex_none().into_any_element(),
            })
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(if ours { COBALT } else { INK_SOFT }))
                    .child(people.to_string()),
            )
    }

    fn user(&self, session: u32, inset: Pixels) -> Part {
        let name = self.name(session);
        let state = self.model.person(session, self.known);
        let (sign, colour) = sign(state);
        let speaks = state == PersonState::Speaking;
        part(
            format!("user-{session}"),
            Role::TreeItem,
            format!("{name}, {}", state.text()),
        )
        .h(px(26.))
        .pl(px(12.) + inset)
        .gap(px(8.))
        .when(speaks, |line| {
            line.font_weight(FontWeight::BOLD).text_color(rgb(COBALT))
        })
        .child(div().flex_1().min_w_0().truncate().child(name))
        .children(sign.map(|sign| picture(sign, 14., colour)))
    }

    /// The line with the cursor. If it is gone, that is the channel we are in, or the first line.
    fn cursor_in(&self, rows: &[Row]) -> Option<usize> {
        let find = |item| rows.iter().position(|row| row.item == item);
        let ours = || self.model.own_channel().map(Item::Channel).and_then(find);
        find(self.cursor)
            .or_else(ours)
            .or(if rows.is_empty() { None } else { Some(0) })
    }

    fn fold(&mut self, id: u32, fold: bool) {
        if fold {
            self.folded.insert(id);
        } else {
            self.folded.remove(&id);
        }
        let rows = self.model.rows(&self.folded);
        if !rows.iter().any(|row| row.item == self.cursor) {
            self.cursor = Item::Channel(id);
        }
    }

    fn join(&mut self, cx: &mut Context<Self>) {
        if let Item::Channel(id) = self.cursor
            && self.model.own_channel() != Some(id)
        {
            self.send(Intent::Join(id), cx);
        }
    }

    fn channel_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.model.rows(&self.folded);
        let Some(index) = self.cursor_in(&rows) else {
            return;
        };
        if event.keystroke.modifiers.modified() {
            return;
        }
        let row = rows[index];
        self.cursor = row.item;
        let last = rows.len() - 1;
        let next = match (event.keystroke.key.as_str(), row.item, row.open) {
            ("up", ..) => index.saturating_sub(1),
            ("down", ..) => (index + 1).min(last),
            ("home", ..) => 0,
            ("end", ..) => last,
            ("right", Item::Channel(id), Some(false)) => {
                self.fold(id, false);
                index
            }
            ("right", _, Some(true)) => (index + 1).min(last),
            ("left", Item::Channel(id), Some(true)) => {
                self.fold(id, true);
                index
            }
            // To the channel around this line.
            ("left", ..) => rows[..index]
                .iter()
                .rposition(|above| above.depth < row.depth)
                .unwrap_or(index),
            ("right", ..) => index,
            ("enter", ..) if !event.is_held => {
                self.join(cx);
                index
            }
            _ => return,
        };
        if next != index {
            self.cursor = rows[next].item;
        }
        self.scroll.scroll_to_item(next);
        cx.stop_propagation();
        cx.notify();
    }
}

/// A thin bar that shows which part of the list is visible. GPUI scrolls but draws nothing. It comes
/// after the list, so it knows the sizes of the same frame.
fn position(scroll: ScrollHandle) -> impl IntoElement {
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut gpui::App| {
        let hidden = scroll.max_offset().y;
        if hidden < px(1.) {
            return;
        }
        let all = bounds.size.height + hidden;
        let length = (bounds.size.height * (bounds.size.height / all)).max(px(24.));
        let top = (bounds.size.height - length) * (-scroll.offset().y / hidden).clamp(0., 1.);
        let place = bounds.origin + point(bounds.size.width - px(6.), top);
        let bar = Bounds::new(place, size(px(4.), length));
        window.paint_quad(fill(bar, rgb(INK_SOFT)).corner_radii(px(2.)));
    };
    canvas(|_, _, _| (), paint).absolute().inset_0()
}
