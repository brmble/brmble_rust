//! The window: it draws the newest model and sends intents. It never waits for the worker.

mod bar;
mod channels;
mod frame;
mod look;
mod part;
mod people;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brmble_client::ROOT_CHANNEL;
use brmble_client::input::{self, Input};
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

/// Without a word from the system that something is down, a hold does not last longer than this.
const LONGEST_UNSEEN: Duration = Duration::from_secs(60);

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

/// What holds the talk button down.
#[derive(Debug, Clone, Copy)]
struct Hold {
    input: Input,
    /// The system said that it is down, so we can believe it when it says that it is up. Only the same
    /// thing then ends the hold. A finger on the screen can go without this. Then anything that goes
    /// up ends it, and it does not last longer than [`LONGEST_UNSEEN`].
    seen: bool,
    since: Instant,
}

/// For changes in a focus event. Those come while GPUI finishes a frame, and it then forgets that
/// something changed.
fn draw_again(window: &Window, cx: &mut Context<View>) {
    cx.defer_in(window, |_, _, cx| cx.notify());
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
    held: Option<Hold>,
    /// The real state of a key or button. Tests have their own.
    is_down: fn(Input) -> Option<bool>,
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
            cx.on_blur(&talk, window, |this, window, cx| {
                this.release(cx);
                draw_again(window, cx);
            }),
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
                    if this.model.voice.is_some() || this.front.is_behind() {
                        this.look(cx);
                    }
                    this.check_hold(cx);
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
            held: None,
            is_down: input::is_down,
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

    fn press(&mut self, input: Input, cx: &mut Context<Self>) {
        if self.held.is_none() {
            self.held = Some(Hold {
                input,
                seen: (self.is_down)(input) == Some(true),
                since: cx.background_executor().now(),
            });
            self.send(Intent::Press, cx);
        }
    }

    /// This went up, or with `None` something that never holds the button.
    fn let_go(&mut self, input: Option<Input>, cx: &mut Context<Self>) {
        let ends = |hold: Hold| !hold.seen || input == Some(hold.input);
        if self.held.is_some_and(ends) {
            self.release(cx);
        }
    }

    /// Ends the hold, whatever started it.
    fn release(&mut self, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            self.send(Intent::Release, cx);
        }
    }

    /// Something can take the message away that a button went up, so this looks for itself.
    fn check_hold(&mut self, cx: &mut Context<Self>) {
        let Some(hold) = &mut self.held else {
            return;
        };
        let down = (self.is_down)(hold.input);
        hold.seen |= down == Some(true);
        let over = if hold.seen {
            down == Some(false)
        } else {
            let now = cx.background_executor().now();
            now.saturating_duration_since(hold.since) >= LONGEST_UNSEEN
        };
        if over {
            self.release(cx);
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
        // After a time without drawing the last answer can be too old.
        self.known &= self.front.is_fresh(cx.background_executor().now());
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
