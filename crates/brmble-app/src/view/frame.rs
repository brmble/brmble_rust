//! The top of the window, which is ours instead of the one of Windows.

use gpui::{
    AccessibleAction, Context, Div, FontWeight, Role, Toggled, Window, WindowControlArea, div,
    prelude::*, px, rgb,
};

use super::View;
use super::look::{BACKGROUND, FOCUS, HOVER, INK, INK_SOFT, LINE, PALE, RED, SIDE, picture};
use super::part::{Part, part};
use crate::model::Stage;

impl View {
    pub(super) fn frame(&self, low: bool, cx: &mut Context<Self>) -> Div {
        div()
            .h(px(if low { 44. } else { 48. }))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(SIDE))
            .border_b_1()
            .border_color(rgb(LINE))
            // The free part moves the window.
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .pl(px(16.))
                    .window_control_area(WindowControlArea::Drag)
                    .child(picture("logo", 36., INK))
                    .child(
                        part("window-title", Role::Label, "Brmble")
                            .text_size(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .child("Brmble"),
                    ),
            )
            .when(!matches!(self.model.stage, Stage::Refused(_)), |frame| {
                frame.child(self.settings_button(cx))
            })
            .child(
                button(
                    "window-minimize",
                    "Minimize",
                    WindowControlArea::Min,
                    |window| {
                        window.minimize_window();
                    },
                )
                .hover(|style| style.bg(rgb(HOVER)))
                .child(picture("window-minimize", 10., INK_SOFT)),
            )
            .child(
                button(
                    "window-maximize",
                    "Maximize",
                    WindowControlArea::Max,
                    |window| window.zoom_window(),
                )
                .hover(|style| style.bg(rgb(HOVER)))
                .child(picture("window-maximize", 10., INK_SOFT)),
            )
            .child(
                button(
                    "window-close",
                    "Close",
                    WindowControlArea::Close,
                    |window| window.remove_window(),
                )
                .group("close")
                .hover(|style| style.bg(rgb(RED)))
                .child(
                    picture("window-close", 10., INK_SOFT)
                        .group_hover("close", |style| style.text_color(rgb(PALE))),
                ),
            )
    }

    fn settings_button(&self, cx: &mut Context<Self>) -> Part {
        part("open-settings", Role::Button, "Settings")
            .track_focus(&self.open_settings)
            .aria_toggled(if self.settings {
                Toggled::True
            } else {
                Toggled::False
            })
            .w(px(44.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .border_2()
            .border_color(gpui::transparent_black())
            .when(self.settings, |button| button.bg(rgb(BACKGROUND)))
            .hover(|style| style.bg(rgb(HOVER)))
            // The title bar has no room around it for the usual ring.
            .focus_visible(|style| style.border_color(rgb(FOCUS)))
            .on_click(cx.listener(|this, _, window, cx| {
                this.show_settings(!this.settings, window, cx);
            }))
            .child(picture("settings", 16., INK_SOFT))
    }
}

/// Windows itself handles the mouse here, as in every window. The keyboard has Alt+F4 and Alt+Space,
/// so Tab skips these. `act` is only for screen readers.
fn button(
    id: &'static str,
    name: &'static str,
    area: WindowControlArea,
    act: fn(&mut Window),
) -> Part {
    part(id, Role::Button, name)
        .w(px(44.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .on_a11y_action(AccessibleAction::Click, move |_, window, _| act(window))
}
