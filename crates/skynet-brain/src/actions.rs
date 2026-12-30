//! Action metadata used by the state machine: loop-guard keys, pixel detection and the tree
//! hash (`docs/07-BRAIN.md` §4).

use std::hash::{Hash, Hasher};

use skynet_core::ir::{Action, ActionOutcome, Target, WaitCond};
use skynet_core::obs::{Pattern, UiTree};

pub(crate) fn is_pixel(action: &Action) -> bool {
    matches!(
        action,
        Action::Click { .. }
            | Action::Move { .. }
            | Action::Drag { .. }
            | Action::Draw { .. }
            | Action::Scroll { .. }
    )
}

pub(crate) fn outcome_text(outcome: &ActionOutcome) -> &str {
    match outcome {
        ActionOutcome::Ok => "ok",
        ActionOutcome::Stale => "stale",
        ActionOutcome::Refused(_) => "refused",
        ActionOutcome::Error(_) => "error",
        ActionOutcome::Simulated => "simulated",
    }
}

/// The element an element action targets.
pub(crate) fn element_of(action: &Action) -> Option<skynet_core::ir::ElRef> {
    match action {
        Action::Invoke { el }
        | Action::Set { el, .. }
        | Action::Focus { el }
        | Action::Toggle { el }
        | Action::Expand { el }
        | Action::Collapse { el }
        | Action::Select { el }
        | Action::ScrollEl { el, .. } => Some(*el),
        _ => None,
    }
}

pub(crate) fn target_key(action: &Action) -> String {
    match action {
        Action::Invoke { el }
        | Action::Set { el, .. }
        | Action::Focus { el }
        | Action::Toggle { el }
        | Action::Expand { el }
        | Action::Collapse { el }
        | Action::Select { el }
        | Action::ScrollEl { el, .. }
        | Action::Wait {
            cond: WaitCond::Gone(el),
            ..
        } => el.to_string(),
        Action::Click { at, .. } | Action::Move { at } | Action::Scroll { at: Some(at), .. } => {
            format!("{},{}", at.x, at.y)
        }
        Action::Drag { from, .. } => format!("{},{}", from.x, from.y),
        Action::Draw { points, .. } => points
            .first()
            .map(|p| format!("{},{}", p.x, p.y))
            .unwrap_or_default(),
        Action::Switch { window } => window.clone(),
        Action::Open { target } => target.clone(),
        Action::Point { target, .. }
        | Action::Circle { target, .. }
        | Action::Highlight { target } => target_text(target),
        _ => String::new(),
    }
}

fn target_text(target: &Target) -> String {
    match target {
        Target::El(el) => el.to_string(),
        Target::At(point) => format!("{},{}", point.x, point.y),
        Target::Rect(rect) => format!("{},{},{},{}", rect.x, rect.y, rect.w, rect.h),
    }
}

pub(crate) fn actionable_count(tree: &UiTree) -> usize {
    tree.nodes
        .iter()
        .filter(|node| {
            node.patterns.iter().any(|pattern| {
                matches!(
                    pattern,
                    Pattern::Invoke
                        | Pattern::Set
                        | Pattern::Toggle
                        | Pattern::Expand
                        | Pattern::Select
                        | Pattern::Scroll
                )
            })
        })
        .count()
}

pub(crate) fn tree_hash(tree: &UiTree) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tree.window_title.hash(&mut hasher);
    tree.process_name.hash(&mut hasher);
    for node in &tree.nodes {
        node.el.hash(&mut hasher);
        node.control_type.hash(&mut hasher);
        node.name.hash(&mut hasher);
        node.value.hash(&mut hasher);
        node.enabled.hash(&mut hasher);
        node.focused.hash(&mut hasher);
        node.offscreen.hash(&mut hasher);
        node.bounds.hash(&mut hasher);
        node.patterns.hash(&mut hasher);
    }
    hasher.finish()
}
