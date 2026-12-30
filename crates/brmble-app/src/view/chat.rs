//! The other half of the large column: what people wrote in our channel, and a field to write in.
//!
//! A message counts as read when it was on the screen, in an active window, with the end of the chat in
//! view. Until then the button above the column and the title of the window say how many are new.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Div, FollowMode, FontWeight, KeyDownEvent, ListAlignment, ListOffset,
    ListState, Role, SharedString, Window, div, list, prelude::*, px, rgb,
};

use super::look::{
    BACKGROUND, COBALT, COBALT_LIGHT, COBALT_SOFT, FOCUS, HOVER, INK, INK_SOFT, LINE, PALE, RED,
};
use super::pages::other_button;
use super::part::{Part, button, part};
use super::scroll::position;
use super::{Page, View};
use crate::chat::{self, Line, Person, Sending, What};
use crate::link::{Intent, Words};
use brmble_client::talk_key::KeyKind;
use brmble_client::{TextError, UserHash};

/// What fits in the field, in bytes. The server allows about as much.
pub(super) const LONGEST: usize = 4000;

/// So far outside of what is visible the list is ready, in pixels.
const AHEAD: f32 = 200.;

/// Above the first line. Without it an empty chat would look as if nobody ever wrote.
const START: &str = "Here is what people write while you are in this channel. Older messages are not here: this version cannot show them yet";

/// A line of the list.
#[derive(Clone, PartialEq, Eq)]
enum Row {
    Start,
    /// Everything below it is new.
    New,
    Line(Arc<Line>),
}

/// Who a text is for that is not sent yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum For {
    Channel(u32),
    Person(UserHash),
}

/// Drafts for so many people stay.
const PEOPLE: usize = 20;

/// What the window knows about the chat besides the model.
pub(super) struct ChatView {
    /// It is there instead of the people.
    pub open: bool,
    list: ListState,
    /// What is in the list, for this channel.
    rows: Vec<Row>,
    channel: Option<u32>,
    /// Tells whether that number still means the same channel.
    owner: u64,
    /// The field is for this person, and not for the channel. **Only the user ends that**: if he left and the field
    /// was for the channel at once, the rest of a private text would go there.
    person: Option<Person>,
    /// What the user wrote for others and did not send, with the owner of the number of a channel. It comes
    /// back with them, so that nobody else reads it.
    drafts: BTreeMap<For, (u64, String)>,
    /// The line "new" comes after this one. It stays until the user went away from what he read.
    new_after: Option<u64>,
    /// The last thing that we said about what is read. The worker needs a moment to hear it.
    reading: Option<(u32, u64)>,
    /// How many messages we wrote.
    said: u64,
    title: String,
}

impl Default for ChatView {
    fn default() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(AHEAD));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            open: false,
            list,
            rows: Vec::new(),
            channel: None,
            owner: 0,
            person: None,
            drafts: BTreeMap::new(),
            new_after: None,
            reading: None,
            said: 0,
            title: String::new(),
        }
    }
}

impl ChatView {
    /// The number of the last line, if its end was on the screen, and 0 for a chat without lines.
    fn seen(&self) -> Option<u64> {
        let end = self.rows.len().checked_sub(1)?;
        let number = match &self.rows[end] {
            Row::Line(line) => line.number,
            Row::Start | Row::New => 0,
        };
        let bounds = self.list.bounds_for_item(end)?;
        let bottom = self.list.viewport_bounds().bottom();
        (bounds.bottom() <= bottom + px(1.)).then_some(number)
    }

    /// Puts other lines in the list, and leaves those alone that stay.
    fn set(&mut self, rows: Vec<Row>) {
        let old = &self.rows;
        let same = |(one, other): &(&Row, &Row)| one == other;
        let start = old.iter().zip(&rows).take_while(same).count();
        let (left, right) = (old[start..].iter().rev(), rows[start..].iter().rev());
        let end = left.zip(right).take_while(same).count();
        if start + end < old.len().max(rows.len()) {
            self.list
                .splice(start..old.len() - end, rows.len() - end - start);
        }
        self.rows = rows;
    }

    /// Another server, or another day: what was not sent does not belong there.
    pub fn close(&mut self) {
        self.open = false;
        self.person = None;
        self.drafts.clear();
    }

    fn go_to_the_end(&self) {
        self.list.set_follow_mode(FollowMode::Tail);
    }
}

impl View {
    /// Whether the user looks at the chat now.
    fn sees_chat(&self, window: &Window) -> bool {
        self.chat.open
            && !self.settings
            && Page::from(&self.model.stage) == Page::Main
            && window.is_window_active()
    }

