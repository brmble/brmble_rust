//! The other half of the large column: what people wrote in our channel or in another one, and a field to write in.
//!
//! A message counts as read when it was on the screen, in an active window, with the end of the chat in
//! view. Until then the button above the column and the title of the window say how many are new.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, FollowMode, FontWeight, HighlightStyle,
    KeyBinding, KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, SharedString, StyledText, Window, actions,
    anchored, canvas, deferred, div, list, prelude::*, px, rgb,
};

use super::look::{
    BACKGROUND, COBALT, COBALT_LIGHT, COBALT_SOFT, FOCUS, HOVER, INK, INK_SOFT, LINE, PALE, RED,
};
use super::pages::other_button;
use super::part::{Part, button, part};
use super::scroll::position;
use super::select::{Drawn, Grain, Marked, Selection, written};
use super::{Page, View};
use crate::chat::{self, Line, New, Past, Person, Seen, What};
use crate::link::{Intent, Words};
use crate::words;
use brmble_client::UserHash;
use brmble_client::talk_key::KeyKind;
use time::UtcOffset;

/// What fits in the field, in bytes. The server allows about as much.
pub(super) const LONGEST: usize = 4000;

/// So far outside of what is visible the list is ready, in pixels.
const AHEAD: f32 = 200.;

/// So many lines before the start of what is there, older messages are asked for.
const NEAR_START: usize = 5;

/// So long the worker and the chat of the server get, before the window says something once more.
const AGAIN: Duration = Duration::from_secs(2);

/// While somebody selects and goes on above or below the list, it moves this often.
const MOVING: Duration = Duration::from_millis(30);

const CONTEXT: &str = "Chat";

actions!(chat, [CopyText, SelectAllText, SelectNoText]);

pub(super) fn keys() -> [KeyBinding; 3] {
    let context = Some(CONTEXT);
    [
        KeyBinding::new("ctrl-c", CopyText, context),
        KeyBinding::new("ctrl-a", SelectAllText, context),
        KeyBinding::new("escape", SelectNoText, context),
    ]
}

/// A line of the list.
#[derive(Clone, PartialEq, Eq)]
enum Row {
    /// Without it an empty chat would look as if nobody ever wrote.
    Start(Past),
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
    /// The user wants to see the chat of this channel, and not of the one that we are in.
    looked: Option<u32>,
    /// Where we are.
    own: Option<u32>,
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
    /// The line "new" comes above this one. It stays until the user went away from what he read.
    new_from: Option<u64>,
    /// The messages of this channel did not come yet, so nobody saw what is new.
    is_coming: bool,
    /// What is new comes to the top once it is there, so that nobody misses the first of it.
    goes_to_new: bool,
    /// The server keeps this channel, as far as we knew the last time.
    is_kept: bool,
    /// The last thing that we said about what is read. The worker needs a moment to hear it.
    reading: Option<(Seen, Instant)>,
    /// When we asked for older ones.
    asked: Option<Instant>,
    /// How many messages we wrote.
    said: u64,
    title: String,
    selection: Selection,
    /// The same in the rows of this picture.
    marked: Option<Marked>,
    drawn: Drawn,
    /// Where the mouse is while somebody selects.
    mouse: Point<Pixels>,
    /// The button "Copy" is open here.
    menu: Option<Point<Pixels>>,
}

impl Default for ChatView {
    fn default() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(AHEAD));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            open: false,
            looked: None,
            own: None,
            list,
            rows: Vec::new(),
            channel: None,
            owner: 0,
            person: None,
            drafts: BTreeMap::new(),
            new_from: None,
            is_coming: true,
            goes_to_new: false,
            is_kept: false,
            reading: None,
            asked: None,
            said: 0,
            title: String::new(),
            selection: Selection::default(),
            marked: None,
            drawn: Drawn::default(),
            mouse: Point::default(),
            menu: None,
        }
    }
}

impl ChatView {
    /// What was drawn, if the end of the last line was on the screen. Those that we just sent do not count: what comes in
    /// goes above them. **The model can be newer than that**, and nobody saw what it has more.
    fn seen(&self) -> Option<Seen> {
        let is_there = |row: &Row| !matches!(row, Row::Line(line) if line.is_unsent());
        let end = self.rows.iter().rposition(is_there)?;
        let bounds = self.list.bounds_for_item(end)?;
        let bottom = self.list.viewport_bounds().bottom();
        let lines = self.rows[..=end].iter().filter_map(|row| match row {
            Row::Line(line) => Some(line),
            Row::Start(_) | Row::New => None,
        });
        (bounds.bottom() <= bottom + px(1.)).then(|| Seen::of(lines))
    }

