//! GPUI scrolls with the mouse. It draws no bar, and does not follow the keyboard.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, FocusHandle, KeyDownEvent, Pixels, Role, ScrollHandle,
    SharedString, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use super::look::{BACKGROUND, FOCUS, INK_SOFT};
use super::part::{Part, part, ring};

/// What we say ourselves is shorter than this. A screen reader says this much of a message without
/// being asked.
pub const SHORT: usize = 160;

/// A page or a list, and the parts of it that Tab reaches.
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

    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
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

/// Texts that somebody else wrote, so that they can be long. Each one takes a few lines and leaves the
/// rest of the window alone. The mouse wheel shows more of it, and so do Tab and then the arrow keys.
#[derive(Default)]
pub struct Texts(RefCell<BTreeMap<SharedString, LongText>>);

struct LongText {
    text: String,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Texts {
    /// `page` is the page that it is on, if that scrolls as well.
    pub fn show(
        &self,
        id: String,
        text: &str,
        highest: Pixels,
        page: Option<&PageScroll>,
        cx: &App,
    ) -> Div {
        let id = SharedString::from(id);
        let mut texts = self.0.borrow_mut();
        let known = texts.entry(id.clone()).or_insert_with(|| LongText {
            text: String::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        });
        if known.text != text {
            text.clone_into(&mut known.text);
            known.scroll.set_offset(point(px(0.), px(0.)));
        }
        let (text, scroll) = (SharedString::from(text.to_owned()), &known.scroll);
        let contents = if text.chars().nth(SHORT).is_none() {
            low(div().id(id), text, highest, scroll)
        } else {
            let reader = part(id, Role::Document, text.clone())
                .track_focus(&known.focus)
                .focus_visible(|style| ring(style, FOCUS, BACKGROUND))
                .on_key_down(read_with_keys(scroll.clone()));
            low(reader, text, highest, scroll)
        };
        div()
            .relative()
            .min_w_0()
            .child(contents)
            .child(position(of(scroll)))
            .children(page.map(|page| page.eye(&known.focus)))
    }

    /// Whether the end of a text is visible.
    #[cfg(test)]
    pub fn is_at_the_end(&self, id: &str) -> bool {
        let scroll = &self.0.borrow()[id].scroll;
        scroll.max_offset().y + scroll.offset().y < px(1.)
    }
}

fn low<E>(element: E, text: SharedString, highest: Pixels, scroll: &ScrollHandle) -> AnyElement
where
    E: StatefulInteractiveElement + Styled + ParentElement + IntoElement,
{
    element
        .track_scroll(scroll)
        .overflow_y_scroll()
        .max_h(highest)
        .pr(px(8.))
        .child(text)
        .into_any_element()
}

fn read_with_keys(scroll: ScrollHandle) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) {
    move |event, window, cx| {
        let (place, end) = (scroll.offset().y, -scroll.max_offset().y);
        let (line, page) = (window.line_height(), scroll.bounds().size.height);
        let place = match event.keystroke.key.as_str() {
            "up" => place + line,
            "down" => place - line,
            "pageup" => place + page,
            "pagedown" => place - page,
            "home" => px(0.),
            "end" => end,
            _ => return,
        };
        scroll.set_offset(point(px(0.), place.max(end).min(px(0.))));
        cx.stop_propagation();
        window.refresh();
    }
}

/// Something that scrolls, with a bar.
pub fn scrolls(handle: &ScrollHandle, contents: impl IntoElement) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(contents)
        .child(position(of(handle)))
}

fn of(scroll: &ScrollHandle) -> impl Fn() -> (Pixels, Pixels) + 'static {
    let scroll = scroll.clone();
    move || (scroll.max_offset().y, scroll.offset().y)
}

/// A thin bar that shows which part is visible. It comes behind the list, because only then the
/// numbers belong to this frame.
///
/// `place` tells how much does not fit, and how far it is moved, which is never above zero.
pub fn position(place: impl Fn() -> (Pixels, Pixels) + 'static) -> impl IntoElement {
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let (hidden, offset) = place();
        if hidden < px(1.) {
            return;
        }
        let all = bounds.size.height + hidden;
        let length = (bounds.size.height * (bounds.size.height / all)).max(px(24.));
        let top = (bounds.size.height - length) * (-offset / hidden).clamp(0., 1.);
        let place = bounds.origin + point(bounds.size.width - px(6.), top);
        let bar = Bounds::new(place, size(px(4.), length));
        window.paint_quad(fill(bar, rgb(INK_SOFT)).corner_radii(px(2.)));
    };
    canvas(|_, _, _| (), paint).absolute().inset_0()
}
