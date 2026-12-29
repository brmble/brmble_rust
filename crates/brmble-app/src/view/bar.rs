//! The voice bar: what happens to our voice, and the buttons for it.

use accesskit::Live;
use brmble_client::input::Input;
use gpui::{
    Context, DispatchPhase, Div, FontWeight, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton,
    MouseUpEvent, Role, Toggled, Window, canvas, div, prelude::*, px, rgb,
};

use super::View;
use super::look::{
    BAR, BAR_LIGHT, COBALT, COBALT_LIGHT, INK, PALE, RED, RED_DARK, RED_LIGHT, RED_SOFT, picture,
};
use super::part::{Part, button, part};
use crate::link::Intent;
use crate::model::{Voice, VoiceState};
use crate::words::clean;

/// The colours behind and under the mouse.
#[derive(Clone, Copy)]
struct Ground {
    back: u32,
    hover: u32,
}

impl View {
    pub(super) fn bar(
        &self,
        voice: &Voice,
        narrow: bool,
        low: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = voice.state(&self.model.settings.talk, self.known);
        let state = if self.types_with_key(window, cx) {
            state.while_writing()
        } else {
            state
        };
        let text = state.text();
        let ground = match state {
            VoiceState::Sending => Ground {
                back: COBALT,
                hover: COBALT_LIGHT,
            },
            VoiceState::Unknown => Ground {
                back: RED,
                hover: RED_DARK,
            },
            _ => Ground {
                back: BAR,
                hover: BAR_LIGHT,
            },
        };
        let sign = match state {
            VoiceState::Sending => "speak",
            VoiceState::Deafened => "headphones-off",
            VoiceState::HoldKey(_) | VoiceState::Ready | VoiceState::Unknown => "mic",
            VoiceState::Muted
            | VoiceState::Kept(_)
            | VoiceState::NoMicrophone
            | VoiceState::Starts(_)
            | VoiceState::InVain(_)
            | VoiceState::LetGo(_)
            | VoiceState::Types(_) => "mic-off",
        };
        let live = if state == VoiceState::Unknown {
            Live::Assertive
        } else {
            Live::Polite
        };
        let channel = self
            .model
            .own_channel()
            .map(|id| self.model.channel_name(id));
        let place = channel.map(|name| format!("in {name}, {}", self.model.server_name()));
        // Whoever has several microphones wants to see which one it is.
        let microphone = self.model.microphone.as_ref().filter(|_| self.known);
        let place = match (place, microphone) {
            (Some(place), Some(name)) => Some(format!("{place}. {}", clean(name))),
            (place, _) => place,
        };
        let state = part("voice-state", Role::Status, text.clone())
            // Screen readers say it when it changes. GPUI has no call of its own for that.
            .a11y_synthetic_children(move |tree| tree.parent_node().set_live(live))
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(12.))
            .text_size(px(18.))
            .font_weight(FontWeight::BOLD)
            .child(picture(sign, 20., PALE));
        let words = div().flex_1().min_w_0().flex();
        let words = match self.model.closed(self.known) {
            // Whoever holds the key believes that others hear him, so this is more important than the
            // place. A line of its own has room for every reason.
            Some(reason) => words
                .flex_col()
                .child(state.child(div().min_w_0().truncate().child(text)))
                .child(
                    part("voice-closed", Role::Status, reason.clone())
                        .a11y_synthetic_children(|tree| {
                            tree.parent_node().set_live(Live::Assertive);
                        })
                        // Below the text of the state, and not below its picture.
                        .pl(px(32.))
                        .truncate()
                        .child(reason),
                ),
            // The name of a key comes from the layout of the keyboard and can be long. Two lines fit.
            None => words
                .items_center()
                .gap(px(16.))
                .child(state.child(div().min_w_0().line_clamp(2).child(text)))
                .child(div().flex_1().min_w_0().truncate().children(place)),
        };
        div()
            .h(px(if low { 56. } else { 64. }))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(if narrow { 20. } else { 32. }))
            .pr(px(16.))
            .bg(rgb(ground.back))
            .text_color(rgb(PALE))
            .child(words)
            .when(self.has_talk_button(), |bar| {
                bar.child(self.talk_button(ground, cx))
            })
            .child(self.mute_button(voice, ground, cx))
            .child(self.deafen_button(voice, ground, cx))
            .child(
                button("voice-leave", "Leave", PALE, ground.back, RED_SOFT)
                    .bg(rgb(PALE))
                    .text_color(rgb(RED))
                    .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Leave, cx)))
                    .child(picture("phone-off", 16., RED))
                    .child("Leave"),
            )
    }

    fn mute_button(&self, voice: &Voice, ground: Ground, cx: &mut Context<Self>) -> Part {
        let on = voice.muted && voice.silent;
        let asked = self.front.asked_to_mute();
        let name = match asked {
            Some(true) => "Muting",
            Some(false) => "Unmuting",
            None => "Mute",
        };
        // Who does not know what happens wants silence.
        let wish = !self.known || !asked.unwrap_or(on);
        self.toggle("voice-mute", name, "mic", on, ground)
            .min_w(px(104.))
            .on_click(cx.listener(move |this, _, _, cx| this.send(Intent::Mute(wish), cx)))
    }

    fn deafen_button(&self, voice: &Voice, ground: Ground, cx: &mut Context<Self>) -> Part {
        let on = voice.deafened;
        let asked = self.front.asked_to_deafen();
        let name = match asked {
            Some(true) => "Deafening",
            Some(false) => "Undeafening",
            None => "Deafen",
        };
        let wish = !self.known || !asked.unwrap_or(on);
        self.toggle("voice-deafen", name, "headphones", on, ground)
            .min_w(px(128.))
            .on_click(cx.listener(move |this, _, _, cx| this.send(Intent::Deafen(wish), cx)))
    }

    /// A button that stays down while the engine says so. The picture gets a line through it.
    fn toggle(
        &self,
        id: &'static str,
        name: &'static str,
        sign: &'static str,
        on: bool,
        ground: Ground,
    ) -> Part {
        let on = on && self.known;
        let state = match (self.known, on) {
            (false, _) => Toggled::Mixed,
            (true, true) => Toggled::True,
            (true, false) => Toggled::False,
        };
        let front = if on { INK } else { PALE };
        let sign = if on {
            format!("{sign}-off")
        } else {
            sign.into()
        };
        let hover = if on { RED_SOFT } else { ground.hover };
        button(id, name, PALE, ground.back, hover)
            .aria_toggled(state)
            .when(on, |button| {
                button
                    .bg(rgb(RED_LIGHT))
                    .border_color(rgb(RED_LIGHT))
                    .text_color(rgb(front))
            })
            .child(picture(&sign, 16., front))
            .child(name)
    }

    /// Speaks while it is held, with the mouse or with Space or Enter. It also goes up when the button
    /// or the window loses the keyboard, because then nobody tells us that the user let go.
    fn talk_button(&self, ground: Ground, cx: &mut Context<Self>) -> Part {
        fn talks(keystroke: &Keystroke) -> Option<Input> {
            match keystroke.key.as_str() {
                "space" => Some(Input::Space),
                "enter" => Some(Input::Enter),
                _ => None,
            }
        }
        let name = "Hold to talk";
        let view = cx.weak_entity();
        // Every button that goes up, wherever the mouse is. Windows gives the mouse back to the other
        // programs as soon as any button goes up, and then we do not hear about the main one.
        let ends = canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        // Without the view there is no hold either.
                        let _ =
                            view.update(cx, |this, cx| this.let_go(Some(Input::MouseButton), cx));
                    }
                });
            },
        );
        button("voice-talk", name, PALE, ground.back, ground.hover)
            .track_focus(&self.talk)
            .when(self.held.is_some(), |button| {
                button.bg(rgb(PALE)).text_color(rgb(INK))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.press(Input::MouseButton, cx)),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // Windows repeats a key that is down. The hold that it belonged to can be over.
                if let (Some(input), false) = (talks(&event.keystroke), event.is_held) {
                    this.press(input, cx);
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                this.let_go(talks(&event.keystroke), cx);
            }))
            .child(name)
            .child(ends.absolute())
    }
}
