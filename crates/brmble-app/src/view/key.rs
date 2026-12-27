//! The talk key on the settings page: which one it is, how to choose another, and what somebody has to
//! know about it. The worker hears the key. This window gets the same keys from the system, and may do
//! nothing with them while somebody chooses.

use std::time::{Duration, Instant};

use accesskit::Live;
use gpui::{
    App, Context, FontWeight, KeyDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb,
};

use super::View;
use super::look::{COBALT, INK_SOFT};
use super::pages::{choice, other_button};
use super::part::{Part, part};
use crate::key::{self, Choice, Unchosen};
use crate::link::Intent;
use crate::model::Talk;
use crate::words::clean;

/// A key that went to a choice does nothing in the window until it goes up. If nobody hears that it
/// does, this is the end: so long after it went down, or after the last time that Windows repeated it.
const LOST_UP: Duration = Duration::from_secs(2);

/// The keys that went to a choice and not to the page. Each of them goes on doing nothing until it goes
/// up, and only its own "up" and its own repeats count for that.
#[derive(Default)]
pub(super) struct Swallowed {
    /// The key, and when it works again without an "up".
    down: Vec<(String, Instant)>,
    /// A key ended the choice, and this window did not see it yet: the worker can be faster than the
    /// message that brings the same key here. So it is the next one, until this time.
    next: Option<Instant>,
    /// The last key of this choice is up again.
    went_up: bool,
}

impl Swallowed {
    /// Whether the page gets nothing of this key. `is_held` is whether Windows repeats it, if somebody
    /// knows that. `chooses` is whether the worker waits for a key.
    fn takes(&mut self, key: &str, is_held: Option<bool>, chooses: bool, now: Instant) -> bool {
        self.down.retain(|(_, until)| now < *until);
        self.next = self.next.filter(|until| now < *until);
        let place = self.down.iter().position(|(old, _)| old == key);
        let is_held = is_held.unwrap_or(place.is_some());
        if let Some(place) = place {
            if is_held {
                self.down[place].1 = now + LOST_UP;
                return true;
            }
            // It went up without a word.
            self.down.swap_remove(place);
        }
        let takes = chooses || self.next.is_some();
        if takes && !is_held {
            self.down.push((key.to_owned(), now + LOST_UP));
            (self.next, self.went_up) = (None, false);
        }
        takes
    }

    pub(super) fn up(&mut self, key: &str) {
        let before = self.down.len();
        self.down.retain(|(old, _)| old != key);
        self.went_up |= self.down.len() < before;
    }

    /// Of Shift, Ctrl and Alt the window hears only this. They repeat nothing, so none is in the list.
    pub(super) fn modifiers_up(&mut self) {
        (self.next, self.went_up) = (None, true);
    }

    fn begin(&mut self) {
        (self.next, self.went_up) = (None, false);
    }

    fn ended_by_a_key(&mut self, now: Instant) {
        if self.down.is_empty() && !self.went_up {
            self.next = Some(now + LOST_UP);
        }
    }
}

impl View {
    pub(super) fn talk_key(&self, cx: &mut Context<Self>) -> Part {
        let settings = &self.model.settings;
        let key = match &settings.talk {
            Talk::Key(Some(key)) => Some(clean(key)),
            Talk::Key(None) | Talk::Voice => None,
        };
        // Not before the worker says so: a key that is pressed too early is not heard.
        let waits = settings.choice == Choice::Waiting;
        let (text, act) = match (&key, waits) {
            (Some(_), true) => (
                "Press the key that you want. Esc keeps the old one".into(),
                "",
            ),
            (None, true) => ("Press the key that you want. Esc ends this".into(), ""),
            (Some(key), false) => (format!("Talk key: {key}"), "Change"),
            (None, false) => ("Talk key: none".to_owned(), "Choose a key"),
        };
        let line = choice("settings-key", Role::Button, text.clone());
        let line = self
            .page_scroll
            .stop_with(line, &self.key)
            .when(!waits, |line| line.aria_description(act))
            .flex_1()
            .on_click(cx.listener(|this, _, _, cx| {
                // A second click takes the first one back.
                let on = !this.is_choosing();
                this.swallowed.begin();
                this.send(Intent::ChooseKey(on), cx);
            }))
            .child(text)
            .when(!waits, |line| {
                line.child(div().text_color(rgb(COBALT)).child(act))
            });
        let remove = key.is_some().then(|| {
            self.page_scroll
                .stop(other_button("settings-key-remove", "Remove"), cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send(Intent::RemoveKey, cx);
                    // This button is gone soon.
                    window.focus(&this.key, cx);
                }))
        });
        let ended = match &settings.choice {
            Choice::Unchanged(why) => Some(why.text()),
            Choice::None | Choice::Waiting | Choice::Taken => None,
        };
        let remark = settings.kind.filter(|_| key.is_some()).map(key::remark);
        part("settings-talk-key", Role::Group, "Talk key")
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(line)
                    .children(remove),
            )
            .children(ended.map(|text| {
                part("settings-key-result", Role::Status, text.clone())
                    .a11y_synthetic_children(|tree| tree.parent_node().set_live(Live::Polite))
                    .font_weight(FontWeight::BOLD)
                    .child(text)
            }))
            .children(remark.map(|text| note("settings-key-remark", text)))
            .child(note("settings-key-limit", key::LIMIT))
            .child(note("settings-key-privacy", key::PRIVACY))
    }

    /// The worker waits for a key, or soon will.
    pub(super) fn is_choosing(&self) -> bool {
        let asked = self.front.asked_to_choose_key();
        asked.unwrap_or(self.model.settings.choice == Choice::Waiting)
    }

    /// A key goes down. Whether it is for the choice, so that the page does nothing with it. For
    /// `is_held` see [`Swallowed::takes`].
    pub(super) fn swallows(&mut self, key: &str, is_held: Option<bool>, cx: &App) -> bool {
        if !self.known {
            // A worker that stands still takes no key, and then the page has to work.
            self.swallowed = Swallowed::default();
            return false;
        }
        let now = cx.background_executor().now();
        let chooses = self.is_choosing();
        self.swallowed.takes(key, is_held, chooses, now)
    }

    /// Before any part of the page sees it. An "up" always goes on to the page, because somebody could
    /// wait for it.
    pub(super) fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        // Windows closes the window then, but only if nobody else wanted the key.
        let closes = keystroke.modifiers.alt && keystroke.key == "f4";
        if !closes && self.swallows(&keystroke.key, Some(event.is_held), cx) {
            cx.stop_propagation();
        }
    }

    /// The model is new, and before it the choice was `before`.
    pub(super) fn follow_choice(&mut self, before: &Choice, cx: &App) {
        let choice = &self.model.settings.choice;
        let by_key = matches!(
            choice,
            Choice::Taken | Choice::Unchanged(Unchosen::Cancelled)
        );
        if choice != before && by_key {
            self.swallowed
                .ended_by_a_key(cx.background_executor().now());
        }
    }

    /// Something else on the page is more important than the choice.
    pub(super) fn stop_choosing(&mut self, window: &Window, cx: &mut Context<Self>) {
        // In a window that is not active any more the worker ends it, and says why.
        if window.is_window_active() && self.is_choosing() {
            self.send(Intent::ChooseKey(false), cx);
        }
    }
}

/// Something to know, in small letters.
fn note(id: &'static str, text: &'static str) -> Part {
    part(id, Role::Label, SharedString::from(text))
        .child(div().text_color(rgb(INK_SOFT)).child(text))
}