    /// Whether a key goes into a message, once this window is in front.
    fn writes(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.chat.open
            && !self.settings
            && Page::from(&self.model.stage) == Page::Main
            && self.words.read(cx).focus_handle().is_focused(window)
    }

    /// The call has to know it before the first key.
    pub(super) fn tell_writes(&self, window: &Window, cx: &mut Context<Self>) {
        self.front.writes(self.writes(window, cx));
        cx.notify();
    }

    /// The talk key only types now.
    pub(super) fn types_with_key(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.model.settings.kind == Some(KeyKind::Types)
            && window.is_window_active()
            && self.writes(window, cx)
    }

    /// Keeps up what is new and what is read. Many times a second, because only a frame that was drawn
    /// tells what is on the screen.
    pub(super) fn follow_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.front.writes(self.writes(window, cx));
        let channel = self.model.own_channel();
        let owner = channel.map_or(0, |channel| self.model.chat.owner(channel));
        if (self.chat.channel, self.chat.owner) != (channel, owner) {
            // A text for a person has nothing to do with it.
            let for_channel = self.chat.person.is_none();
            if for_channel {
                self.put_away(cx);
            }
            self.chat.channel = channel;
            self.chat.owner = owner;
            if for_channel {
                self.take_out(cx);
            }
            self.chat.new_after = None;
            // Another connection counts its lines from the start again.
            self.chat.reading = None;
            self.chat.rows = Vec::new();
            self.chat.list.reset(0);
            self.chat.go_to_the_end();
        }
        // If he leaves, this is the name that the user saw last.
        if let Some(person) = &mut self.chat.person
            && let Some(session) = self.model.session_of(person)
        {
            person.name = self.model.user_name(session);
        }
        if let Some(channel) = channel {
            self.drop_drafts();
            let name = match &self.chat.person {
                None => format!("Message to {}", self.model.channel_name(channel)),
                Some(person) => match self.model.name_of(person) {
                    Some(name) => format!("Message only to {name}"),
                    None => format!("{} is gone", person.name),
                },
            };
            self.words.update(cx, |field, cx| field.rename(name, cx));
        }
        let new = self.model.new_messages();
        let sees = self.sees_chat(window);
        let seen = self.chat.seen().filter(|_| sees);
        let before = self.chat.new_after;
        match channel {
            // It comes in while the user looks at the end, so it needs no line.
            Some(_) if new > 0 && seen.is_some() => {}
            Some(channel) if new > 0 => {
                let read = self.model.chat.read_until(channel);
                self.chat.new_after.get_or_insert(read);
            }
            _ if !sees => self.chat.new_after = None,
            _ => {}
        }
        if let (Some(channel), Some(number)) = (channel, seen)
            && self.model.chat.new_in(channel) > self.model.chat.new_after(channel, number).count()
            && self.chat.reading != Some((channel, number))
        {
            self.chat.reading = Some((channel, number));
            self.send(Intent::Read { channel, number }, cx);
        }
        if before != self.chat.new_after {
            cx.notify();
        }
        let title = if new > 0 && Page::from(&self.model.stage) == Page::Main {
            format!("Brmble ({})", chat::count(new))
        } else {
            "Brmble".to_owned()
        };
        if self.chat.title != title {
            window.set_window_title(&title);
            self.chat.title = title;
        }
    }

    fn is_here(&self, person: &Person) -> bool {
        self.model.session_of(person).is_some()
    }

    fn is_gone(&self, person: &Person) -> String {
        let name = &person.name;
        if self.model.is_name_taken(person) {
            format!("This {name} is not here any more, and the {name} who is here is somebody else")
        } else {
            format!("{name} is not here any more")
        }
    }

    /// Who gets what is in the field, with the owner of a number.
    fn receiver(&self) -> Option<(For, u64)> {
        match &self.chat.person {
            Some(person) => Some((For::Person(person.hash), 0)),
            None => Some((For::Channel(self.chat.channel?), self.chat.owner)),
        }
    }

    /// From now on the field is for this person, or for the channel again.
    fn write_to(&mut self, person: Option<Person>, window: &mut Window, cx: &mut Context<Self>) {
        self.put_away(cx);
        self.chat.person = person;
        self.take_out(cx);
        self.follow_chat(window, cx);
        self.write_on(window, cx);
        cx.notify();
    }

    fn put_away(&mut self, cx: &mut Context<Self>) {
        let written = self.words.read(cx).text().to_owned();
        if let Some((receiver, owner)) = self.receiver().filter(|_| !written.is_empty()) {
            self.chat.drafts.insert(receiver, (owner, written));
        }
        let people = self
            .chat
            .drafts
            .keys()
            .filter(|key| matches!(key, For::Person(_)));
        if people.clone().count() > PEOPLE
            && let Some(first) = people
                .copied()
                .find(|key| Some(*key) != self.receiver().map(|it| it.0))
        {
            self.chat.drafts.remove(&first);
        }
    }

    fn take_out(&mut self, cx: &mut Context<Self>) {
        self.drop_drafts();
        let draft = self
            .receiver()
            .and_then(|(new, _)| self.chat.drafts.remove(&new));
        let draft = draft.map(|(_, text)| text).unwrap_or_default();
        self.words.update(cx, |field, cx| field.set(&draft, cx));
    }

    /// Those of a channel that is gone, also if its number belongs to another one by now.
    fn drop_drafts(&mut self) {
        let model = &self.model;
        self.chat
            .drafts
            .retain(|receiver, (owner, _)| match receiver {
                For::Person(_) => true,
                For::Channel(id) => {
                    model.channels.contains_key(id) && model.chat.owner(*id) == *owner
                }
            });
    }

    pub(super) fn show_chat(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.open = open;
        self.follow_chat(window, cx);
        if open {
            self.fill_list();
            // What is new starts at the top, so that nobody misses the first of it.
            match self.chat.rows.iter().position(|row| *row == Row::New) {
                Some(item_ix) => self.chat.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(0.),
                }),
                None => self.chat.go_to_the_end(),
            }
            self.write_on(window, cx);
        }
        cx.notify();
    }

    pub(super) fn fill_list(&mut self) {
        let mut rows = vec![Row::Start];
        if let Some(channel) = self.model.own_channel() {
            let chat = &self.model.chat;
            let after = self.chat.new_after;
            let first = after.and_then(|after| chat.new_after(channel, after).next());
            let first = first.map(|line| line.number);
            for line in chat.lines(channel) {
                if first == Some(line.number) {
                    rows.push(Row::New);
                }
                rows.push(Row::Line(line.clone()));
            }
        }
        self.chat.set(rows);
    }

    /// The two buttons above the large column.
    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let new = self.model.new_messages();
        let chat = if new > 0 {
            format!("Chat, {}", chat::count(new))
        } else {
            "Chat".into()
        };
        let tab = |id, name: String, open: bool, bold: bool, cx: &mut Context<Self>| {
            let is_open = self.chat.open == open;
            let (back, colour) = match (is_open, bold) {
                (true, _) => (COBALT_SOFT, COBALT),
                (false, true) => (COBALT, PALE),
                (false, false) => (BACKGROUND, INK),
            };
            let hover = if !is_open && bold {
                COBALT_LIGHT
            } else {
                HOVER
            };
            part(id, Role::Tab, name.clone())
                .aria_selected(is_open)
                .tab_index(0)
                .h(px(32.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .bg(rgb(back))
                .text_color(rgb(colour))
                .font_weight(FontWeight::BOLD)
                .cursor_pointer()
                .hover(|style| style.bg(rgb(hover)))
                .focus_visible(|style| super::part::ring(style, FOCUS, BACKGROUND))
                .on_click(cx.listener(move |this, _, window, cx| this.show_chat(open, window, cx)))
                .child(name)
        };
        div()
            .flex()
            .flex_none()
            .gap(px(4.))
            .child(tab("show-people", "People".into(), false, false, cx))
            .child(tab("show-chat", chat, true, new > 0, cx))
    }

    /// In place of the people.
    pub(super) fn chat(
        &mut self,
        name: &str,
        narrow: bool,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        self.fill_list();
        let side = px(if narrow { 20. } else { 32. });
        let state = self.chat.list.clone();
        let rows = list(
            state.clone(),
            cx.processor(move |this: &mut Self, place: usize, _, cx| {
                let row = this.chat.rows.get(place).cloned();
                let row = row.map(|row| this.chat_row(&row, cx));
                div().px(side).children(row).into_any_element()
            }),
        )
        .size_full();
        let place = move || {
            let hidden = state.max_offset_for_scrollbar().y;
            (hidden, state.scroll_px_offset_for_scrollbar().y)
        };
        let below = self.below();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        part("chat", Role::Log, format!("Chat in {name}"))
                            .size_full()
                            .child(rows),
                    )
                    .child(position(place)),
            )
            .children(below.map(|new| {
                div().px(side).pt(px(4.)).flex().justify_center().child(
                    button(
                        "chat-below",
                        format!("{new}, go there"),
                        COBALT,
                        BACKGROUND,
                        HOVER,
                    )
                    .h(px(32.))
                    .bg(rgb(COBALT_SOFT))
                    .text_color(rgb(COBALT))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat.go_to_the_end();
                        cx.notify();
                    }))
                    .child(format!("{new} below")),
                )
            }))
            .child(self.writing(name, side, low, cx))
    }

    /// How many new ones there are below what is visible.
    fn below(&self) -> Option<String> {
        let new = self.model.new_messages();
        (new > 0 && !self.chat.list.is_following_tail() && self.chat.seen().is_none())
            .then(|| chat::count(new))
    }

    fn writing(&self, name: &str, side: gpui::Pixels, low: bool, cx: &mut Context<Self>) -> Div {
        let text = self.words.read(cx).text();
        let (some, full) = (!text.trim().is_empty(), text.len() + 4 > LONGEST);
        let person = self.chat.person.as_ref();
        let called = person.and_then(|person| self.model.name_of(person));
        let is_gone = person.is_some() && called.is_none();
        let only = person.map(|person| match &called {
            Some(name) => format!("Only {name} gets this"),
            None => format!("{}, so this cannot be sent", self.is_gone(person)),
        });
        let to = match &called {
            Some(called) => format!("Send only to {called}"),
            None => format!("Send to {name}"),
        };
        div()
            .flex_none()
            .px(side)
            .py(px(if low { 8. } else { 12. }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" {
                    // Otherwise it also leaves a space in the field.
                    cx.stop_propagation();
                    if !event.is_held {
                        this.write(window, cx);
                    }
                }
            }))
            .children(only.map(|only| {
                div()
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        part("chat-to", Role::Status, only.clone())
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(if is_gone { RED } else { COBALT }))
                            .child(only),
                    )
                    .child(
                        other_button("chat-to-channel", format!("Write to {name}"))
                            .flex_none()
                            .h(px(32.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.write_to(None, window, cx);
                            })),
                    )
            }))
            .children(full.then(|| {
                let text = "A message cannot be longer than this";
                part("chat-full", Role::Status, text)
                    .pb(px(4.))
                    .text_color(rgb(RED))
                    .child(text)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.words.clone()))
                    // Without a text it would do nothing.
                    .children((some && !is_gone).then(|| {
                        button("chat-send", to, COBALT, BACKGROUND, COBALT_LIGHT)
                            .h(px(44.))
                            .bg(rgb(COBALT))
                            .text_color(rgb(PALE))
                            .on_click(cx.listener(|this, _, window, cx| this.write(window, cx)))
                            .child("Send")
                    })),
            )
    }

    fn write_on(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.words.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
    }

    fn write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let words = self.words.read(cx).text().trim().to_owned();
        // The channel in which it was written, also if we are in another one since a moment.
        let Some(channel) = self.chat.channel.filter(|_| !words.is_empty()) else {
            return;
        };
        let to = self.chat.person.clone();
        // It says above the field that he is gone, and the text stays.
        if to.as_ref().is_some_and(|person| !self.is_here(person)) {
            return;
        }
        self.chat.said += 1;
        let number = self.chat.said;
        let words = Words(words);
        self.words.update(cx, |field, cx| field.set("", cx));
        // Whoever answers has read it.
        if self.chat.seen().is_some() {
            self.chat.new_after = None;
        }
        self.chat.go_to_the_end();
        self.write_on(window, cx);
        self.send(
            Intent::Say {
                number,
                channel,
                to,
                words,
            },
            cx,
        );
    }

    fn chat_row(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let small = |id: String, text: SharedString| {
            part(id, Role::Label, text.clone())
                .py(px(8.))
                .text_color(rgb(INK_SOFT))
                .child(text)
        };
        let line = match row {
            Row::Start => return small("chat-start".into(), START.into()).into_any_element(),
            Row::New => {
                let edge = || div().flex_1().h(px(1.)).bg(rgb(COBALT));
                return part("chat-new", Role::Label, "New from here")
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_color(rgb(COBALT))
                    .font_weight(FontWeight::BOLD)
                    .child(edge())
                    .child("New")
                    .child(edge())
                    .into_any_element();
            }
            Row::Line(line) => line,
        };
        let id = format!("message-{}", line.number);
        match &line.what {
            What::Away => small(
                id,
                "You were not here. Messages of that time are missing".into(),
            ),
            What::Missed(count) => {
                let text = if *count == 1 {
                    "1 message did not get here: it was too long, or there were too many".into()
                } else {
                    format!("{count} messages did not get here: too long, or too many at once")
                };
                small(id, text.into())
            }
            What::Theirs {
                name,
                text,
                pictures,
                cut,
                private,
                from,
            } => {
                let mut remarks = Vec::new();
                let answers = from
                    .clone()
                    .and_then(|person| Some((self.model.name_of(&person)?, person)));
                if *private {
                    let more = match (from, &answers) {
                        (_, Some(_)) => String::new(),
                        (Some(person), None) => format!(". {}", self.is_gone(person)),
                        (None, None) => ". You cannot answer: who wrote this has no certificate, so Brmble cannot be sure who \
                             would get it"
                            .into(),
                    };
                    // The one who wrote it can have sent it to others too, and nobody tells us that.
                    remarks.push(format!("Private message{more}"));
                }
                match pictures {
                    0 => {}
                    1 => remarks.push("With a picture, which this version does not show".into()),
                    more => remarks.push(format!(
                        "With {more} pictures, which this version does not show"
                    )),
                }
                if *cut {
                    remarks.push("The rest of this message was too long".into());
                }
                let text = chat::shown(text);
                let message = message(&id, name, COBALT, text, &remarks, INK_SOFT);
                let links = chat::links(text).into_iter().enumerate();
                let answer = answers.map(|(name, person)| {
                    other_button(format!("{id}-answer"), "Answer")
                        .aria_description(format!("Only {name} gets it"))
                        .h(px(32.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.write_to(Some(person.clone()), window, cx);
                        }))
                });
                let links = links.map(|(place, (link, server))| {
                    let (id, link) = (format!("{id}-link-{place}"), link.to_owned());
                    other_button(id, format!("Open {server}"))
                        .aria_description(link.clone())
                        .h(px(32.))
                        .on_click(move |_, _, cx| cx.open_url(&link))
                });
                let links: Vec<_> = answer.into_iter().chain(links).collect();
                buttons(message, links)
            }
            What::Ours {
                to, text, state, ..
            } => {
                let remarks: Vec<_> = state.text().into_iter().map(str::to_owned).collect();
                let failed = match state {
                    Sending::Failed(error) => Some(*error),
                    Sending::Waits | Sending::Sent => None,
                };
                let colour = if failed.is_some() { RED } else { INK_SOFT };
                let name = match to {
                    Some(person) => {
                        let name = self.model.name_of(person);
                        format!("You, only to {}", name.as_ref().unwrap_or(&person.name))
                    }
                    None => "You".into(),
                };
                let message = message(&id, &name, INK, text, &remarks, colour);
                let number = line.number;
                let again = failed
                    .filter(|error| *error != TextError::TooLong)
                    .map(|_| {
                        other_button(format!("{id}-again"), "Send again")
                            .h(px(32.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send(Intent::SayAgain(number), cx);
                            }))
                    });
                let (to, text) = (to.clone(), text.clone());
                let change = failed.map(|_| {
                    other_button(format!("{id}-change"), "Change")
                        .h(px(32.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.chat.person != to {
                                this.write_to(to.clone(), window, cx);
                            }
                            this.words.update(cx, |field, cx| field.set(&text, cx));
                            this.send(Intent::TakeBack(number), cx);
                            this.write_on(window, cx);
                        }))
                });
                buttons(message, again.into_iter().chain(change).collect())
            }
        }
        .into_any_element()
    }
}

fn message(
    id: &str,
    name: &str,
    colour: u32,
    text: &str,
    remarks: &[String],
    remark_colour: u32,
) -> Part {
    let mut all = format!("{name}: {text}");
    for remark in remarks {
        all.push_str(". ");
        all.push_str(remark);
    }
    part(id.to_owned(), Role::ListItem, all)
        .py(px(6.))
        .flex()
        .flex_col()
        .child(
            div()
                .truncate()
                .text_color(rgb(colour))
                .font_weight(FontWeight::BOLD)
                .child(name.to_owned()),
        )
        .children((!text.is_empty()).then(|| {
            div()
                .min_w_0()
                .text_size(px(16.))
                .line_height(px(22.))
                .child(text.to_owned())
        }))
        .children(
            remarks
                .iter()
                .map(|remark| div().text_color(rgb(remark_colour)).child(remark.clone())),
        )
}

fn buttons(message: Part, buttons: Vec<Part>) -> Part {
    if buttons.is_empty() {
        return message;
    }
    message.child(
        div()
            .pt(px(4.))
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .border_color(rgb(LINE))
            .children(buttons),
    )
}
