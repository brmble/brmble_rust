//! A text field of one line, because GPUI has none.
//!
//! Ported from `examples/input.rs` of GPUI 0.3.0, Copyright 2022 - 2025 Zed Industries, Inc., licensed
//! under Apache-2.0 (the licence of this repository). Changed: it scrolls, hides a password, keeps line
//! ends and control characters out, has a longest length, survives odd ranges of an input method, and
//! has a role, a name and a value for screen readers.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Role, ShapedLine,
    SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div,
    fill, point, prelude::*, px, relative, rgb, size,
};
use unicode_segmentation::UnicodeSegmentation as _;

use super::look::{BACKGROUND, COBALT, COBALT_SOFT, FOCUS, INK, INK_SOFT};
use super::part::part;

/// In bytes. Names of servers and of people are shorter.
const SHORT: usize = 256;

const CONTEXT: &str = "Field";

/// Stands for every character of a password.
const DOT: &str = "\u{2022}";

actions!(
    field,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectHome,
        SelectEnd,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy
    ]
);

pub fn keys() -> [KeyBinding; 14] {
    let context = Some(CONTEXT);
    [
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
        KeyBinding::new("ctrl-v", Paste, context),
    ]
}

pub struct Field {
    id: &'static str,
    /// While a field for sentences is empty, it also shows this.
    name: SharedString,
    /// Shows dots, and gives its text neither to the clipboard nor to a screen reader.
    secret: bool,
    /// In bytes.
    longest: usize,
    /// The end of a line becomes a space, so that words of a text stay apart.
    is_prose: bool,
    focus: FocusHandle,
    content: String,
    /// Bytes of `content`, always between two characters.
    selected: Range<usize>,
    /// The cursor is at the start of the selection.
    reversed: bool,
    /// What an input method is still composing.
    marked: Option<Range<usize>>,
    /// The text as it was drawn last, where that was, and how far it is scrolled to the left.
    drawn: Option<(ShapedLine, Bounds<Pixels>)>,
    scrolled: Pixels,
    selecting: bool,
}

