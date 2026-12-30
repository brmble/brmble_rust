//! The window: it draws the newest model and sends intents. It never waits for the worker.

mod bar;
mod channels;
mod chat;
mod field;
mod frame;
mod key;
mod look;
mod notices;
mod pages;
mod part;
mod people;
mod scroll;
mod select;
mod settings;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brmble_client::ROOT_CHANNEL;
use brmble_client::input::{self, Input};
use futures::StreamExt as _;
use futures::channel::mpsc::Receiver;
use gpui::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, KeyBinding, KeyUpEvent,
    ModifiersChangedEvent, Role, ScrollHandle, Subscription, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, div, prelude::*, px, rgb, size,
};

use crate::link::{Front, Intent};
use crate::model::{Item, Model, Stage, Talk};
use crate::words;
use chat::ChatView;
use field::Field;
use key::Swallowed;
use look::{BACKGROUND, FONT, INK};
use part::part;
use scroll::{PageScroll, Texts};

actions!(brmble, [NextPart, PreviousPart]);

/// How often the window looks for signs of life during a call.
const LOOK: Duration = Duration::from_millis(100);

/// How often the window looks whether nobody can see it, until it is shown.
const HIDDEN: Duration = Duration::from_secs(5);

/// Without a word from the system that something is down, a hold does not last longer than this.
const LONGEST_UNSEEN: Duration = Duration::from_secs(60);

/// The smallest window in which everything fits.
const SMALLEST: (f32, f32) = (960., 600.);

/// Opens the window and returns when it is closed.
///
/// Calls `shown` once the window is there: after its first picture, or if nobody can see it. Calls `session_ends`
/// if Windows ends the program while the window is open. **Then this mostly does not return**, see [`before_the_end`].
pub fn run(
    front: Front,
    changes: Receiver<()>,
    (width, height): (f32, f32),
    shown: impl FnOnce() + 'static,
    session_ends: impl FnOnce() + 'static,
) {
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
        before_the_end(session_ends, cx);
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
            when_shown(shown, window, cx);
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

/// At `WM_ENDSESSION`, GPUI ends the program itself as soon as this is done. It waits only 200 ms for a future, so
/// `session_ends` has to do its waiting right here. A user who closes the window also gets here, but then no window is
/// left and [`run`] returns: whoever called it takes all the time that he needs.
fn before_the_end(session_ends: impl FnOnce() + 'static, cx: &App) {
    let mut session_ends = Some(session_ends);
    cx.on_app_quit(move |cx| {
        if !cx.windows().is_empty()
            && let Some(session_ends) = session_ends.take()
        {
            session_ends();
        }
        async {}
    })
    .detach();
}

/// The program that this one replaced goes away after this, and without it there is no way back. So a window
/// that shows nothing does not count, unless it is behind another one or minimized: Windows then gives us
/// nothing to draw.
fn when_shown(shown: impl FnOnce() + 'static, window: &mut Window, cx: &mut App) {
    let shown = Rc::new(RefCell::new(Some(shown)));
    let first = shown.clone();
    // The first one can come before the first picture.
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |_, _| {
            if let Some(shown) = first.take() {
                shown();
            }
        });
    });
    window
        .spawn(cx, async move |cx| {
            while shown.borrow().is_some() {
                cx.background_executor().timer(HIDDEN).await;
                let Ok(visible) = cx.update(|window, _| window.is_visible()) else {
                    // It is gone, and nobody ever saw it.
                    return;
                };
                if !visible && let Some(shown) = shown.take() {
                    shown();
                }
            }
        })
        .detach();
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
    cx.bind_keys(field::keys());
    cx.bind_keys(chat::keys());
}

/// What fills the window. Another page means that the keyboard starts again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Refused,
    Starting,
    OldAccount,
    Account,
    Connect,
    Connecting,
    Certificate,
    Main,
    Ended,
}

impl From<&Stage> for Page {
    fn from(stage: &Stage) -> Self {
        match stage {
            Stage::Refused(_) => Self::Refused,
            Stage::Starting => Self::Starting,
            Stage::OldAccount(_) => Self::OldAccount,
            Stage::Account { .. } => Self::Account,
            Stage::Connect | Stage::Failed(_) => Self::Connect,
            Stage::Connecting(_) => Self::Connecting,
            Stage::Certificate { .. } => Self::Certificate,
            Stage::Online | Stage::Reconnecting(..) => Self::Main,
            Stage::Ended(_) => Self::Ended,
        }
    }
}