    /// Puts other lines in the list, and leaves those alone that stay.
    fn set(&mut self, rows: Vec<Row>) {
        let old = &self.rows;
        let same = |(one, other): &(&Row, &Row)| one == other;
        // Older lines that come in front of what the user reads must not push it away.
        let top = self.list.logical_scroll_top();
        let first = old.iter().enumerate().skip(top.item_ix);
        let first = first.filter(|(_, row)| matches!(row, Row::Line(_)));
        let place = |row: &Row| rows.iter().position(|other| other.is_same_line(row));
        let kept = first
            .filter_map(|(before, row)| Some((before, place(row)?)))
            .next();
        let start = old.iter().zip(&rows).take_while(same).count();
        let (left, right) = (old[start..].iter().rev(), rows[start..].iter().rev());
        let end = left.zip(right).take_while(same).count();
        if start + end < old.len().max(rows.len()) {
            self.list
                .splice(start..old.len() - end, rows.len() - end - start);
        }
        if let Some((before, now)) = kept.filter(|(before, now)| now > before)
            && !self.list.is_following_tail()
        {
            let is_top = before == top.item_ix;
            self.list.scroll_to(ListOffset {
                item_ix: now,
                offset_in_item: if is_top { top.offset_in_item } else { px(0.) },
            });
        }
        self.rows = rows;
    }

    /// Another server, or another day: what was not sent does not belong there.
    pub fn close(&mut self) {
        self.open = false;
        self.looked = None;
        self.person = None;
        self.drafts.clear();
        self.select_nothing();
    }

    /// Whoever goes to another window can let go of the mouse there, and nobody tells us.
    pub(super) fn stop_dragging(&mut self) {
        self.selection.drags = false;
    }

    fn select_nothing(&mut self) {
        self.selection.clear();
        self.menu = None;
    }

    fn line(&self, number: u64) -> Option<(usize, Arc<Line>)> {
        let mut rows = self.rows.iter().enumerate();
        rows.find_map(|(row, it)| match it {
            Row::Line(line) if line.number == number => Some((row, line.clone())),
            _ => None,
        })
    }

    #[cfg(test)]
    pub(super) fn drawn(&self) -> &Drawn {
        &self.drawn
    }

    #[cfg(test)]
    pub(super) fn has_selection(&self) -> bool {
        self.marks().is_some()
    }

    fn marks(&self) -> Option<Marked> {
        self.selection.marked(|number| self.line(number))
    }

    /// Selects up to where the mouse is, as far as that is visible.
    fn select_to_mouse(&mut self) {
        let view = self.list.viewport_bounds();
        let mut mouse = self.mouse;
        mouse.y = mouse.y.clamp(view.top(), view.bottom());
        let grain = self.selection.grain();
        if let Some((number, at)) = self.drawn.at(mouse, grain == Grain::Letter)
            && let Some((_, line)) = self.line(number)
        {
            self.selection.extend(&line, at);
        }
    }

    fn go_to_the_end(&self) {
        self.list.set_follow_mode(FollowMode::Tail);
    }
}

impl Row {
    fn is_same_line(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Line(one), Self::Line(other)) if one.number == other.number)
    }
}

/// With the clock and the time zone of this PC.
pub(super) fn when(at: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_millis().try_into().unwrap_or(u64::MAX));
    words::when(at, now, |time| {
        UtcOffset::local_offset_at(time).unwrap_or(UtcOffset::UTC)
    })
}

impl View {
    /// The channel whose chat is here: the one we are in, unless the user wants to see another one.
    pub(super) fn chat_channel(&self) -> Option<u32> {
        let is_there = |channel: &u32| self.model.channels.contains_key(channel);
        let looked = self.chat.looked.filter(is_there);
        looked.or(self.model.own_channel())
    }

    /// Shows the chat of this channel. We stay where we are.
    pub(super) fn look_at(&mut self, channel: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.look_away_to(Some(channel), cx);
        self.show_chat(true, window, cx);
    }

