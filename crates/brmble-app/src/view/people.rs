//! The large column: the people in our channel, each with their state in words, and how loud they are
//! for us.

use brmble_client::call::Level;
use gpui::{App, Context, Div, FontWeight, Role, Toggled, div, prelude::*, px, rgb};

use super::View;
use super::look::{
    BACKGROUND, COBALT, COBALT_SOFT, FOCUS, HOVER, INK, INK_SOFT, LINE, RED, RED_LIGHT, RED_SOFT,
    picture,
};
use super::part::{Part, button, part};
use super::scroll::scrolls;
use crate::link::Intent;
use crate::model::{PersonState, Stage};
use crate::sound::{MOST, from_percent, percent};

/// How much one click changes, in percent.
const STEP: u32 = 10;

/// The picture and the colour for a state. The words always stand next to it or in the name.
pub fn sign(state: PersonState) -> (Option<&'static str>, u32) {
    match state {
        PersonState::Unknown | PersonState::Quiet => (None, INK_SOFT),
        PersonState::MutedByUs => (Some("headphones-off"), INK_SOFT),
        PersonState::Speaking => (Some("speak"), COBALT),
        PersonState::Deafened | PersonState::DeafenedByAdministrator => {
            (Some("headphones-off"), RED)
        }
        PersonState::Muted | PersonState::MutedByAdministrator | PersonState::NotAllowed => {
            (Some("mic-off"), RED)
        }
    }
}