/// For changes in a focus event. Those come while GPUI finishes a frame, and it then forgets that
/// something changed.
fn draw_again(window: &Window, cx: &mut Context<View>) {
    cx.defer_in(window, |_, _, cx| cx.notify());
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

struct View {
    front: Front,
    /// The newest model of the worker.
    model: Arc<Model>,
    /// Whether what the model says about our voice still holds.
    known: bool,
    root: FocusHandle,
    /// The part of a page that gets the keyboard first.
    first: FocusHandle,

    address: Entity<Field>,
    name: Entity<Field>,
    password: Entity<Field>,
    /// The address that was in its field when somebody typed the password.
    password_for: String,
    /// What is wrong with the fields.
    problem: Option<&'static str>,

    page_scroll: PageScroll,
    texts: Texts,
    people_scroll: PageScroll,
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
    /// What people call this time, in milliseconds since 1970. Tests have their own.
    when: fn(u64) -> String,

    chat: ChatView,
    /// What people wrote, to select and copy it.
    reading: FocusHandle,
    /// What the user writes for the others.
    words: Entity<Field>,

    /// The person whose volume is open.
    adjusted: Option<u32>,

    open_settings: FocusHandle,
    settings: bool,
    /// The button that chooses the talk key.
    key: FocusHandle,
    swallowed: Swallowed,
    _subscriptions: [Subscription; 10],
}

impl View {
    fn new(
        mut front: Front,
        mut changes: Receiver<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // GPUI ignores the tab index of a part that gets its handle from outside.
        let stop = |cx: &mut Context<Self>| cx.focus_handle().tab_index(0).tab_stop(true);
        let (talk, key) = (stop(cx), stop(cx));
        let field = |id, name, secret, cx: &mut Context<Self>| {
            cx.new(|cx| Field::new(id, name, secret, cx))
        };
        let address = field("connect-address", "Address of the server", false, cx);
        let password = field("connect-password", "Password of the server", true, cx);
        let words = cx.new(|cx| Field::new("chat-text", "Message", false, cx).prose(chat::LONGEST));
        let writing = words.read(cx).focus_handle().clone();
        let subscriptions = [
            cx.on_focus(&writing, window, |this, window, cx| {
                this.tell_writes(window, cx);
            }),
            cx.on_blur(&writing, window, |this, window, cx| {
                this.tell_writes(window, cx);
            }),
            // The button to send is only there with a text.
            cx.observe(&words, |_, _, cx| cx.notify()),
            cx.observe(&address, |this, _, cx| this.address_changed(cx)),
            cx.observe(&password, |this, _, cx| this.password_changed(cx)),
            cx.on_blur(&talk, window, |this, window, cx| {
                this.release(cx);
                draw_again(window, cx);
            }),
            cx.on_blur(&key, window, |this, window, cx| {
                this.stop_choosing(window, cx);
                draw_again(window, cx);
            }),
            // The part with the keyboard is gone, for example the button of a message. Without this
            // Tab would do nothing until somebody clicks.
            cx.on_focus_lost(window, |this, window, cx| window.focus(&this.root, cx)),
            // For the choice of a key this is a second safeguard: its button loses the keyboard at the same
            // moment, and that ends the choice too. So no test notices if `leave_choice` is missing here.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.chat.stop_dragging();
                    this.release(cx);
                    this.leave_choice(cx);
                }
            }),
            // A window can be minimized or hidden that did not have the keyboard.
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                if !visibility.is_visible() {
                    this.release(cx);
                    this.leave_choice(cx);
                }
            }),
        ];

        cx.spawn_in(window, async move |this, cx| {
            while changes.next().await.is_some() {
                let looked = this.update_in(cx, |this, window, cx| this.look(window, cx));
                if looked.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                let looked = this.update_in(cx, |this, window, cx| {
                    if this.shows_now() || this.front.is_behind() {
                        this.look(window, cx);
                    }
                    this.check_hold(cx);
                    this.follow_chat(window, cx);
                });
                if looked.is_err() {
                    return;
                }
            }
        })
        .detach();

        let known = front.is_known(cx.background_executor().now());
        let model = front.model();
        let view = Self {
            front,
            known,
            root: cx.focus_handle(),
            first: stop(cx),
            address,
            name: field("connect-name", "Your name", false, cx),
            password,
            password_for: String::new(),
            problem: None,
            page_scroll: PageScroll::default(),
            texts: Texts::default(),
            people_scroll: PageScroll::default(),
            channels: stop(cx),
            scroll: ScrollHandle::new(),
            folded: BTreeSet::new(),
            cursor: Item::Channel(model.own_channel().unwrap_or(ROOT_CHANNEL)),
            talk,
            held: None,
            is_down: input::is_down,
            when: chat::when,
            chat: ChatView::default(),
            reading: stop(cx),
            words,
            adjusted: None,
            open_settings: stop(cx),
            settings: false,
            key,
            swallowed: Swallowed::default(),
            model,
            _subscriptions: subscriptions,
        };
        view.fill_in(cx);
        view.start(window, cx);
        view
    }

    /// The server of the last time, if nobody typed anything yet.
    fn fill_in(&self, cx: &mut Context<Self>) {
        let empty = |field: &Entity<Field>, cx: &App| field.read(cx).text().is_empty();
        if let Some(login) = self.model.recent.first()
            && empty(&self.address, cx)
            && empty(&self.name, cx)
        {
            let address = words::shown(&login.server);
            self.address.update(cx, |field, cx| field.set(&address, cx));
            self.name.update(cx, |field, cx| field.set(&login.name, cx));
        }
    }

    /// Gives the keyboard to the page. Without this, no key works before the first click.
    fn start(&self, window: &mut Window, cx: &mut Context<Self>) {
        let first = match Page::from(&self.model.stage) {
            Page::Connect => self.address.read(cx).focus_handle().clone(),
            Page::Refused
            | Page::OldAccount
            | Page::Account
            | Page::Connecting
            | Page::Certificate
            | Page::Ended => self.first.clone(),
            Page::Starting | Page::Main => self.root.clone(),
        };
        window.focus(&first, cx);
    }

    /// Takes the newest model, and draws only if something changed.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let before = std::mem::replace(&mut self.model, model);
        if self.model.restarts {
            window.remove_window();
            return;
        }
        if !self.has_talk_button() {
            // Nobody would hear that it goes up.
            self.release(cx);
        }
        self.follow_choice(&before.settings.choice, cx);
        if Page::from(&self.model.stage) != Page::from(&before.stage) {
            self.show_settings(false, window, cx);
            self.forget_password(cx);
            self.page_scroll.reset();
            self.adjusted = None;
            self.people_scroll.reset();
            if Page::from(&self.model.stage) != Page::Main {
                self.chat.close();
                self.words.update(cx, |field, cx| field.set("", cx));
            }
            self.fill_in(cx);
            self.start(window, cx);
            if let Some(channel) = self.model.own_channel() {
                self.cursor = Item::Channel(channel);
            }
        }
        self.follow_chat(window, cx);
        cx.notify();
    }

    /// Something on the screen is about this very moment, so it has to go when it gets too old.
    fn shows_now(&self) -> bool {
        let online = Page::from(&self.model.stage) == Page::Main;
        online || self.settings || self.model.voice.is_some()
    }

    fn has_talk_button(&self) -> bool {
        self.model.voice.is_some()
            && matches!(self.model.settings.talk, Talk::Key(_))
            && Page::from(&self.model.stage) == Page::Main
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

    /// Something can take the message away that a button went up, so this looks for itself. It also tells
    /// the worker that the window still works. If that came too late, the hold is over here as well.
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
        if over || !self.front.still_held() {
            self.release(cx);
        }
    }

    fn page(&self, low: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = match &self.model.stage {
            _ if self.settings => self.settings_page(low, cx),
            Stage::Refused(refusal) => self.refused_page(refusal, low, cx),
            Stage::Starting => self.starting_page(low),
            Stage::OldAccount(problem) => self.old_account_page(problem.as_ref(), low, cx),
            Stage::Connect => self.connect_page(None, low, cx),
            Stage::Failed(offline) => self.connect_page(Some(offline), low, cx),
            Stage::Account { server, accounts } => self.account_page(server, accounts, low, cx),
            Stage::Connecting(server) => self.connecting_page(server, low, cx),
            Stage::Certificate { server, old, new } => {
                self.certificate_page(server, old, new, low, cx)
            }
            Stage::Ended(offline) => self.ended_page(offline, low, cx),
            Stage::Online | Stage::Reconnecting(..) => return None,
        };
        Some(self.page_scroll.around(page).into_any_element())
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // After a time without drawing the last answer can be too old.
        self.known &= self.front.is_fresh(cx.background_executor().now());
        if self.held.is_some() && !self.talk.is_focused(window) {
            // GPUI does not tell who loses the keyboard in a window that is not active.
            self.release(cx);
        }
        let viewport = window.viewport_size();
        // The two breakpoints of the mockup.
        let narrow = viewport.width <= px(1100.);
        let low = viewport.height <= px(700.);
        let main = Page::from(&self.model.stage) == Page::Main;
        let column = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.notices(narrow, cx))
            .child(match self.page(low, cx) {
                Some(page) => page,
                None => self.people(narrow, low, cx).into_any_element(),
            });
        let voice = self.model.voice.as_ref().filter(|_| main).cloned();
        part("app", Role::Main, "Brmble")
            .track_focus(&self.root)
            .capture_any_mouse_down(cx.listener(Self::mouse_down))
            .capture_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                this.swallowed.up(&event.keystroke.key);
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                let now = cx.background_executor().now();
                this.swallowed.modifiers(event, now);
            }))
            // GPUI looks for these two before it gives the key to anybody else.
            .on_action(cx.listener(|this, _: &NextPart, window, cx| {
                if this.swallows("tab", None, cx) {
                    return;
                }
                this.page_scroll.follow();
                this.people_scroll.follow();
                window.focus_next(cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousPart, window, cx| {
                if this.swallows("tab", None, cx) {
                    return;
                }
                this.page_scroll.follow();
                this.people_scroll.follow();
                window.focus_prev(cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT)
            .text_size(px(14.))
            .line_height(px(20.))
            .bg(rgb(BACKGROUND))
            .text_color(rgb(INK))
            .child(self.frame(low, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(column)
                    .when(main, |row| row.child(self.side(narrow, window, cx))),
            )
            .children(voice.map(|voice| self.bar(&voice, narrow, low, window, cx)))
    }
}

#[cfg(test)]
mod tests;
