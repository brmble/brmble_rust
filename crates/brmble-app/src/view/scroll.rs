//! GPUI scrolls with the mouse. It draws no bar, and does not follow the keyboard.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    App, Bounds, Div, FocusHandle, Pixels, ScrollHandle, SharedString, Window, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};

use super::look::INK_SOFT;
use super::part::Part;

/// The page and the parts of it that Tab reaches.
#[derive(Default)]
pub struct PageScroll {
    handle: ScrollHandle,
    /// Tab went somewhere. Only then the page moves by itself, so that the mouse can scroll away.
    follow: Rc<Cell<bool>>,
    stops: RefCell<BTreeMap<SharedString, FocusHandle>>,
}

impl PageScroll {
    /// Another page: it starts at the top.
    pub fn reset(&self) {
        self.handle.set_offset(point(px(0.), px(0.)));
        self.stops.borrow_mut().clear();
    }

    pub fn follow(&self) {
        self.follow.set(true);
    }

    pub fn around(&self, page: Part) -> Div {
        scrolls(
            &self.handle,
            div()
                .id("page")
                .track_scroll(&self.handle)
                .size_full()
                .overflow_y_scroll()
                .child(page),
        )
    }

    /// Makes a stop for Tab of a part that has no handle of its own.
    pub fn stop(&self, part: Part, cx: &App) -> Part {
        let handle = self
            .stops
            .borrow_mut()
            .entry(part.own_id())
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone();
        self.stop_with(part, &handle)
    }

    pub fn stop_with(&self, part: Part, handle: &FocusHandle) -> Part {
        part.track_focus(handle).child(self.eye(handle))
    }

    /// Goes into a part, and brings it into view when Tab gets there.
    pub fn eye(&self, focus: &FocusHandle) -> impl IntoElement {
        let (page, follow, focus) = (self.handle.clone(), self.follow.clone(), focus.clone());
        let look = move |part: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            if !focus.is_focused(window) || !follow.take() {
                return;
            }
            // Room for the ring, and a bit of what comes next.
            let room = px(24.);
            let (seen, mut offset) = (page.bounds(), page.offset());
            if part.bottom() + room > seen.bottom() {
                offset.y -= part.bottom() + room - seen.bottom();
            } else if part.top() - room < seen.top() {
                offset.y += seen.top() - (part.top() - room);
            } else {
                return;
            }
            // GPUI keeps it between the ends. This frame has its places already, so draw another.
            page.set_offset(offset);
            window.defer(cx, |window, _| window.refresh());
        };
        canvas(look, |_, (), _, _| ()).absolute().inset_0()
    }
}

/// Something that scrolls, with a bar.
pub fn scrolls(handle: &ScrollHandle, contents: impl IntoElement) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(contents)
        .child(position(handle.clone()))
}

/// A thin bar that shows which part is visible. It comes behind the list, because only then the
/// numbers belong to this frame.
fn position(scroll: ScrollHandle) -> impl IntoElement {
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let hidden = scroll.max_offset().y;
        if hidden < px(1.) {
            return;
        }
        let all = bounds.size.height + hidden;
        let length = (bounds.size.height * (bounds.size.height / all)).max(px(24.));
        let top = (bounds.size.height - length) * (-scroll.offset().y / hidden).clamp(0., 1.);
        let place = bounds.origin + point(bounds.size.width - px(6.), top);
        let bar = Bounds::new(place, size(px(4.), length));
        window.paint_quad(fill(bar, rgb(INK_SOFT)).corner_radii(px(2.)));
    };
    canvas(|_, _, _| (), paint).absolute().inset_0()
}
