//! Microphone, loudspeaker, and when we send. It takes the place of the page, not of the voice bar.

use gpui::{
    Context, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, NavigationDirection, Role,
    Toggled, Window, div, prelude::*, px, relative, rgb,
};

use super::View;
use super::look::{COBALT, COBALT_SOFT, INK_SOFT, LINE, PALE};
use super::pages::{choice, heading, other_button, page};
use super::part::{Part, part};
use crate::link::Intent;
use crate::model::{Device, Talk};
use crate::words::{capital, clean};

impl View {
    pub(super) fn settings_page(&self, low: bool, cx: &mut Context<Self>) -> Part {
        let settings = &self.model.settings;
        let by_key = matches!(settings.talk, Talk::Key(_));
        let hold = if settings.hears_keys {
            "While you hold a key"
        } else {
            "While you hold the talk button"
        };
        page("settings", "Settings", low)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .child(heading("settings-title", "Settings"))
                    .child(
                        self.page_scroll
                            .stop_with(other_button("settings-close", "Done"), &self.first)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_settings(false, window, cx);
                            })),
                    ),
            )
            .children(self.devices(
                "settings-microphone",
                "Microphone",
                &settings.microphones,
                cx,
            ))
            // An old level would look like a microphone that works.
            .children(settings.level.filter(|_| self.known).map(level))
            .children(self.devices(
                "settings-loudspeaker",
                "Loudspeaker",
                &settings.loudspeakers,
                cx,
            ))
            .child(
                group("settings-mode", "When others hear you")
                    .child(
                        self.radio("settings-mode-voice", "While you speak", !by_key, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(Intent::PushToTalk(false), cx);
                            })),
                    )
                    .child(self.radio("settings-mode-key", hold, by_key, cx).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.send(Intent::PushToTalk(true), cx);
                        }),
                    )),
            )
            .when(by_key && settings.hears_keys, |page| {
                page.child(self.key(cx))
            })
    }

    /// `None` without a list to choose from.
    fn devices(
        &self,
        id: &'static str,
        name: &'static str,
        devices: &[Device],
        cx: &mut Context<Self>,
    ) -> Option<Part> {
        let microphone = id == "settings-microphone";
        let lines = devices.iter().map(|device| {
            let chosen = device.id.clone();
            let mut name = clean(&device.name);
            // Not for a model that is too old: another one can be open now.
            if device.used && self.known {
                name.push_str(", in use");
            }
            self.radio(format!("{id}-{}", device.key()), name, device.chosen, cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let device = chosen.clone();
                    let intent = if microphone {
                        Intent::Microphone(device)
                    } else {
                        Intent::Loudspeaker(device)
                    };
                    this.send(intent, cx);
                }))
        });
        (!devices.is_empty()).then(|| group(id, name).children(lines))
    }

    /// Shows the talk key. After a click it takes the next key, or the next extra mouse button.
    fn key(&self, cx: &mut Context<Self>) -> Part {
        let key = match &self.model.settings.talk {
            Talk::Key(Some(key)) => clean(key),
            Talk::Key(None) | Talk::Voice => "none".into(),
        };
        let text = if self.listening {
            "Press a key, or Esc to keep the old one".to_owned()
        } else {
            format!("Key: {key}")
        };
        let line = choice("settings-key", Role::Button, text.clone());
        self.page_scroll
            .stop_with(line, &self.key)
            .on_click(cx.listener(|this, _, _, cx| {
                this.listening = true;
                cx.notify();
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // Before GPUI sees it, because Enter and Space would also be a click on this button.
                if this.listening {
                    cx.stop_propagation();
                    this.listening = false;
                    if event.keystroke.key != "escape" {
                        this.send(Intent::Key(capital(&event.keystroke.key)), cx);
                    }
                    cx.notify();
                }
            }))
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                if let (true, Some(name)) = (this.listening, button_name(event.button)) {
                    this.listening = false;
                    this.send(Intent::Key(name.into()), cx);
                    cx.notify();
                }
            }))
            .child(text)
            .when(!self.listening, |line| {
                line.child(div().text_color(rgb(COBALT)).child("Change"))
            })
    }

    pub(super) fn show_settings(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings == on {
            return;
        }
        self.settings = on;
        // The page with the password is not visible now.
        self.forget_password(cx);
        self.page_scroll.reset();
        self.listening = false;
        // The level costs a new picture ten times a second, so it comes only while it is visible.
        self.send(Intent::ShowLevel(on), cx);
        window.focus(if on { &self.first } else { &self.open_settings }, cx);
    }
}

fn group(id: &'static str, name: &'static str) -> Part {
    part(id, Role::RadioGroup, name)
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(4.))
        .child(div().pb(px(4.)).font_weight(FontWeight::BOLD).child(name))
}

impl View {
    fn radio(
        &self,
        id: impl Into<gpui::SharedString>,
        name: impl Into<gpui::SharedString>,
        chosen: bool,
        cx: &gpui::App,
    ) -> Part {
        let name = name.into();
        self.page_scroll
            .stop(choice(id, Role::RadioButton, name.clone()), cx)
            .justify_start()
            .aria_toggled(if chosen {
                Toggled::True
            } else {
                Toggled::False
            })
            .when(chosen, |line| {
                line.bg(rgb(COBALT_SOFT)).border_color(rgb(COBALT))
            })
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .rounded_full()
                    .border_color(rgb(if chosen { COBALT } else { INK_SOFT }))
                    .bg(rgb(PALE))
                    .map(|dot| {
                        if chosen {
                            dot.border(px(5.))
                        } else {
                            dot.border_2()
                        }
                    }),
            )
            .child(div().min_w_0().truncate().child(name))
    }
}

/// How loud the microphone is, from 0 to 1.
fn level(level: f32) -> Part {
    let level = level.clamp(0., 1.);
    part("settings-level", Role::Meter, "Level of the microphone")
        .aria_numeric_value(f64::from((level * 100.).round()))
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .flex_none()
        .h(px(8.))
        .rounded(px(4.))
        .bg(rgb(LINE))
        .child(
            div()
                .h_full()
                .w(relative(level))
                .rounded(px(4.))
                .bg(rgb(COBALT)),
        )
}

/// The left and the right button stay for the window itself.
fn button_name(button: MouseButton) -> Option<&'static str> {
    match button {
        MouseButton::Middle => Some("Mouse 3"),
        MouseButton::Navigate(NavigationDirection::Back) => Some("Mouse 4"),
        MouseButton::Navigate(NavigationDirection::Forward) => Some("Mouse 5"),
        MouseButton::Left | MouseButton::Right => None,
    }
}
