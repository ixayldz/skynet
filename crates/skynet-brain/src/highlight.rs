//! Where on screen an action lands, for the overlay's target highlight
//! (`docs/09-UI.md` §1, `OverlayCmd::Target`).

use skynet_core::ir::{Action, Key, Point, Rect, Target};
use skynet_core::obs::{FrameGeometry, UiTree};
use skynet_core::traits::Ink;

/// Side of the box drawn around a pixel target, in physical screen pixels.
const POINT_BOX: i32 = 28;

/// The physical-screen rectangle an action affects, if it has one.
///
/// Element actions use the element's bounds; pixel actions a small box around the point
/// (mapped through the frame geometry); typing and Enter/Space the focused element.
#[must_use]
pub fn action_screen_rect(
    action: &Action,
    tree: &UiTree,
    geometry: Option<&FrameGeometry>,
) -> Option<Rect> {
    let el = match action {
        Action::Invoke { el }
        | Action::Set { el, .. }
        | Action::Focus { el }
        | Action::Toggle { el }
        | Action::Expand { el }
        | Action::Collapse { el }
        | Action::Select { el }
        | Action::ScrollEl { el, .. } => Some(*el),
        _ => None,
    };
    if let Some(el) = el {
        return tree
            .nodes
            .iter()
            .find(|node| node.el == el)
            .and_then(|node| node.bounds)
            .filter(|rect| rect.w > 0 && rect.h > 0);
    }
    let point = match action {
        Action::Click { at, .. } | Action::Move { at } => Some(*at),
        Action::Drag { from, .. } => Some(*from),
        Action::Draw { points, .. } => points.first().copied(),
        Action::Scroll { at, .. } => *at,
        Action::Type { .. } => return focused_bounds(tree),
        Action::Keys { chord } if matches!(chord.as_slice(), [Key::Enter | Key::Space]) => {
            return focused_bounds(tree);
        }
        _ => None,
    }?;
    let center = to_screen(point, geometry?);
    Some(Rect::new(
        center.x - POINT_BOX / 2,
        center.y - POINT_BOX / 2,
        POINT_BOX,
        POINT_BOX,
    ))
}

/// A model target (`eN`, frame point or frame rectangle) in physical screen pixels:
/// elements become their bounds, frame coordinates are mapped through the geometry.
#[must_use]
pub fn screen_target(
    target: &Target,
    tree: &UiTree,
    geometry: Option<&FrameGeometry>,
) -> Option<Target> {
    match target {
        Target::El(el) => tree
            .nodes
            .iter()
            .find(|node| node.el == *el)
            .and_then(|node| node.bounds)
            .filter(|rect| rect.w > 0 && rect.h > 0)
            .map(Target::Rect),
        Target::At(point) => Some(Target::At(to_screen(*point, geometry?))),
        Target::Rect(rect) => {
            let geometry = geometry?;
            let top_left = to_screen(Point::new(rect.x, rect.y), geometry);
            let bottom_right = to_screen(Point::new(rect.x + rect.w, rect.y + rect.h), geometry);
            Some(Target::Rect(Rect::new(
                top_left.x,
                top_left.y,
                bottom_right.x - top_left.x,
                bottom_right.y - top_left.y,
            )))
        }
    }
}

/// Guide ink with every target and point in physical screen pixels (`None` when a target
/// cannot be resolved, e.g. an unknown element or a pixel point without a frame).
#[must_use]
pub fn screen_ink(ink: Ink, tree: &UiTree, geometry: Option<&FrameGeometry>) -> Option<Ink> {
    Some(match ink {
        Ink::Point { target, label } => Ink::Point {
            target: screen_target(&target, tree, geometry)?,
            label,
        },
        Ink::Circle { target, radius } => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let scale = geometry.map_or(1.0, |g| g.scale_x.max(0.1));
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let radius = (radius as f32 * scale).round() as u32;
            Ink::Circle {
                target: screen_target(&target, tree, geometry)?,
                radius,
            }
        }
        Ink::Arrow { from, to } => {
            let geometry = geometry?;
            Ink::Arrow {
                from: to_screen(from, geometry),
                to: to_screen(to, geometry),
            }
        }
        Ink::Highlight { target } => Ink::Highlight {
            target: screen_target(&target, tree, geometry)?,
        },
    })
}

/// Center of the window's root element, where the companion starts.
#[must_use]
pub fn window_center(tree: &UiTree) -> Option<Point> {
    tree.nodes
        .first()
        .and_then(|node| node.bounds)
        .filter(|rect| rect.w > 0 && rect.h > 0)
        .map(|rect| rect.center())
}