impl View {
    pub(super) fn people(&mut self, narrow: bool, low: bool, cx: &mut Context<Self>) -> Div {
        let own = self.model.own_channel();
        let channel = own.filter(|_| !self.chat.open).or(self.chat_channel());
        let name = channel.map_or_else(String::new, |id| self.model.channel_name(id));
        let people = channel.map_or_else(Vec::new, |id| self.model.people(id));
        let count = count(people.len());
        let side = px(if narrow { 20. } else { 32. });
        let title = part("people-title", Role::Heading, format!("{name}, {count}"))
            .aria_level(1)
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(18.))
                    .line_height(px(32.))
                    .font_weight(FontWeight::BOLD)
                    .child(name.clone()),
            )
            .child(div().flex_none().text_color(rgb(INK_SOFT)).child(count));
        let column = div().flex_1().min_w_0().min_h_0().flex().flex_col().child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(12.))
                .px(side)
                .py(px(if low { 8. } else { 12. }))
                .border_b_1()
                .border_color(rgb(LINE))
                .child(title)
                .child(self.tabs(cx)),
        );
        if self.chat.open {
            return column.child(self.chat(&name, narrow, low, cx));
        }
        column.child(scrolls(
            self.people_scroll.handle(),
            part("people", Role::List, format!("People in {name}"))
                .track_scroll(self.people_scroll.handle())
                .size_full()
                .overflow_y_scroll()
                .px(side)
                .py(px(if low { 8. } else { 16. }))
                .children(people.iter().map(|(session, _)| {
                    let open = self.adjusted == Some(*session) && self.can_adjust(*session);
                    div()
                        .child(self.person(*session, low, cx))
                        .children(open.then(|| self.volume(*session, cx)))
                })),
        ))
    }

    fn person(&self, session: u32, low: bool, cx: &mut Context<Self>) -> Part {
        let name = self.model.user_name(session);
        let state = self.model.person(session, self.known);
        let level = self.model.level(session);
        let volume = (level.volume != 1.).then(|| format!("{} %", percent(level)));
        let words = match &volume {
            // An old one says nothing about now.
            Some(volume) if state != PersonState::Unknown => {
                format!("{}, {volume}", state.text())
            }
            _ => state.text().into(),
        };
        let button = self
            .can_adjust(session)
            .then(|| self.volume_button(session, &name, cx));
        let (sign, colour) = sign(state);
        let first: String = name
            .chars()
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        part(
            format!("person-{session}"),
            Role::ListItem,
            format!("{name}, {words}"),
        )
        .h(px(if low { 52. } else { 60. }))
        .flex()
        .items_center()
        .gap(px(16.))
        .child(
            div()
                .size(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(COBALT_SOFT))
                .text_color(rgb(COBALT))
                .font_weight(FontWeight::BOLD)
                .child(first),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(17.))
                        .line_height(px(22.))
                        .font_weight(FontWeight::BOLD)
                        .child(name),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(15.))
                        .text_color(rgb(colour))
                        .children(sign.map(|sign| picture(sign, 14., colour)))
                        .child(words),
                ),
        )
        .children(button)
    }

    /// Without a connection there is nobody to hear.
    fn can_adjust(&self, session: u32) -> bool {
        session != self.model.me && self.model.stage == Stage::Online
    }

    fn volume_button(&self, session: u32, name: &str, cx: &mut Context<Self>) -> Part {
        let open = self.adjusted == Some(session);
        let name = format!("Volume of {name}");
        let id = format!("person-{session}-sound");
        self.person_button(id, name, "Volume", false, cx)
            .about(self.who(session))
            .aria_expanded(open)
            .when(open, |button| button.bg(rgb(COBALT_SOFT)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.adjusted = (!open).then_some(session);
                cx.notify();
            }))
    }

    /// What changes when the server gives a session to somebody else.
    fn who(&self, session: u32) -> String {
        let hash = self.model.users.get(&session).and_then(|user| user.hash);
        format!("{hash:?} {}", self.model.user_name(session))
    }

    /// The line below a person. All of it is only for us, and the others do not see it.
    fn volume(&self, session: u32, cx: &mut Context<Self>) -> Part {
        let name = self.model.user_name(session);
        let level = self.model.level(session);
        let muted = level.muted && self.known;
        let volume = if self.known {
            format!("{} %", percent(level))
        } else {
            "unknown".into()
        };
        let id = |what: &str| format!("person-{session}-{what}");
        let label = format!("Mute {name} for me");
        let mute = self
            .person_button(id("mute"), label, "Mute for me", muted, cx)
            .about(self.who(session))
            .aria_toggled(match (self.known, muted) {
                (false, _) => Toggled::Mixed,
                (true, true) => Toggled::True,
                (true, false) => Toggled::False,
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_level(session, cx, |level| Level {
                    muted: !level.muted,
                    ..level
                });
            }));
        let step = |what, name, text, change: fn(u32) -> u32, cx: &mut Context<Self>| {
            self.person_button(id(what), name, text, false, cx)
                .about(self.who(session))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_level(session, cx, |level| {
                        from_percent(change(percent(level)), level.muted)
                    });
                }))
        };
        let quieter = |volume: u32| volume.saturating_sub(STEP);
        let louder = |volume: u32| (volume + STEP).min(MOST);
        part(id("level"), Role::Group, format!("Volume of {name}"))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(56.))
            .pb(px(12.))
            .child(mute)
            .child(step(
                "quieter",
                format!("{name} quieter"),
                "Quieter",
                quieter,
                cx,
            ))
            .child(
                part(id("volume"), Role::Status, format!("Volume: {volume}"))
                    .w(px(64.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .font_weight(FontWeight::BOLD)
                    .child(volume),
            )
            .child(step(
                "louder",
                format!("{name} louder"),
                "Louder",
                louder,
                cx,
            ))
    }

    /// From what was asked last, so that quick clicks count.
    fn set_level(&mut self, session: u32, cx: &mut Context<Self>, change: impl Fn(Level) -> Level) {
        let Some(user) = self.model.users.get(&session) else {
            return;
        };
        let hash = user.hash;
        let level = self.front.asked_level(session);
        let level = change(level.unwrap_or_else(|| self.model.level(session)));
        self.send(
            Intent::Level {
                session,
                hash,
                level,
            },
            cx,
        );
    }

    /// `name` is for screen readers and says who it is about, `text` is on the button.
    fn person_button(
        &self,
        id: String,
        name: String,
        text: &'static str,
        red: bool,
        cx: &App,
    ) -> Part {
        let hover = if red { RED_SOFT } else { HOVER };
        let button = button(id, name, FOCUS, BACKGROUND, hover)
            .h(px(32.))
            .border_color(rgb(if red { RED_LIGHT } else { LINE }))
            .text_color(rgb(INK))
            .when(red, |button| button.bg(rgb(RED_LIGHT)))
            .child(text);
        self.people_scroll.stop(button, cx)
    }
}

pub fn count(people: usize) -> String {
    if people == 1 {
        "1 person".into()
    } else {
        format!("{people} people")
    }
}