    fn look_away_to(&mut self, channel: Option<u32>, cx: &mut Context<Self>) {
        let looked = channel.filter(|channel| self.model.own_channel() != Some(*channel));
        if self.chat.looked != looked {
            self.chat.looked = looked;
            self.send(Intent::LookAt(looked), cx);
        }
    }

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
        let own = self.model.own_channel();
        let is_gone = |channel: u32| !self.model.channels.contains_key(&channel);
        // Whoever goes somewhere wants to see that.
        if self.chat.own != own || self.chat.looked.is_some_and(is_gone) {
            self.chat.own = own;
            self.look_away_to(None, cx);
        }
        let channel = self.chat_channel();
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
            self.chat.new_from = None;
            self.chat.is_coming = true;
            self.chat.goes_to_new = true;
            self.chat.is_kept = false;
            self.chat.asked = None;
            self.chat.select_nothing();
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
        let sees = self.sees_chat(window);
        let seen = self.chat.seen().filter(|_| sees);
        let before = self.chat.new_from;
        if let Some(channel) = channel {
            self.mark_new(channel, sees, seen.is_some());
            self.tell_read(channel, seen, cx);
            self.get_older(channel, sees, cx);
            self.go_to_new(channel);
        }
        if before != self.chat.new_from {
            cx.notify();
        }
        let new = self.model.new_messages();
        let title = if new.is_some() && Page::from(&self.model.stage) == Page::Main {
            format!("Brmble ({})", new.text())
        } else {
            "Brmble".to_owned()
        };
        if self.chat.title != title {
            window.set_window_title(&title);
            self.chat.title = title;
        }
    }

    /// Finds the place for the line "new".
    fn mark_new(&mut self, channel: u32, sees: bool, sees_end: bool) {
        let model = &self.model.chat;
        let is_kept = model.is_kept(channel);
        // The server can also say later that it keeps this channel.
        let was_kept = std::mem::replace(&mut self.chat.is_kept, is_kept);
        let starts = is_kept && !was_kept;
        let was_coming = self.chat.is_coming || starts;
        self.chat.is_coming = model.past(channel) == Past::Coming;
        // Everything comes anew, for example after the connection was lost.
        self.chat.goes_to_new |= self.chat.is_coming || starts;
        if !model.new_in(channel).is_some() {
            if !sees {
                self.chat.new_from = None;
            }
            return;
        }
        // It comes in while the user looks at the end, so it needs no line.
        if sees_end && !was_coming {
            return;
        }
        let Some(first) = model.first_new(channel) else {
            // The new ones are older than all that is here. Whoever goes up gets there.
            return;
        };
        // Older ones that are new too can come later.
        let two =
            |line: &&Arc<Line>| [Some(first), self.chat.new_from].contains(&Some(line.number));
        let above = model.lines(channel).find(two).map(|line| line.number);
        self.chat.new_from = above.or(Some(first));
    }

    fn tell_read(&mut self, channel: u32, seen: Option<Seen>, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(seen) = seen.filter(|seen| self.model.chat.has_new(channel, seen)) else {
            return;
        };
        let is_told = |(told, at): &(Seen, Instant)| {
            *told == seen && now.saturating_duration_since(*at) < AGAIN
        };
        if !self.chat.reading.as_ref().is_some_and(is_told) {
            self.chat.reading = Some((seen.clone(), now));
            self.send(Intent::Read { channel, seen }, cx);
        }
    }

    /// Asks for older messages when the user comes near the first one.
    fn get_older(&mut self, channel: u32, sees: bool, cx: &mut Context<Self>) {
        let list = &self.chat.list;
        let is_near =
            list.bounds_for_item(0).is_some() || list.logical_scroll_top().item_ix < NEAR_START;
        // Before the first picture nobody knows where he is.
        let is_drawn = list.viewport_bounds().size.height > px(0.) && !self.chat.goes_to_new;
        if !sees || !is_near || !is_drawn || !self.model.chat.can_get_older(channel) {
            return;
        }
        let now = cx.background_executor().now();
        let is_soon = |asked: Instant| now.saturating_duration_since(asked) < AGAIN;
        if !self.chat.asked.is_some_and(is_soon) {
            self.chat.asked = Some(now);
            self.send(Intent::Older(channel), cx);
        }
    }

    /// The first time that the messages are there, what is new comes to the top.
    fn go_to_new(&mut self, channel: u32) {
        let is_coming = self.chat.is_coming || self.model.chat.past(channel) == Past::Coming;
        if !self.chat.open || !self.chat.goes_to_new || is_coming {
            return;
        }
        self.chat.goes_to_new = false;
        self.fill_list();
        match self.chat.rows.iter().position(|row| *row == Row::New) {
            Some(item_ix) => self.chat.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            }),
            None => self.chat.go_to_the_end(),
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
        self.chat.goes_to_new = open;
        if !open {
            // The people are those of our own channel, and so is what the button says then.
            self.look_away_to(None, cx);
        }
        self.follow_chat(window, cx);
        if open {
            self.write_on(window, cx);
        }
        cx.notify();
    }

    pub(super) fn fill_list(&mut self) {
        let mut rows = Vec::new();
        if let Some(channel) = self.chat_channel() {
            let chat = &self.model.chat;
            rows.push(Row::Start(chat.past(channel)));
            for line in chat.lines(channel) {
                if self.chat.new_from == Some(line.number) {
                    rows.push(Row::New);
                }
                rows.push(Row::Line(line.clone()));
            }
        }
        self.chat.set(rows);
    }

    /// The two buttons above the large column.
    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let new = self.new_here();
        let chat = if new.is_some() {
            format!("Chat, {}", new.text())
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
            .child(tab("show-chat", chat, true, new.is_some(), cx))
    }

    /// In the chat that is here, or that would be.
    fn new_here(&self) -> New {
        let channel = self.chat_channel();
        channel.map_or(New::default(), |channel| self.model.chat.new_in(channel))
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
        self.chat.drawn.clear();
        self.chat.marked = self.chat.marks();
        let side = px(if narrow { 20. } else { 32. });
        let state = self.chat.list.clone();
        let rows = list(
            state.clone(),
            cx.processor(move |this: &mut Self, place: usize, _, cx| {
                let row = this.chat.rows.get(place).cloned();
                let row = row.map(|row| this.chat_row(place, &row, cx));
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
                            .track_focus(&self.reading)
                            .key_context(CONTEXT)
                            .size_full()
                            .focus_visible(|style| super::part::ring(style, FOCUS, BACKGROUND))
                            .on_action(cx.listener(|this, _: &CopyText, _, cx| this.copy(cx)))
                            .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
                                this.chat.menu = None;
                                let rows = this.chat.rows.iter();
                                let lines = rows.filter_map(|row| match row {
                                    Row::Line(line) => Some(line),
                                    _ => None,
                                });
                                this.chat.selection.all(lines);
                                cx.notify();
                            }))
                            .on_action(cx.listener(|this, _: &SelectNoText, _, cx| {
                                this.chat.select_nothing();
                                cx.notify();
                            }))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::select))
                            .on_mouse_down(MouseButton::Right, cx.listener(Self::offer_copy))
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                // The first click takes only the button away, and it can be on that button.
                                if this.chat.menu.is_none() && this.chat.selection.has_start() {
                                    this.chat.select_nothing();
                                    cx.notify();
                                }
                            }))
                            .child(rows)
                            .child(self.follow_mouse(cx))
                            .children(self.copy_button(cx)),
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
        let new = self.new_here();
        (new.is_some() && !self.chat.list.is_following_tail() && self.chat.seen().is_none())
            .then(|| new.text())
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
        // Nobody may think that he is where he only looks.
        let own = self.model.own_channel();
        let away = own.filter(|own| self.chat_channel() != Some(*own));
        let away = away.map(|own| self.model.channel_name(own));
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
            .children(away.map(|own| {
                let text = format!("This is the chat of {name}. You are in {own}");
                div()
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        part("chat-elsewhere", Role::Status, text.clone())
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(INK_SOFT))
                            .child(text),
                    )
                    .child(
                        other_button("chat-back", format!("Back to {own}"))
                            .flex_none()
                            .h(px(32.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.look_away_to(None, cx);
                                this.show_chat(true, window, cx);
                            })),
                    )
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
        let (to, owner) = (self.chat.person.clone(), self.chat.owner);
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
            self.chat.new_from = None;
        }
        self.chat.go_to_the_end();
        self.write_on(window, cx);
        self.send(
            Intent::Say {
                number,
                channel,
                owner,
                to,
                words,
            },
            cx,
        );
    }

    /// The text of a message. What is selected has another background.
    fn words_of(&self, place: usize, line: &Line) -> Option<Div> {
        let text = written(line).filter(|text| !text.is_empty())?;
        let marked = self.chat.marked.map(|marked| marked.part(place, text));
        let marked = marked.filter(|part| !part.is_empty() && text.get(part.clone()).is_some());
        let style = HighlightStyle {
            background_color: Some(rgb(COBALT_SOFT).into()),
            ..HighlightStyle::default()
        };
        let text =
            StyledText::new(text.to_owned()).with_highlights(marked.map(|part| (part, style)));
        let (layout, drawn, number) = (text.layout().clone(), self.chat.drawn.clone(), line.number);
        // It comes after the text, so that has its place by then.
        let known = canvas(move |_, _, _| drawn.add(number, layout), |_, _, _, _| {});
        Some(
            div()
                .relative()
                .min_w_0()
                .text_size(px(16.))
                .line_height(px(22.))
                .cursor_text()
                .child(text)
                .child(known.absolute().size_full()),
        )
    }

    /// Who wrote it and when, as it is above the text.
    fn heading(&self, line: &Line) -> (String, Option<String>) {
        let name = match &line.what {
            What::Theirs { name, .. } => name.clone(),
            What::Ours {
                to: Some(person), ..
            } => {
                let name = self.model.name_of(person);
                format!("You, only to {}", name.as_ref().unwrap_or(&person.name))
            }
            _ => "You".into(),
        };
        (name, line.at.map(self.when).filter(|at| !at.is_empty()))
    }

    /// Of one message only what is selected, and of more each one with its name and its time.
    fn selected(&self) -> Option<String> {
        let marked = self.chat.marks()?;
        let rows = marked.first.0..=marked.last.0;
        let parts = rows.filter_map(|row| {
            let Some(Row::Line(line)) = self.chat.rows.get(row) else {
                return None;
            };
            let text = written(line)?;
            let text = text.get(marked.part(row, text))?;
            (!text.is_empty()).then_some((line, text))
        });
        let parts: Vec<_> = parts.collect();
        if let [(_, text)] = parts[..] {
            return Some(text.to_owned());
        }
        let parts = parts
            .into_iter()
            .map(|(line, text)| match self.heading(line) {
                (name, Some(at)) => format!("{name}, {at}: {text}"),
                (name, None) => format!("{name}: {text}"),
            });
        let text = parts.collect::<Vec<_>>().join("\n");
        (!text.is_empty()).then_some(text)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.chat.menu = None;
        cx.notify();
    }

    fn select(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.chat.menu = None;
        let grain = Grain::of(event.click_count);
        let found = if grain == Grain::Letter {
            self.chat.drawn.at(event.position, true)
        } else {
            self.chat.drawn.inside(event.position)
        };
        let line = found.and_then(|(number, at)| Some((self.chat.line(number)?.1, at)));
        let Some((line, at)) = line else {
            self.chat.selection.clear();
            return cx.notify();
        };
        let selection = &mut self.chat.selection;
        if event.modifiers.shift && selection.has_start() {
            selection.extend(&line, at);
        } else {
            selection.begin(&line, at, grain);
        }
        self.chat.mouse = event.position;
        if !std::mem::replace(&mut self.chat.selection.drags, true) {
            self.move_list(cx);
        }
        cx.notify();
    }

    /// While somebody selects, the mouse counts everywhere, also outside of the window. It can move and go up before the
    /// next picture, so this always listens.
    fn follow_mouse(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let paint = move |_, (), window: &mut Window, _: &mut App| {
            let moves = view.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.bubble() {
                    // It can go up where nobody tells us.
                    let is_down = event.pressed_button == Some(MouseButton::Left);
                    let _ = moves.update(cx, |this, cx| this.drag(event.position, is_down, cx));
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase.bubble() && event.button == MouseButton::Left {
                    let _ = view.update(cx, |this, cx| this.drag(event.position, false, cx));
                }
            });
        };
        canvas(|_, _, _| (), paint).absolute().size_0()
    }

    fn drag(&mut self, to: Point<Pixels>, is_down: bool, cx: &mut Context<Self>) {
        if !self.chat.selection.drags {
            return;
        }
        if is_down {
            self.chat.mouse = to;
            self.chat.select_to_mouse();
        }
        self.chat.selection.drags = is_down;
        cx.notify();
    }

    /// Moves the list while the mouse is above or below it.
    fn move_list(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(MOVING).await;
                let goes_on = this.update(cx, |this, cx| {
                    let view = this.chat.list.viewport_bounds();
                    let mouse = this.chat.mouse.y;
                    let over =
                        (mouse - view.bottom()).max(px(0.)) + (mouse - view.top()).min(px(0.));
                    if this.chat.selection.drags && over != px(0.) {
                        this.chat
                            .list
                            .scroll_by((over / 4.).clamp(px(-24.), px(24.)));
                        this.chat.select_to_mouse();
                        cx.notify();
                    }
                    this.chat.selection.drags
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// A right click on what is selected, or on a message that then is.
    fn offer_copy(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let found = self.chat.drawn.inside(event.position);
        let found = found.and_then(|(number, at)| Some((self.chat.line(number)?, at)));
        let is_in = |marked: Marked| {
            found.as_ref().is_some_and(|((row, line), at)| {
                let part = written(line).map(|text| marked.part(*row, text));
                part.is_some_and(|part| part.contains(at))
            })
        };
        if !self.chat.marks().is_some_and(is_in) {
            self.chat.selection.clear();
            if let Some(((_, line), at)) = &found {
                self.chat.selection.begin(line, *at, Grain::Message);
            }
        }
        self.chat.menu = self.chat.marks().map(|_| event.position);
        cx.notify();
    }

    fn copy_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let at = self.chat.menu?;
        let button = other_button("chat-copy", "Copy")
            .h(px(32.))
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.chat.menu = None;
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, cx| this.copy(cx)));
        let place = anchored().position(at).snap_to_window();
        Some(deferred(place.child(button)))
    }

    fn chat_row(&self, place: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let small = |id: String, text: SharedString| {
            part(id, Role::Label, text.clone())
                .py(px(8.))
                .text_color(rgb(INK_SOFT))
                .child(text)
        };
        let line = match row {
            Row::Start(past) => {
                return small("chat-start".into(), start(*past).into()).into_any_element();
            }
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
        let (heading, words) = (self.heading(line), self.words_of(place, line));
        let mut remarks = Vec::new();
        if line.is_edited {
            remarks.push("Changed later".to_owned());
        }
        remarks.extend(line.file.as_ref().map(chat::sent));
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
            What::Deleted { name } => small(id, format!("{name} deleted a message").into()),
            What::Theirs {
                name: _,
                text,
                pictures,
                cut,
                private,
                from,
            } => {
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
                let message = message(&id, heading, COBALT, (text, words), &remarks, INK_SOFT);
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
                remarks.extend(state.text().map(str::to_owned));
                let has_failed = state.has_failed();
                let colour = if has_failed { RED } else { INK_SOFT };
                let message = message(&id, heading, INK, (text, words), &remarks, colour);
                let number = line.number;
                let again = state.can_go_again().then(|| {
                    other_button(format!("{id}-again"), "Send again")
                        .h(px(32.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Intent::SayAgain(number), cx);
                        }))
                });
                let (to, text) = (to.clone(), text.clone());
                let change = has_failed.then(|| {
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

/// What stands above the first line.
fn start(past: Past) -> &'static str {
    match past {
        Past::Nobody => {
            "Here is what people write while you are in this channel. Older messages are not here: this server does not \
             give them"
        }
        Past::Coming => "The messages of this channel are on their way",
        Past::Older => "There are older messages, and they are on their way",
        Past::Lost => "There are older messages, and they cannot be shown here",
        Past::Start => "This is the start of this channel",
    }
}

/// With the name goes the time, if it is known.
fn message(
    id: &str,
    (name, at): (String, Option<String>),
    colour: u32,
    (text, words): (&str, Option<Div>),
    remarks: &[String],
    remark_colour: u32,
) -> Part {
    let words_and_remarks = std::iter::once(text).chain(remarks.iter().map(String::as_str));
    let said: Vec<_> = words_and_remarks.filter(|it| !it.is_empty()).collect();
    let said = said.join(". ");
    let all = match &at {
        Some(at) => format!("{name}, {at}: {said}"),
        None => format!("{name}: {said}"),
    };
    part(id.to_owned(), Role::ListItem, all)
        .py(px(6.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(colour))
                        .font_weight(FontWeight::BOLD)
                        .child(name),
                )
                .children(at.map(|at| {
                    div()
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(rgb(INK_SOFT))
                        .child(at)
                })),
        )
        .children(words)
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