fn focused_bounds(tree: &UiTree) -> Option<Rect> {
    let node = tree.nodes.get(tree.focus?)?;
    node.bounds.filter(|rect| rect.w > 0 && rect.h > 0)
}

fn to_screen(point: Point, geometry: &FrameGeometry) -> Point {
    let x = f64::from(geometry.origin_x) + f64::from(point.x) * f64::from(geometry.scale_x);
    let y = f64::from(geometry.origin_y) + f64::from(point.y) * f64::from(geometry.scale_y);
    // Saturating float-to-int casts; screen coordinates fit in i32.
    #[allow(clippy::cast_possible_truncation)]
    Point::new(x.round() as i32, y.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skynet_core::ir::{ElRef, MouseButton};
    use skynet_core::obs::UiNode;

    fn el(n: u32) -> ElRef {
        ElRef::new(n).unwrap()
    }

    fn tree() -> UiTree {
        let mut button = UiNode::new(el(3), "Button", "Send");
        button.bounds = Some(Rect::new(100, 200, 80, 30));
        let mut edit = UiNode::new(el(4), "Edit", "Search");
        edit.bounds = Some(Rect::new(10, 20, 300, 24));
        UiTree {
            nodes: vec![button, edit],
            focus: Some(1),
            ..UiTree::default()
        }
    }

    fn geometry() -> FrameGeometry {
        FrameGeometry {
            origin_x: 1000,
            origin_y: 0,
            scale_x: 2.0,
            scale_y: 2.0,
            width: 800,
            height: 600,
        }
    }

    #[test]
    fn element_actions_use_element_bounds() {
        let rect = action_screen_rect(&Action::Invoke { el: el(3) }, &tree(), None);
        assert_eq!(rect, Some(Rect::new(100, 200, 80, 30)));
        assert_eq!(
            action_screen_rect(&Action::Invoke { el: el(9) }, &tree(), None),
            None
        );
    }

    #[test]
    fn pixel_actions_map_through_the_frame_geometry() {
        let click = Action::Click {
            at: Point::new(10, 5),
            button: MouseButton::Left,
            count: 1,
        };
        let rect = action_screen_rect(&click, &tree(), Some(&geometry()));
        assert_eq!(rect, Some(Rect::new(1020 - 14, 10 - 14, 28, 28)));
        assert_eq!(action_screen_rect(&click, &tree(), None), None);
    }

    #[test]
    fn guide_ink_is_resolved_to_screen_pixels() {
        let el3 = Target::El(el(3));
        let ink = screen_ink(Ink::Highlight { target: el3 }, &tree(), None);
        assert_eq!(
            ink,
            Some(Ink::Highlight {
                target: Target::Rect(Rect::new(100, 200, 80, 30))
            })
        );
        let arrow = screen_ink(
            Ink::Arrow {
                from: Point::new(0, 0),
                to: Point::new(10, 5),
            },
            &tree(),
            Some(&geometry()),
        );
        assert_eq!(
            arrow,
            Some(Ink::Arrow {
                from: Point::new(1000, 0),
                to: Point::new(1020, 10)
            })
        );
        let circle = screen_ink(
            Ink::Circle {
                target: Target::Rect(Rect::new(10, 10, 20, 20)),
                radius: 15,
            },
            &tree(),
            Some(&geometry()),
        );
        assert_eq!(
            circle,
            Some(Ink::Circle {
                target: Target::Rect(Rect::new(1020, 20, 40, 40)),
                radius: 30
            })
        );
        assert_eq!(
            screen_ink(
                Ink::Highlight {
                    target: Target::El(el(42))
                },
                &tree(),
                None
            ),
            None
        );
        assert_eq!(
            screen_ink(
                Ink::Point {
                    target: Target::At(Point::new(1, 1)),
                    label: None
                },
                &tree(),
                None
            ),
            None,
            "a pixel target needs a frame"
        );
        assert_eq!(window_center(&tree()), Some(Point::new(140, 215)));
    }

    #[test]
    fn typing_and_enter_use_the_focused_element() {
        let typed = Action::Type {
            text: "kedi".to_owned(),
        };
        let focused = Some(Rect::new(10, 20, 300, 24));
        assert_eq!(action_screen_rect(&typed, &tree(), None), focused);
        let enter = Action::Keys {
            chord: vec![Key::Enter],
        };
        assert_eq!(action_screen_rect(&enter, &tree(), None), focused);
        let copy = Action::Keys {
            chord: vec![Key::Ctrl, Key::Char('c')],
        };
        assert_eq!(action_screen_rect(&copy, &tree(), None), None);
    }
}
