//! Microphone, loudspeaker, and when we send. It takes the place of the page, not of the voice bar.

use gpui::{Context, FontWeight, Role, Toggled, Window, div, prelude::*, px, relative, rgb};

use super::View;
use super::look::{COBALT, COBALT_SOFT, INK_SOFT, LINE, PALE};
use super::pages::{choice, heading, other_button, page};
use super::part::{Part, part};
use crate::key::Choice;
use crate::link::Intent;
use crate::model::{Device, Looks, Strictness, Talk};
use crate::words::clean;

/// What the choice for steady noise does and costs, for people. Clicks are named because they stay, and only
/// what was measured is in here.
const STEADY_NOISE: &str = "This is for a steady noise, such as a fan. Clicks of keys and buttons stay. \
    If you make it softer, others hear you 0.01 seconds later.";
const UPDATES: &str = "Brmble asks GitHub at its start and every 3 hours. GitHub then sees your network \
    address, and nothing else about you.";
/// When a change counts. A talk key ends the sentence itself, so with one nothing is broken off.
const COUNTS_BY_VOICE: &str = "A change counts the next time you speak, or after 2 seconds.";
const COUNTS_BY_KEY: &str = "A change counts the next time you speak.";

impl View {
    pub(super) fn settings_page(&self, low: bool, cx: &mut Context<Self>) -> Part {
        let settings = &self.model.settings;
        let by_key = matches!(settings.talk, Talk::Key(_));
        let hold = if settings.hears_keys {
            "While you hold a key or mouse button"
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
            .child(self.steady_noise(by_key, cx))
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
            .when(!by_key, |page| page.child(self.strictness(cx)))
            .when(by_key && settings.hears_keys, |page| {
                page.child(self.talk_key(cx))
            })
            .children(settings.updates.map(|looks| self.updates(looks, cx)))
            .child(build())
    }

    /// Whether the program looks for new versions, and what that means.
    fn updates(&self, looks: Looks, cx: &mut Context<Self>) -> Part {
        let lines = [
            ("settings-updates-look", "Look for them", true),
            ("settings-updates-not", "Do not look", false),
        ];
        let lines = lines.map(|(id, name, on)| {
            self.radio(id, name, on == looks.on, cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Intent::LookForUpdates(on), cx);
                }))
        });
        let last = match looks.answered {
            _ if !looks.on => String::new(),
            None => " It has no answer yet.".into(),
            Some(0) => " The last answer came just now.".into(),
            Some(minutes) => format!(" The last answer came {} ago.", ago(minutes)),
        };
        let text = format!("{UPDATES}{last}");
        group("settings-updates", "New versions of Brmble")
            .children(lines)
            .child(
                part("settings-updates-note", Role::Label, text.clone())
                    .pt(px(4.))
                    .child(div().text_color(rgb(INK_SOFT)).child(text)),
            )
    }

    /// Whether steady noise gets softer for the others. It also counts with a talk key.
    fn steady_noise(&self, by_key: bool, cx: &mut Context<Self>) -> Part {
        let is_softer = self.model.settings.suppresses_noise;
        let lines = [
            ("settings-steady-keep", "Send it as it is", false),
            ("settings-steady-soften", "Make it softer", true),
        ];
        let lines = lines.map(|(id, name, softer)| {
            self.radio(id, name, softer == is_softer, cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Intent::SuppressNoise(softer), cx);
                }))
        });
        let counts = if by_key {
            COUNTS_BY_KEY
        } else {
            COUNTS_BY_VOICE
        };
        let text = format!("{STEADY_NOISE} {counts}");
        group("settings-steady", "Steady noise")
            .children(lines)
            .child(
                part("settings-steady-note", Role::Label, text.clone())
                    .pt(px(4.))
                    .child(div().text_color(rgb(INK_SOFT)).child(text)),
            )
    }

    /// How much a sound must stand out to open the microphone, and how the one of now counts.
    fn strictness(&self, cx: &mut Context<Self>) -> Part {
        let settings = &self.model.settings;
        let lines = Strictness::ALL.map(|strictness| {
            let id = format!("settings-noise-{}", strictness.key());
            let chosen = strictness == settings.strictness;
            self.radio(id, strictness.name(), chosen, cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Intent::Strictness(strictness), cx);
                }))
        });
        let heard = self.model.voice.as_ref().is_some_and(|voice| !voice.silent);
        group("settings-noise", "What opens the microphone")
            .children(lines)
            // An old answer would look like one of now.
            .children(settings.speech.filter(|_| self.known).map(|speech| {
                let text = match (speech, heard) {
                    (true, true) => "Now: counts as speech",
                    (false, true) => "Now: counts as noise",
                    // Whoever tries this while muted must not believe that others hear it.
                    (true, false) => "Now: counts as speech. Nobody hears you.",
                    (false, false) => "Now: counts as noise. Nobody hears you.",
                };
                part("settings-noise-now", Role::Label, text)
                    .pt(px(4.))
                    .text_color(rgb(INK_SOFT))
                    .child(text)
            }))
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

    pub(super) fn show_settings(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings == on {
            return;
        }
        self.settings = on;
        // The page with the password is not visible now.
        self.forget_password(cx);
        self.page_scroll.reset();
        if self.is_choosing() || self.model.settings.choice != Choice::None {
            // It also takes the text away that says how the last choice ended.
            self.send(Intent::ChooseKey(false), cx);
        }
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

fn ago(minutes: u64) -> String {
    match (minutes / 60, minutes) {
        (0, 1) => "1 minute".into(),
        (0, minutes) => format!("{minutes} minutes"),
        (1, _) => "1 hour".into(),
        (hours, _) => format!("{hours} hours"),
    }
}

/// For somebody who reports a problem. Only the workflow for releases gives a name.
const BUILD: &str = match option_env!("BRMBLE_BUILD") {
    Some(name) => name,
    None => concat!(env!("CARGO_PKG_VERSION"), ", not a release"),
};

fn build() -> Part {
    let text = format!("Brmble {BUILD}");
    part("settings-build", Role::Label, text.clone())
        .flex_none()
        .text_color(rgb(INK_SOFT))
        .child(text)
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
