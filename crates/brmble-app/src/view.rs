//! The window: it draws the newest model and sends intents. It never waits for the worker.

mod bar;
mod channels;
mod frame;
mod look;
mod part;
mod people;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use brmble_client::ROOT_CHANNEL;
use futures::StreamExt as _;
use futures::channel::mpsc::Receiver;
use gpui::{
    App, Bounds, Context, FocusHandle, KeyBinding, Role, ScrollHandle, SharedString, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, prelude::*, px, rgb, size,
};

use crate::link::{Front, Intent};
use crate::model::{Item, Model};
use look::{BACKGROUND, FONT, INK};
use part::part;

actions!(brmble, [NextPart, PreviousPart]);

/// How often the window looks for signs of life during a call.
const LOOK: Duration = Duration::from_millis(100);

/// The smallest window in which everything fits.
const SMALLEST: (f32, f32) = (960., 600.);

/// Opens the window and returns when it is closed.
pub fn run(front: Front, changes: Receiver<()>, (width, height): (f32, f32)) {
    let app = gpui_platform::application().with_assets(look::Assets);
    app.run(move |cx| {
        #[cfg(feature = "driver")]
        {
            let version = Some(env!("CARGO_PKG_VERSION").into());
            let name = Some("brmble-app".into());
            let options = gpui_driver::DriverOptions {
                app_name: name,
                app_version: version,
            };
            gpui_driver::init_with_options(cx, options);
            cx.set_reduce_motion(true);
        }
        prepare(cx);
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(SMALLEST.0), px(SMALLEST.1))),
            // A test must not take the keyboard from somebody who works.
            focus: !cfg!(feature = "driver"),
            titlebar: Some(TitlebarOptions {
                title: Some("Brmble".into()),
                appears_transparent: true,
                ..TitlebarOptions::default()
            }),
            ..WindowOptions::default()
        };
        let window = cx.open_window(options, |window, cx| {
            cx.new(|cx| View::new(front, changes, window, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(error) = window.await {
                eprintln!("the window does not open: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}

/// Font and keys, once per program.
fn prepare(cx: &mut App) {
    if let Err(error) = look::add_font(cx) {
        // Windows then takes another font, and everything can still be read.
        eprintln!("the font does not load: {error:#}");
    }
    cx.bind_keys([
        KeyBinding::new("tab", NextPart, None),
        KeyBinding::new("shift-tab", PreviousPart, None),
    ]);
}

struct View {
    front: Front,
    /// The newest model of the worker.
    model: Arc<Model>,
    /// Whether what the model says about our voice still holds.
    known: bool,
    root: FocusHandle,
    channels: FocusHandle,
    scroll: ScrollHandle,
    /// Channels that hide their contents.
    folded: BTreeSet<u32>,
    /// The line of the channel list that the arrow keys are on.
    cursor: Item,
    talk: FocusHandle,
    /// The talk button is down.
    held: bool,
    _subscriptions: [Subscription; 2],
}

impl View {
    fn new(
        mut front: Front,
        mut changes: Receiver<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Without this, no key works before the first click.
        let root = cx.focus_handle();
        window.focus(&root, cx);

        // GPUI ignores the tab index of a part that gets its handle from outside.
        let stop = |cx: &mut Context<Self>| cx.focus_handle().tab_index(0).tab_stop(true);
        let talk = stop(cx);
        let subscriptions = [
            cx.on_blur(&talk, window, |this, _, cx| this.release(cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.release(cx);
                }
            }),
        ];

        cx.spawn(async move |this, cx| {
            while changes.next().await.is_some() {
                if this.update(cx, |this, cx| this.look(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                let looked = this.update(cx, |this, cx| {
                    if this.model.voice.is_some() {
                        this.look(cx);
                    }
                });
                if looked.is_err() {
                    return;
                }
            }
        })
        .detach();

        let known = front.is_known(cx.background_executor().now());
        let model = front.model();
        let cursor = Item::Channel(model.own_channel().unwrap_or(ROOT_CHANNEL));
        Self {
            front,
            model,
            known,
            root,
            channels: stop(cx),
            scroll: ScrollHandle::new(),
            folded: BTreeSet::new(),
            cursor,
            talk,
            held: false,
            _subscriptions: subscriptions,
        }
    }

    /// Takes the newest model, and draws only if something changed.
    fn look(&mut self, cx: &mut Context<Self>) {
        let asked = (self.front.asked_to_mute(), self.front.asked_to_deafen());
        let known = self.front.is_known(cx.background_executor().now());
        let model = self.front.model();
        let same = known == self.known
            && Arc::ptr_eq(&model, &self.model)
            && asked == (self.front.asked_to_mute(), self.front.asked_to_deafen());
        if same {
            return;
        }
        self.known = known;
        self.model = model;
        if self
            .model
            .voice
            .as_ref()
            .is_none_or(|voice| voice.key.is_none())
        {
            // The button is gone, so nobody would hear that it goes up.
            self.release(cx);
        }
        cx.notify();
    }

    fn send(&mut self, intent: Intent, cx: &mut Context<Self>) {
        self.front.send(intent, cx.background_executor().now());
        cx.notify();
    }

    fn press(&mut self, cx: &mut Context<Self>) {
        if !self.held {
            self.held = true;
            self.send(Intent::Press, cx);
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if self.held {
            self.held = false;
            self.send(Intent::Release, cx);
        }
    }

    /// The name of somebody, for people.
    fn name(&self, session: u32) -> SharedString {
        let name = self.model.users.get(&session).map_or("", |user| &user.name);
        if session == self.model.me {
            format!("{name} (you)").into()
        } else {
            name.to_owned().into()
        }
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        // The two breakpoints of the mockup.
        let narrow = viewport.width <= px(1100.);
        let low = viewport.height <= px(700.);
        let app = part("app", Role::Main, "Brmble")
            .track_focus(&self.root)
            .on_action(cx.listener(|_, _: &NextPart, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousPart, window, cx| window.focus_prev(cx)))
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT)
            .text_size(px(14.))
            .line_height(px(20.))
            .bg(rgb(BACKGROUND))
            .text_color(rgb(INK))
            .child(frame::frame(low));
        let Some(voice) = self.model.voice.clone() else {
            let text = "Not connected";
            return app.child(
                part("not-connected", Role::Status, text)
                    .p(px(32.))
                    .child(text),
            );
        };
        app.child(
            gpui::div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.people(narrow, low))
                .child(self.side(narrow, window, cx)),
        )
        .child(self.bar(&voice, narrow, low, cx))
    }
}

#[cfg(test)]
mod tests;
