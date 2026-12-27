//! The top of the window, which is ours instead of the one of Windows.

use gpui::{
    AccessibleAction, Div, FontWeight, Role, Window, WindowControlArea, div, prelude::*, px, rgb,
};

use super::look::{HOVER, INK, INK_SOFT, LINE, PALE, RED, SIDE, picture};
use super::part::{Part, part};

pub fn frame(low: bool) -> Div {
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