impl Field {
    pub fn new(id: &'static str, name: &'static str, secret: bool, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            name: name.into(),
            secret,
            longest: SHORT,
            is_prose: false,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            content: String::new(),
            selected: 0..0,
            reversed: false,
            marked: None,
            drawn: None,
            scrolled: px(0.),
            selecting: false,
        }
    }

    /// For whole sentences.
    pub fn prose(mut self, longest: usize) -> Self {
        (self.longest, self.is_prose) = (longest, true);
        self
    }

    pub fn rename(&mut self, name: String, cx: &mut Context<Self>) {
        if *self.name != *name {
            self.name = name.into();
            cx.notify();
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Puts other text in the field, with the cursor behind it.
    pub fn set(&mut self, text: &str, cx: &mut Context<Self>) {
        self.content = String::new();
        self.selected = 0..0;
        self.marked = None;
        self.put(0..0, text);
        cx.notify();
    }

    /// Replaces a part, as far as the length allows, and returns the new part.
    fn put(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        let mut room = self.longest - (self.content.len() - range.len()).min(self.longest);
        let mut new = String::new();
        let text = text.replace("\r\n", "\n");
        let letters = text.chars().map(|letter| match letter {
            '\n' | '\t' if self.is_prose => ' ',
            letter => letter,
        });
        for letter in letters.filter(|letter| !letter.is_control()) {
            let Some(left) = room.checked_sub(letter.len_utf8()) else {
                break;
            };
            room = left;
            new.push(letter);
        }
        self.content.replace_range(range.clone(), &new);
        let end = range.start + new.len();
        self.selected = end..end;
        self.reversed = false;
        range.start..end
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.before(self.cursor())
        } else {
            self.selected.start
        };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() {
            self.after(self.cursor())
        } else {
            self.selected.end
        };
        self.move_to(to, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.before(self.cursor()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.after(self.cursor()), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.before(self.cursor()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.after(self.cursor()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.secret && !self.selected.is_empty() {
            let text = self.content[self.selected.clone()].to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.secret && !self.selected.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Without a place the cursor stays where it is.
        let Some(place) = self.at(event.position) else {
            return;
        };
        self.selecting = true;
        if event.modifiers.shift {
            self.select_to(place, window, cx);
        } else {
            self.move_to(place, window, cx);
        }
        if event.click_count == 2 {
            self.select_all(&SelectAll, window, cx);
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let (true, Some(place)) = (self.selecting, self.at(event.position)) {
            self.select_to(place, window, cx);
        }
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    /// The start of the letter that this place is in, or the end of the text.
    fn border(&self, offset: usize) -> usize {
        if offset >= self.content.len() {
            return self.content.len();
        }
        let starts = self.content.grapheme_indices(true).map(|(start, _)| start);
        starts
            .take_while(|start| *start <= offset)
            .last()
            .unwrap_or(0)
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = self.border(offset);
        self.selected = offset..offset;
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let offset = self.border(offset);
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn before(&self, offset: usize) -> usize {
        let mut starts = self
            .content
            .grapheme_indices(true)
            .rev()
            .map(|(start, _)| start);
        starts.find(|start| *start < offset).unwrap_or(0)
    }

    fn after(&self, offset: usize) -> usize {
        let mut starts = self.content.grapheme_indices(true).map(|(start, _)| start);
        starts
            .find(|start| *start > offset)
            .unwrap_or(self.content.len())
    }

    /// What is on the screen instead of the text.
    fn shown(&self) -> SharedString {
        if self.secret {
            DOT.repeat(self.content.chars().count()).into()
        } else {
            self.content.clone().into()
        }
    }

    /// From a place in the text to the same place on the screen.
    fn on_screen(&self, offset: usize) -> usize {
        if self.secret {
            self.content[..offset].chars().count() * DOT.len()
        } else {
            offset
        }
    }

    fn in_text(&self, offset: usize) -> usize {
        if !self.secret {
            return offset.min(self.content.len());
        }
        let mut starts = self.content.char_indices().map(|(start, _)| start);
        starts.nth(offset / DOT.len()).unwrap_or(self.content.len())
    }

    /// The place in the text under the mouse. `None` if what is on the screen is another text: it can
    /// have changed since the last picture.
    fn at(&self, position: Point<Pixels>) -> Option<usize> {
        let (line, bounds) = self.drawn.as_ref()?;
        if line.text != self.shown() {
            return None;
        }
        let place = line.closest_index_for_x(position.x - bounds.left() + self.scrolled);
        Some(self.border(self.in_text(place)))
    }

    fn bytes(&self, range: &Range<usize>) -> Range<usize> {
        let place = |offset: usize| {
            let mut units = 0;
            for (start, letter) in self.content.char_indices() {
                if units >= offset {
                    return start;
                }
                units += letter.len_utf16();
            }
            self.content.len()
        };
        let start = place(range.start);
        start..place(range.end).max(start)
    }

    fn units(&self, range: &Range<usize>) -> Range<usize> {
        let count = |offset: usize| self.content[..offset].encode_utf16().count();
        count(range.start)..count(range.end)
    }

    /// The part that new text replaces.
    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        let asked = range.map(|range| self.bytes(&range));
        asked
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone())
    }
}

/// What Windows asks for while somebody types, also with an input method. Its offsets count UTF-16.
impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.secret {
            return None;
        }
        let range = self.bytes(&range);
        *actual = Some(self.units(&range));
        Some(self.content[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.units(&self.selected),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.bytes(&range);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.units(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.put(self.target(range), text);
        self.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = self.put(self.target(range), text);
        if let Some(selected) = selected {
            // Counted from the start of the new text, and never beyond its end.
            let inside = self.units(&new);
            let place = |offset: usize| (inside.start + offset).min(inside.end);
            self.selected = self.bytes(&(place(selected.start)..place(selected.end)));
        }
        self.marked = (!new.is_empty()).then_some(new);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, _) = self.drawn.as_ref()?;
        if line.text != self.shown() {
            return None;
        }
        let range = self.bytes(&range);
        let x = |offset| bounds.left() + line.x_for_index(self.on_screen(offset)) - self.scrolled;
        Some(Bounds::from_corners(
            point(x(range.start), bounds.top()),
            point(x(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.at(point).map(|place| self.units(&(0..place)).end)
    }
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let role = if self.secret {
            Role::PasswordInput
        } else {
            Role::TextInput
        };
        let hint = (self.is_prose && self.content.is_empty()).then(|| self.name.clone());
        part(self.id, role, self.name.clone())
            .relative()
            .when(!self.secret, |field| field.aria_value(self.content.clone()))
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .h(px(44.))
            .w_full()
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(INK_SOFT))
            .bg(rgb(BACKGROUND))
            .text_size(px(16.))
            .line_height(px(24.))
            // In a field the cursor alone is easy to miss, so this also shows after a click.
            .focus(|style| style.border_2().border_color(rgb(FOCUS)))
            .children(hint.map(|hint| {
                // Beside the cursor. It takes no place from the text.
                div()
                    .absolute()
                    .left(px(16.))
                    .right(px(12.))
                    .truncate()
                    .text_color(rgb(INK_SOFT))
                    .child(hint)
            }))
            .child(Text { field: cx.entity() })
    }
}

/// Draws the text, the cursor and the selection, and takes what somebody types.
struct Text {
    field: Entity<Field>,
}

struct Prepared {
    line: ShapedLine,
    scrolled: Pixels,
    cursor: PaintQuad,
    selection: Option<PaintQuad>,
}

impl Element for Text {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepared {
        let field = self.field.read(cx);
        let shown = field.shown();
        let style = window.text_style();
        let run = |len, underline| TextRun {
            len,
            font: style.font(),
            color: rgb(INK).into(),
            background_color: None,
            underline,
            strikethrough: None,
        };
        // A line under what an input method still composes.
        let marked = field.marked.clone().unwrap_or(0..0);
        let (start, end) = (field.on_screen(marked.start), field.on_screen(marked.end));
        let underline = UnderlineStyle {
            color: Some(rgb(INK).into()),
            thickness: px(1.),
            wavy: false,
        };
        let runs: Vec<_> = [
            run(start, None),
            run(end - start, Some(underline)),
            run(shown.len() - end, None),
        ]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(shown, font_size, &runs, None);

        // Scrolls no further than needed to see the cursor, and leaves no gap at the end.
        let width = px(2.);
        let place = line.x_for_index(field.on_screen(field.cursor()));
        let room = bounds.size.width - width;
        let most = (line.width() - room).max(px(0.));
        let scrolled = field.scrolled.min(most).min(place).max(place - room);

        let x = |place: Pixels| bounds.left() + place - scrolled;
        let cursor = Bounds::new(
            point(x(place), bounds.top()),
            size(width, bounds.size.height),
        );
        let selection = (!field.selected.is_empty()).then(|| {
            let edge = |offset| line.x_for_index(field.on_screen(offset));
            let left = x(edge(field.selected.start)).max(bounds.left());
            let right = x(edge(field.selected.end)).min(bounds.right());
            let bounds =
                Bounds::from_corners(point(left, bounds.top()), point(right, bounds.bottom()));
            fill(bounds, rgb(COBALT_SOFT))
        });
        Prepared {
            line,
            scrolled,
            cursor: fill(cursor, rgb(COBALT)),
            selection,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        let input = ElementInputHandler::new(bounds, self.field.clone());
        window.handle_input(&focus, input, cx);
        if let Some(selection) = prepared.selection.take() {
            window.paint_quad(selection);
        }
        let origin = bounds.origin - point(prepared.scrolled, px(0.));
        let line = prepared.line.clone();
        let height = window.line_height();
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            // Only drawing can fail here, and then the next frame tries again.
            let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
        });
        if focus.is_focused(window) {
            window.paint_quad(prepared.cursor.clone());
        }
        let scrolled = prepared.scrolled;
        self.field.update(cx, |field, _| {
            field.drawn = Some((line, bounds));
            field.scrolled = scrolled;
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn a_click_does_not_trust_an_old_picture(cx: &mut TestAppContext) {
        let (field, cx) = cx.add_window_view(|_, cx| Field::new("field", "Field", false, cx));
        field.update(cx, |field, cx| field.set("abcdef", cx));
        cx.run_until_parked();
        let drawn = |field: &Field, _: &App| field.drawn.clone().unwrap();
        let (line, bounds) = field.read_with(cx, drawn);
        let click = MouseDownEvent {
            position: point(bounds.left() + line.x_for_index(3), bounds.center().y),
            click_count: 1,
            ..MouseDownEvent::default()
        };
        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.mouse_down(&click, window, cx);
                assert_eq!(field.selected, 3..3);
                field.selecting = false;

                // Three letters of two bytes each, and no picture of them yet.
                field.set("\u{e9}\u{e9}\u{e9}", cx);
                field.mouse_down(&click, window, cx);
                assert_eq!(field.selected, 6..6, "the cursor stays where it was");
                assert!(!field.selecting);
                field.replace_text_in_range(None, "x", window, cx);
                assert_eq!(field.text(), "\u{e9}\u{e9}\u{e9}x");
            });
        });
    }

    #[gpui::test]
    fn the_cursor_is_never_inside_a_letter(cx: &mut TestAppContext) {
        let (field, cx) = cx.add_window_view(|_, cx| Field::new("field", "Field", false, cx));
        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                // The first letter is an "e" and a sign on top of it: three bytes.
                field.set("e\u{301}\u{1f3a7}x", cx);
                for (offset, border) in [(0, 0), (1, 0), (2, 0), (3, 3), (5, 3), (7, 7), (99, 8)] {
                    field.move_to(offset, window, cx);
                    assert_eq!(field.selected, border..border, "{offset}");
                }
                field.move_to(7, window, cx);
                field.select_to(5, window, cx);
                field.replace_text_in_range(None, "", window, cx);
                assert_eq!(field.text(), "e\u{301}x");
            });
        });
    }
}
