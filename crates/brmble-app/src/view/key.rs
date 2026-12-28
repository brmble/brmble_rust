//! The talk key on the settings page: which one it is, how to choose another, and what somebody has to
//! know about it. The worker hears the key. This window gets the same keys from the system, and may do
//! nothing with them while somebody chooses.

use std::time::{Duration, Instant};

use accesskit::Live;
use brmble_client::talk_key::KeyKind;
use gpui::{
    App, Capslock, Context, FontWeight, KeyDownEvent, Modifiers, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, Role, SharedString, Window, div, prelude::*, px, rgb,
};

use super::View;
use super::look::{COBALT, INK_SOFT};
use super::pages::{choice, other_button};
use super::part::{Part, part};
use crate::key::{self, Choice, Unchosen};
use crate::link::{Intent, PATIENCE};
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
    /// When the last key of this choice went down, as far as this window saw it.
    seen: Option<Instant>,
    /// What was down, and whether Caps Lock was on.
    modifiers: (Modifiers, Capslock),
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
            (self.next, self.seen) = (None, Some(now));
        }
        takes
    }

    pub(super) fn up(&mut self, key: &str) {
        self.down.retain(|(old, _)| old != key);
    }

    /// Of Shift, Ctrl, Alt and Caps Lock the window hears only this. They repeat nothing, so none is in
    /// the list. The Windows keys come here too, and nobody can choose those.
    pub(super) fn modifiers(&mut self, event: &ModifiersChangedEvent, now: Instant) {
        let new = (event.modifiers, event.capslock);
        let old = std::mem::replace(&mut self.modifiers, new);
        let choosable = |modifiers| Modifiers {
            platform: false,
            ..modifiers
        };
        if !choosable(new.0).is_subset_of(&choosable(old.0)) || new.1 != old.1 {
            (self.next, self.seen) = (None, Some(now));
        }
    }

    fn begin(&mut self) {
        (self.next, self.seen) = (None, None);
    }

    /// If the window saw a key just now, it was that one. One from before did not end the choice, or the
    /// worker would have said so: after this time the window does not believe it any more.
    fn ended_by_a_key(&mut self, now: Instant) {
        let is_new = |seen| now.saturating_duration_since(seen) < PATIENCE;
        if !self.seen.is_some_and(is_new) {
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
                "Press a key or mouse button. Esc or a click here keeps the old one".into(),
                "",
            ),
            (None, true) => (
                "Press a key or mouse button. Esc or a click here ends this".into(),
                "",
            ),
            (Some(key), false) => (format!("Talk key: {key}"), "Change"),
            (None, false) => ("Talk key: none".to_owned(), "Choose a key"),
        };
        let line = choice("settings-key", Role::Button, text.clone());
        let line = self
            .page_scroll
            .stop_with(line, &self.key)
            .when(!waits, |line| line.aria_description(act))
            .flex_1()
            .min_w_0()
            .on_click(cx.listener(|this, _, _, cx| {
                // A second click takes the first one back.
                let on = !this.is_choosing();
                this.swallowed.begin();
                this.send(Intent::ChooseKey(on), cx);
            }))
            // A long text gets a second line, and does not push the button beside it off the page.
            .child(div().min_w_0().child(text))
            .when(!waits, |line| {
                line.child(div().flex_none().text_color(rgb(COBALT)).child(act))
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
        let kind = settings.kind.filter(|_| key.is_some());
        // From the click on, and until the worker says that it is over: it can listen before the model says
        // so, and after the user took his click back.
        let [limit, privacy, mouse] = key::notes(kind, waits || self.is_choosing());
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
            .children(kind.map(|kind| note("settings-key-remark", key::remark(kind))))
            .children(limit.map(|text| note("settings-key-limit", text)))
            .children(privacy.map(|text| note("settings-key-privacy", text)))
            .children(mouse.map(|text| note("settings-key-mouse", text)))
    }

    /// The worker waits for a key, or soon will.
    pub(super) fn is_choosing(&self) -> bool {
        let asked = self.front.asked_to_choose_key();
        asked.unwrap_or(self.model.settings.choice == Choice::Waiting)
    }

    /// A key goes down. Whether it is for the choice, so that the page does nothing with it. For
    /// `is_held` see [`Swallowed::takes`].
    pub(super) fn swallows(
        &mut self,
        key: &str,
        is_held: Option<bool>,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = cx.background_executor().now();
        let mut chooses = self.is_choosing();
        if !self.known {
            // The worker stands still, so the page has to work. But somebody else reads the key for it, and
            // when it goes on it would take what the user typed here. Only a key that went to the choice
            // stays away from the page, until it goes up.
            self.swallowed.begin();
            if chooses {
                chooses = !self.front.withdraw_choice();
                self.send(Intent::ChooseKey(false), cx);
            }
        }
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

    /// Before any part of the page sees it. A button of the mouse that goes down for the choice would also
    /// take the keyboard away from the line of the choice, wherever the mouse is, and that ends it. The
    /// left one always works, because it can end the choice.
    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left && self.is_choosing() {
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    /// The model is new, and before it the choice was `before`.
    pub(super) fn follow_choice(&mut self, before: &Choice, cx: &App) {
        let settings = &self.model.settings;
        let choice = &settings.choice;
        let by_key = match choice {
            // The page does nothing with a button of the mouse, and the next key is for something else.
            Choice::Taken => settings.kind != Some(KeyKind::Button),
            Choice::Unchanged(why) => *why == Unchosen::Cancelled,
            Choice::None | Choice::Waiting => false,
        };
        if choice != before && by_key {
            self.swallowed
                .ended_by_a_key(cx.background_executor().now());
        }
    }

    /// Something else on the page is more important than the choice.
    pub(super) fn stop_choosing(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            self.leave_choice(cx);
        } else if self.is_choosing() {
            self.send(Intent::ChooseKey(false), cx);
        }
    }

    /// The user goes to another program. The worker sees that too, but not while it stands still, and the
    /// user can be back before it goes on.
    pub(super) fn leave_choice(&mut self, cx: &mut Context<Self>) {
        // If there is a key already, "nothing changed" would be wrong.
        if self.is_choosing() && self.front.withdraw_choice() {
            self.send(Intent::LeaveChoice, cx);
        }
    }
}

/// Something to know, in small letters.
fn note(id: &'static str, text: &'static str) -> Part {
    part(id, Role::Label, SharedString::from(text))
        .child(div().text_color(rgb(INK_SOFT)).child(text))
}
