//! The only way to put something in the window that can be used or that has to be read.

use std::hash::{DefaultHasher, Hash, Hasher as _};

use gpui::{
    AnyElement, BoxShadow, Div, ElementId, FontWeight, InteractiveElement, Interactivity,
    IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    StyleRefinement, Styled, div, px, rgb,
};

/// An element with an id, a role and a name. The id is the same for GPUI, for the test driver and for
/// Windows (`AutomationId`), and never changes. Screen readers say the role and the name; GPUI shows
/// them no text that has neither.
pub struct Part {
    id: SharedString,
    #[cfg(feature = "driver")]
    name: SharedString,
    element: Stateful<Div>,
}

pub fn part(id: impl Into<SharedString>, role: Role, name: impl Into<SharedString>) -> Part {
    let (id, name) = (id.into(), name.into());
    let element = div()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .role(role)
        .aria_label(name.clone())
        .accessibility_id(id.clone());
    Part {
        id,
        #[cfg(feature = "driver")]
        name,
        element,
    }
}

impl Part {
    pub fn own_id(&self) -> SharedString {
        self.id.clone()
    }

    /// For a part that stays while what it is about can change. GPUI then takes it for another one, so
    /// a click that started before the change does nothing. For tests and Windows it keeps its id.
    pub fn about(mut self, what: impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        what.hash(&mut hasher);
        let id = ElementId::NamedInteger(self.id.clone(), hasher.finish());
        self.element.interactivity().element_id = Some(id);
        self
    }
}

impl IntoElement for Part {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        #[cfg(feature = "driver")]
        {
            use gpui_driver::DriverExt as _;
            self.element
                .driver_id(self.id)
                .driver_text(self.name)
                .into_any_element()
        }
        #[cfg(not(feature = "driver"))]
        self.element.into_any_element()
    }
}

impl Styled for Part {
    fn style(&mut self) -> &mut StyleRefinement {
        self.element.style()
    }
}

impl InteractiveElement for Part {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.element.interactivity()
    }
}

impl StatefulInteractiveElement for Part {}

impl ParentElement for Part {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.element.extend(elements);
    }
}

/// A button. The ring for the keyboard is `front`, with a gap in `back` around it.
pub fn button(
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    front: u32,
    back: u32,
    hover: u32,
) -> Part {
    part(id, Role::Button, name)
        .tab_index(0)
        .h(px(40.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(front))
        .font_weight(FontWeight::BOLD)
        .cursor_pointer()
        .hover(|style| style.bg(rgb(hover)))
        .focus_visible(|style| ring(style, front, back))
}

/// CSS has `outline` with an offset for this, GPUI has not.
pub fn ring(style: StyleRefinement, colour: u32, gap: u32) -> StyleRefinement {
    let around =
        |colour, width| BoxShadow::new(px(0.), px(0.), rgb(colour).into()).spread_radius(px(width));
    style.shadow(vec![around(colour, 4.), around(gap, 2.)])
}
