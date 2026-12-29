//! The pages for a time without a connection: the start, connect, connecting, another certificate and
//! the end.

use brmble_client::{Fingerprint, ServerAddress};
use gpui::{
    App, Context, Div, Entity, FontWeight, Pixels, Role, SharedString, div, prelude::*, px, rgb,
};

use super::View;
use super::field::Field;
use super::look::{
    BACKGROUND, COBALT, COBALT_LIGHT, FOCUS, HOVER, INK, INK_SOFT, LINE, PALE, RED, RED_SOFT,
};
use super::part::{Part, button, part, ring};
use super::scroll::SHORT;
use crate::link::{Intent, Password};
use crate::model::{Account, Login, Refusal};
use crate::words::{self, Offline};

/// Wide enough for a long address, and narrow enough to read.
const WIDTH: f32 = 480.;
/// Of what a server says: six lines.
const HIGHEST: Pixels = px(144.);

impl View {
    /// Without a worker there is nothing to do here but to close the window.
    pub(super) fn refused_page(
        &self,
        refusal: &Refusal,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Part {
        page("refused", "Not started", low)
            .child(self.message(
                "refused-reason",
                refusal.title().to_owned(),
                Some(words::clean(&refusal.text())),
                cx,
            ))
            .child(
                div().flex().child(
                    self.page_scroll
                        .stop_with(main_button("refused-close", "Close"), &self.first)
                        .on_click(|_, window, _| window.remove_window()),
                ),
            )
    }

    /// Reading the settings takes milliseconds, unless another program holds them.
    pub(super) fn starting_page(&self, low: bool) -> Part {
        let text = "One moment";
        page("starting", "Starting", low).child(
            part("starting-state", Role::Status, text)
                .text_size(px(24.))
                .line_height(px(32.))
                .font_weight(FontWeight::BOLD)
                .child(text),
        )
    }

    pub(super) fn old_account_page(
        &self,
        problem: Option<&String>,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Part {
        let text = "Your account can come along: your servers, their passwords, and the certificate by \
                    which they know you. Nothing changes in the old program. If both are connected with \
                    this account, the server keeps only the one that came last.";
        let other = "If you start as somebody new, servers do not know you any more, and your rights and \
                     registered name stay with the old account.";
        let paragraph = |id, text: &'static str| {
            part(id, Role::Label, text)
                .text_size(px(16.))
                .line_height(px(24.))
                .child(text)
        };
        page("old-account", "Old account", low)
            .child(heading(
                "old-account-title",
                "You used Brmble before on this computer",
            ))
            .when_some(problem, |page, problem| {
                let title = "Your account did not come along".to_owned();
                let detail = Some(words::clean(problem));
                page.child(self.message("old-account-problem", title, detail, cx))
            })
            .child(paragraph("old-account-text", text))
            .child(paragraph("old-account-otherwise", other))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        self.page_scroll
                            .stop_with(
                                main_button("old-account-take", "Take it along"),
                                &self.first,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(Intent::OldAccount(true), cx);
                            })),
                    )
                    .child(
                        self.page_scroll
                            .stop(other_button("old-account-new", "Start as somebody new"), cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(Intent::OldAccount(false), cx);
                            })),
                    ),
            )
    }

    pub(super) fn connect_page(
        &self,
        failed: Option<&Offline>,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Part {
        // What we say about the fields comes first: it is newer than the last attempt.
        let problem = self.problem.map(|problem| (problem.to_owned(), None));
        let problem =
            problem.or_else(|| failed.map(|failed| (failed.title().to_owned(), failed.detail())));
        page("connect", "Connect", low)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let in_field = [&this.address, &this.name, &this.password]
                    .iter()
                    .any(|field| field.read(cx).focus_handle().is_focused(window));
                if in_field && event.keystroke.key == "enter" && !event.is_held {
                    this.connect(cx);
                }
            }))
            .child(heading("connect-title", "Connect to a server"))
            .when_some(problem, |page, (title, detail)| {
                page.child(self.message("connect-problem", title, detail, cx))
            })
            .child(self.labelled("Address", &self.address, cx))
            .child(self.labelled("Your name", &self.name, cx))
            .child(self.labelled("Password, if the server has one", &self.password, cx))
            .child(
                div().flex().pt(px(4.)).child(
                    self.page_scroll
                        .stop(main_button("connect-go", "Connect"), cx)
                        .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                ),
            )
            .when(!self.model.recent.is_empty(), |page| {
                page.child(heading("connect-recent", "Servers you used").pt(px(12.)))
                    .children(self.model.recent.iter().map(|login| {
                        let login = login.clone();
                        let place = words::shown(&login.server);
                        let name = words::clean(&login.name);
                        let line = choice(
                            format!("connect-recent-{}", login.key()),
                            Role::Button,
                            format!("Connect to {place} as {name}"),
                        );
                        self.page_scroll
                            .stop(line, cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.problem = None;
                                // It was typed for the server in the field.
                                this.forget_password(cx);
                                this.send(Intent::Again(login.clone()), cx);
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::BOLD)
                                    .child(place),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(180.))
                                    .truncate()
                                    .text_color(rgb(INK_SOFT))
                                    .child(name),
                            )
                    }))
            })
    }

    fn labelled(&self, name: &'static str, field: &Entity<Field>, cx: &Context<Self>) -> Div {
        div()
            .relative()
            .flex_none()
            .child(div().pb(px(4.)).font_weight(FontWeight::BOLD).child(name))
            .child(field.clone())
            .child(self.page_scroll.eye(field.read(cx).focus_handle()))
    }

    /// Sends what is in the fields, or says what is wrong with it.
    pub(super) fn connect(&mut self, cx: &mut Context<Self>) {
        let server = words::address(self.address.read(cx).text());
        let name = self.name.read(cx).text().trim().to_owned();
        self.problem = match &server {
            Err(problem) => Some(problem),
            Ok(_) if name.is_empty() => Some("Fill in your name"),
            Ok(_) => None,
        };
        if let (Ok(server), None) = (server, self.problem) {
            let password = Password(self.password.read(cx).text().to_owned());
            // The worker has it now, so it need not stay here.
            self.forget_password(cx);
            self.send(Intent::Connect(Login { server, name }, password), cx);
        }
        cx.notify();
    }

    pub(super) fn forget_password(&mut self, cx: &mut Context<Self>) {
        self.password_for.clear();
        self.password.update(cx, |field, cx| field.set("", cx));
    }

    /// Notes for which server the password is that somebody types.
    pub(super) fn password_changed(&mut self, cx: &mut Context<Self>) {
        if self.password.read(cx).text().is_empty() {
            self.password_for.clear();
        } else if self.password_for.is_empty() {
            self.password_for = self.address.read(cx).text().trim().to_owned();
        }
    }

    /// A password that was typed for one server does not go to another one.
    pub(super) fn address_changed(&mut self, cx: &mut Context<Self>) {
        let address = self.address.read(cx).text();
        if !self.password_for.is_empty() && !words::same_server(&self.password_for, address) {
            self.forget_password(cx);
        }
    }

    /// Nobody was contacted yet. No account has the keyboard, so that Enter on the page before does not
    /// choose one.
    pub(super) fn account_page(
        &self,
        server: &ServerAddress,
        accounts: &[Account],
        low: bool,
        cx: &mut Context<Self>,
    ) -> Part {
        let text = format!(
            "You have more than one account from the old program, and Brmble does not know which one is \
             for {}. With another one you are somebody else there, without your rights and your \
             registered name. Brmble remembers what you choose.",
            words::shown(server)
        );
        page("account", "Choose an account", low)
            .child(heading("account-title", "Who are you on this server?"))
            .child(
                part("account-text", Role::Label, text.clone())
                    .text_size(px(16.))
                    .line_height(px(24.))
                    .child(text),
            )
            .children(accounts.iter().map(|account| {
                let id = account.id.clone();
                let (name, used) = (words::clean(&account.name), account.known_on());
                let line = choice(
                    format!("account-{id}"),
                    Role::Button,
                    format!("Be {name}. {used}"),
                );
                self.page_scroll
                    .stop(line.about(words::shown(server)), cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(Intent::UseAccount(id.clone()), cx);
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::BOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(260.))
                            .truncate()
                            .text_color(rgb(INK_SOFT))
                            .child(used),
                    )
            }))
            .child(
                div().flex().child(
                    self.page_scroll
                        .stop_with(
                            other_button("account-cancel", "Do not connect"),
                            &self.first,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Cancel, cx))),
                ),
            )
    }

    pub(super) fn connecting_page(
        &self,
        server: &ServerAddress,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Part {
        let text = format!("Connecting to {}", words::shown(server));
        page("connecting", "Connecting", low)
            .child(
                part("connecting-state", Role::Status, text.clone())
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .font_weight(FontWeight::BOLD)
                    .child(text),
            )
            // Windows shows that too, and nobody has to wonder about it.
            .children(self.model.microphone.as_ref().map(|name| {
                let text = format!(
                    "Your microphone is open already ({}). Nobody hears you before you are connected.",
                    words::clean(name)
                );
                part("connecting-microphone", Role::Label, text.clone()).child(text)
            }))
            .child(
                div().flex().child(
                    self.page_scroll
                        .stop_with(other_button("connecting-cancel", "Cancel"), &self.first)
                        .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Cancel, cx))),
                ),
            )
    }

    /// Nothing was sent to this server. The safe choice has the keyboard.
    pub(super) fn certificate_page(
        &self,
        server: &ServerAddress,
        old: &Fingerprint,
        new: &Fingerprint,
        low: bool,
        cx: &mut Context<Self>,
    ) -> Part {
        let text = format!(
            "{} shows another certificate than before. The administrator may have replaced it, or \
             somebody stands between you and the server and can listen. Your name and password were \
             not sent. Ask the administrator before you trust it.",
            words::shown(server)
        );
        let sum = |id, title: &'static str, value: &Fingerprint| {
            let value = words::fingerprint(&value.0);
            part(id, Role::Label, format!("{title}: {value}"))
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(LINE))
                .child(div().text_color(rgb(INK_SOFT)).child(title))
                .children(lines(&value))
        };
        page("certificate", "Another certificate", low)
            .child(heading("certificate-title", "This may be another server"))
            .child(
                part("certificate-text", Role::Alert, text.clone())
                    .text_size(px(16.))
                    .line_height(px(24.))
                    .child(text),
            )
            .child(sum("certificate-old", "Until now", old))
            .child(sum("certificate-new", "Now", new))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        self.page_scroll
                            .stop_with(
                                main_button("certificate-refuse", "Do not connect"),
                                &self.first,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send(Intent::RefuseCertificate, cx);
                            })),
                    )
                    .child(
                        self.page_scroll
                            .stop(
                                other_button("certificate-trust", "Trust the new certificate")
                                    .about((words::shown(server), new.0)),
                                cx,
                            )
                            .text_color(rgb(RED))
                            .border_color(rgb(RED))
                            .on_click({
                                // What was shown, and not what comes in at this moment.
                                let new = *new;
                                cx.listener(move |this, _, _, cx| {
                                    this.send(Intent::TrustCertificate(new), cx);
                                })
                            }),
                    ),
            )
    }

    pub(super) fn ended_page(&self, offline: &Offline, low: bool, cx: &mut Context<Self>) -> Part {
        page("ended", "Disconnected", low)
            .child(self.message(
                "ended-reason",
                offline.title().to_owned(),
                offline.detail(),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        self.page_scroll
                            .stop_with(main_button("ended-retry", "Connect again"), &self.first)
                            .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Retry, cx))),
                    )
                    .child(
                        self.page_scroll
                            .stop(other_button("ended-change", "Another server or name"), cx)
                            .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Change, cx))),
                    ),
            )
    }

    /// Something went wrong. Screen readers say it at once.
    fn message(&self, id: &'static str, title: String, detail: Option<String>, cx: &App) -> Part {
        let name = match &detail {
            Some(detail) => format!("{title}. {}", words::start(detail, SHORT)),
            None => title.clone(),
        };
        part(id, Role::Alert, name)
            .flex_none()
            .p(px(12.))
            .rounded(px(8.))
            .bg(rgb(RED_SOFT))
            .text_size(px(16.))
            .line_height(px(24.))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(RED))
                    .child(title),
            )
            .children(detail.map(|detail| {
                let page = Some(&self.page_scroll);
                let id = format!("{id}-text");
                self.texts.show(id, &detail, HIGHEST, page, cx)
            }))
    }
}

