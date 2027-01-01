//! Puts a panel beside what it belongs to, over everything else and inside
//! the window. A panel that does not fit on its side goes to the other one.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, Position, Size, Style, Window, point,
    px, relative, size,
};

/// How close a panel may come to the window's edge.
pub const MARGIN: Pixels = px(8.);
/// Between a button and what opened from it.
const GAP: Pixels = px(4.);

/// What is drawn late is drawn in this order, wherever it is from: a panel
/// that opens in a side panel (2), a dialog (4) or a message (5) has to come
/// after them, or it is under them.
const PRIORITY: usize = 10;

/// Which side of its parent a panel opens on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    /// Under it, the left edges in line (`end`: the right edges).
    Below { end: bool },
    /// Over it.
    Above { end: bool },
    /// To its right, as a submenu.
    Beside,
    /// Not at the parent but at the pointer.
    At(Point<Pixels>),
}

/// The panel's top left corner.
fn corner(
    side: Side,
    parent: Bounds<Pixels>,
    panel: Size<Pixels>,
    window: Size<Pixels>,
) -> Point<Pixels> {
    let (right, bottom) = (window.width - MARGIN, window.height - MARGIN);
    let below = parent.bottom() + GAP;
    let above = parent.top() - GAP - panel.height;
    let fits_below = below + panel.height <= bottom;
    let fits_above = above >= MARGIN;
    let aligned = |end: bool| match end {
        true => parent.right() - panel.width,
        false => parent.left(),
    };
    let (x, y) = match side {
        Side::Below { end } if !fits_below && fits_above => (aligned(end), above),
        Side::Below { end } => (aligned(end), below),
        Side::Above { end } if !fits_above && fits_below => (aligned(end), below),
        Side::Above { end } => (aligned(end), above),
        Side::Beside => {
            let after = parent.right() + px(2.);
            let before = parent.left() - px(2.) - panel.width;
            let x = match after + panel.width > right && before >= MARGIN {
                true => before,
                false => after,
            };
            // (Its first row level with the one it opened from.)
            (x, parent.top() - px(5.))
        }
        Side::At(at) => {
            let fits = at.y + panel.height <= bottom || at.y - panel.height < MARGIN;
            (at.x, if fits { at.y } else { at.y - panel.height })
        }
    };
    point(
        x.min(right - panel.width).max(MARGIN),
        y.min(bottom - panel.height).max(MARGIN),
    )
}

/// `panel`, drawn on a side of the element this is a child of. It takes no
/// room there.
pub struct Placed {
    panel: AnyElement,
    side: Side,
    wide: bool,
    parent_at: Option<Rc<Cell<Bounds<Pixels>>>>,
    panel_at: Option<Rc<Cell<Bounds<Pixels>>>>,
}

impl Placed {
    pub fn new(side: Side, panel: impl IntoElement) -> Self {
        Self {
            panel: panel.into_any_element(),
            side,
            wide: false,
            parent_at: None,
            panel_at: None,
        }
    }

    /// The panel has its parent's width to fill, not only its own.
    pub fn parent_wide(mut self) -> Self {
        self.wide = true;
        self
    }

    /// Keep where the parent was drawn.
    pub fn parent_at(mut self, at: Rc<Cell<Bounds<Pixels>>>) -> Self {
        self.parent_at = Some(at);
        self
    }

    /// Keep where the panel was drawn.
    pub fn panel_at(mut self, at: Rc<Cell<Bounds<Pixels>>>) -> Self {
        self.panel_at = Some(at);
        self
    }
}

impl IntoElement for Placed {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Placed {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // Over the whole parent, so `prepaint` is told where that is.
        let mut style = Style {
            position: Position::Absolute,
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        parent: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut panel = std::mem::replace(&mut self.panel, gpui::Empty.into_any_element());
        let width = match self.wide {
            true => AvailableSpace::Definite(parent.size.width),
            false => AvailableSpace::MaxContent,
        };
        let free = size(width, AvailableSpace::MaxContent);
        let size = panel.layout_as_root(free, window, cx);
        let origin = corner(self.side, parent, size, window.viewport_size());
        if let Some(at) = &self.parent_at {
            at.set(parent);
        }
        if let Some(at) = &self.panel_at {
            at.set(Bounds { origin, size });
        }
        window.defer_draw(panel, origin, PRIORITY, None);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(side: Side, parent: (f32, f32), panel: (f32, f32)) -> (f32, f32) {
        // (The parent is 100 × 20, the window 800 × 600.)
        let parent = Bounds {
            origin: point(px(parent.0), px(parent.1)),
            size: size(px(100.), px(20.)),
        };
        let panel = size(px(panel.0), px(panel.1));
        let p = corner(side, parent, panel, size(px(800.), px(600.)));
        (p.x.into(), p.y.into())
    }

    #[test]
    fn it_opens_on_its_side() {
        let below = |end| Side::Below { end };
        assert_eq!(at(below(false), (50., 50.), (200., 100.)), (50., 74.));
        assert_eq!(at(below(true), (300., 50.), (200., 100.)), (200., 74.));
        let above = Side::Above { end: false };
        assert_eq!(at(above, (50., 300.), (200., 100.)), (50., 196.));
        assert_eq!(at(Side::Beside, (50., 50.), (200., 100.)), (152., 45.));
    }

    #[test]
    fn without_room_it_goes_to_the_other_side() {
        let below = Side::Below { end: false };
        assert_eq!(at(below, (50., 560.), (200., 100.)), (50., 456.));
        let above = Side::Above { end: false };
        assert_eq!(at(above, (50., 30.), (200., 100.)), (50., 54.));
        assert_eq!(at(Side::Beside, (600., 50.), (200., 100.)), (398., 45.));
        let pointer = Side::At(point(px(790.), px(590.)));
        assert_eq!(at(pointer, (0., 0.), (200., 100.)), (592., 490.));
    }

    #[test]
    fn it_never_leaves_the_window() {
        let below = Side::Below { end: false };
        assert_eq!(at(below, (750., 300.), (200., 584.)), (592., 8.));
        assert_eq!(at(below, (-40., 50.), (200., 100.)), (8., 74.));
    }
}
