//! The large column: the people in our channel, each with their state in words.

use gpui::{Div, FontWeight, Role, div, prelude::*, px, rgb};

use super::View;
use super::look::{COBALT, COBALT_SOFT, INK_SOFT, LINE, RED, picture};
use super::part::{Part, part};
use super::scroll::scrolls;
use crate::model::PersonState;

/// The picture and the colour for a state. The words always stand next to it or in the name.
pub fn sign(state: PersonState) -> (Option<&'static str>, u32) {
    match state {
        PersonState::Unknown | PersonState::Quiet => (None, INK_SOFT),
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
    pub(super) fn people(&self, narrow: bool, low: bool) -> Div {
        let channel = self.model.own_channel();
        let name = channel.map_or_else(String::new, |id| self.model.channel_name(id));
        let people = channel.map_or_else(Vec::new, |id| self.model.people(id));
        let count = count(people.len());
        let side = px(if narrow { 20. } else { 32. });
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                part("people-title", Role::Heading, format!("{name}, {count}"))
                    .aria_level(1)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .px(side)
                    .py(px(if low { 8. } else { 12. }))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(18.))
                            .line_height(px(32.))
                            .font_weight(FontWeight::BOLD)
                            .child(name.clone()),
                    )
                    .child(div().flex_none().text_color(rgb(INK_SOFT)).child(count)),
            )
            .child(scrolls(
                &self.people_scroll,
                part("people", Role::List, format!("People in {name}"))
                    .track_scroll(&self.people_scroll)
                    .size_full()
                    .overflow_y_scroll()
                    .px(side)
                    .py(px(if low { 8. } else { 16. }))
                    .children(people.iter().map(|(session, _)| self.person(*session, low))),
            ))
    }

    fn person(&self, session: u32, low: bool) -> Part {
        let name = self.model.user_name(session);
        let state = self.model.person(session, self.known);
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
            format!("{name}, {}", state.text()),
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
                        .child(state.text()),
                ),
        )
    }
}

pub fn count(people: usize) -> String {
    if people == 1 {
        "1 person".into()
    } else {
        format!("{people} people")
    }
}