/// Two lines, with every group at the same place in each fingerprint.
fn lines(fingerprint: &str) -> Vec<Div> {
    let groups: Vec<_> = fingerprint.split(' ').collect();
    let group = |text: &&str| div().w(px(56.)).child((*text).to_owned());
    groups
        .chunks(8)
        .map(|line| {
            div()
                .flex()
                .text_size(px(16.))
                .line_height(px(24.))
                .children(line.iter().map(group))
        })
        .collect()
}

/// A column in the middle.
pub fn page(id: &'static str, name: &'static str, low: bool) -> Part {
    part(id, Role::Group, name)
        .w_full()
        .max_w(px(WIDTH + 64.))
        .mx_auto()
        .px(px(32.))
        .py(px(if low { 20. } else { 48. }))
        .flex()
        .flex_col()
        .gap(px(if low { 12. } else { 16. }))
}

pub fn heading(id: &'static str, text: &'static str) -> Part {
    part(id, Role::Heading, text)
        .aria_level(1)
        .flex_none()
        .text_size(px(18.))
        .line_height(px(28.))
        .font_weight(FontWeight::BOLD)
        .child(text)
}

/// What most people want to do on this page.
fn main_button(id: &'static str, name: &'static str) -> Part {
    button(id, name, FOCUS, BACKGROUND, COBALT_LIGHT)
        .border_color(rgb(COBALT))
        .bg(rgb(COBALT))
        .text_color(rgb(PALE))
        .child(name)
}

pub fn other_button(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Part {
    let name = name.into();
    button(id, name.clone(), FOCUS, BACKGROUND, HOVER)
        .border_color(rgb(INK_SOFT))
        .text_color(rgb(INK))
        .child(name)
}

/// One line of a list to choose from. The page makes it a stop for Tab.
pub fn choice(id: impl Into<SharedString>, role: Role, name: impl Into<SharedString>) -> Part {
    part(id, role, name)
        .flex_none()
        .min_h(px(40.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(LINE))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(HOVER)))
        .focus_visible(|style| ring(style, FOCUS, BACKGROUND))
}
