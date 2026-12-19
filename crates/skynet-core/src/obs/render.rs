//! Pure rendering of a [`UiTree`] into the observation text the model sees
//! (`docs/03-ACTION-IR.md` §5).
//!
//! Output is stable for a given tree and options so prompt caching and diffs work.
//! Pruning happens here as well as in the snapshot: offscreen subtrees, meaningless
//! disabled leaves and unnamed single-child `pane`/`group` containers are hidden or
//! collapsed, values are capped at 200 chars and password values never render.

use std::fmt::Write as _;

use crate::ir::{ElRef, ObsId, Rect};
use crate::mode::Mode;
use crate::obs::{FrameGeometry, Pattern, UiNode, UiTree};

/// Maximum number of characters of an element value shown in the observation.
const MAX_VALUE_CHARS: usize = 200;

/// Available actions in canonical display order.
const PATTERN_ORDER: [Pattern; 7] = [
    Pattern::Invoke,
    Pattern::Set,
    Pattern::Toggle,
    Pattern::Expand,
    Pattern::Select,
    Pattern::Scroll,
    Pattern::Focus,
];

/// A visible element's box in frame pixels, used for Set-of-Marks images
/// (`docs/01-PRD.md` FR-14, `docs/03-ACTION-IR.md` §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMark {
    /// Element reference (`eN`) drawn next to the box.
    pub el: ElRef,
    /// Bounding box in frame pixels.
    pub rect: Rect,
}

/// Options for [`render_observation`].
#[derive(Debug, Clone, PartialEq)]
pub struct RenderOptions {
    /// Observation id shown in the header.
    pub obs_id: ObsId,
    /// Session time in seconds shown as `t=12.40s`.
    pub elapsed_secs: f64,
    /// Execution mode shown in the header.
    pub mode: Mode,
    /// Target label (process name); defaults to `tree.process_name` when empty/absent.
    pub target: Option<String>,
    /// Attached frame geometry; when `None` the observation says `no frame` and boxes are omitted.
    pub frame: Option<FrameGeometry>,
    /// Notes from the previous action, joined with `, `.
    pub notes: Vec<String>,
    /// Errors reported back to the planner, joined with `; `.
    pub errors: Vec<String>,
    /// User request/transcript line, if any.
    pub user: Option<String>,
    /// Maximum number of element lines (default 400).
    pub max_elements: usize,
    /// Maximum rendered tree depth (default 12).
    pub max_depth: u16,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            obs_id: ObsId(0),
            elapsed_secs: 0.0,
            mode: Mode::Background,
            target: None,
            frame: None,
            notes: Vec::new(),
            errors: Vec::new(),
            user: None,
            max_elements: 400,
            max_depth: 12,
        }
    }
}

impl RenderOptions {
    /// Creates options for an observation in `mode` at `obs_id`.
    #[must_use]
    pub fn new(obs_id: ObsId, mode: Mode) -> Self {
        Self {
            obs_id,
            mode,
            ..Self::default()
        }
    }
}

/// Element lines (with indentation) in render order, keyed by element; `None` when the
/// rendering is truncated (`… N more`), because a diff could not be complete then.
fn element_lines(tree: &UiTree, opts: &RenderOptions) -> Option<Vec<(ElRef, String)>> {
    let visible = build_visible(tree);
    let mut plan = Vec::new();
    plan_children(&visible, 0, None, opts, &mut plan);
    let mut lines = Vec::new();
    for line in &plan {
        match line {
            PlanLine::Elem { vis, depth, .. } => {
                if lines.len() >= opts.max_elements {
                    return None;
                }
                let indent = " ".repeat(usize::from(*depth));
                lines.push((
                    vis.node.el,
                    format!("{indent}{}", node_line(vis.node, opts)),
                ));
            }
            PlanLine::More { .. } => return None,
        }
    }
    Some(lines)
}

/// Renders only what changed since `previous` (`docs/03-ACTION-IR.md` §5, diff mode):
/// `+ <line>` added, `~ <line>` changed, `- eN` removed, with the usual header and footers.
///
/// Returns `None` when a full observation is the better choice: another window, a
/// truncated rendering, or more changed lines than half of the current ones.
#[must_use]
pub fn render_observation_diff(
    previous: &UiTree,
    tree: &UiTree,
    opts: &RenderOptions,
) -> Option<String> {
    if previous.hwnd != tree.hwnd {
        return None;
    }
    let before = element_lines(previous, opts)?;
    let after = element_lines(tree, opts)?;
    let before_map: std::collections::HashMap<ElRef, &str> = before
        .iter()
        .map(|(el, line)| (*el, line.as_str()))
        .collect();
    let after_set: std::collections::HashSet<ElRef> = after.iter().map(|(el, _)| *el).collect();
    let mut changes = Vec::new();
    for (el, line) in &after {
        match before_map.get(el) {
            None => changes.push(format!("+ {line}")),
            Some(old) if *old != line.as_str() => changes.push(format!("~ {line}")),
            Some(_) => {}
        }
    }
    for (el, _) in &before {
        if !after_set.contains(el) {
            changes.push(format!("- {el}"));
        }
    }
    if changes.len() * 2 > after.len().max(8) {
        return None;
    }
    let mut out = String::new();
    render_header(&mut out, tree, opts);
    render_screen(&mut out, opts);
    if changes.is_empty() {
        out.push_str("\nno element changes since the previous observation");
    } else {
        out.push_str("\nchanges since the previous observation:");
        for change in &changes {
            let _ = write!(out, "\n{change}");
        }
    }
    if !opts.notes.is_empty() {
        let _ = write!(out, "\nnotes: {}", opts.notes.join(", "));
    }
    if !opts.errors.is_empty() {
        let _ = write!(out, "\nerrors: {}", opts.errors.join("; "));
    }
    if let Some(user) = &opts.user {
        let _ = write!(out, "\nuser: \"{}\"", escape(user));
    }
    Some(out)
}

/// Element boxes to draw on a Set-of-Marks frame (`docs/03-ACTION-IR.md` §5).
///
/// Uses the same pruning, depth limit and element cap as the observation text, so a mark
/// is drawn for every rendered element with bounds and none for hidden or truncated ones.
/// Boxes are in frame pixels; an empty result means there is no frame or nothing to mark.
#[must_use]
pub fn frame_marks(tree: &UiTree, opts: &RenderOptions) -> Vec<FrameMark> {
    let Some(frame) = &opts.frame else {
        return Vec::new();
    };
    let visible = build_visible(tree);
    let mut plan = Vec::new();
    plan_children(&visible, 0, None, opts, &mut plan);
    let mut marks = Vec::new();
    let mut rendered_elements = 0usize;
    for line in &plan {
        let PlanLine::Elem { vis, .. } = line else {
            continue;
        };
        if rendered_elements >= opts.max_elements {
            break;
        }
        rendered_elements += 1;
        let Some(bounds) = vis.node.bounds else {
            continue;
        };
        let rect = to_frame_rect(frame, bounds);
        if rect.w > 0 && rect.h > 0 {
            marks.push(FrameMark {
                el: vis.node.el,
                rect,
            });
        }
    }
    marks
}

/// Renders `tree` as compact observation text (`docs/03-ACTION-IR.md` §5).
///
/// The returned string has no trailing newline.
#[must_use]
pub fn render_observation(tree: &UiTree, opts: &RenderOptions) -> String {
    let visible = build_visible(tree);
    let mut plan = Vec::new();
    plan_children(&visible, 0, None, opts, &mut plan);

    let mut out = String::new();
    render_header(&mut out, tree, opts);
    render_screen(&mut out, opts);

    let total_elements = plan
        .iter()
        .filter(|line| matches!(line, PlanLine::Elem { .. }))
        .count();
    let mut rendered_elements = 0usize;

    for line in &plan {
        match line {
            PlanLine::Elem { vis, depth, parent } => {
                if rendered_elements >= opts.max_elements {
                    let remaining = total_elements - rendered_elements;
                    let indent = " ".repeat(usize::from(*depth));
                    let _ = write!(out, "\n{indent}… {remaining} more");
                    if let Some(parent) = parent {
                        let _ = write!(out, " under {parent}");
                    }
                    break;
                }
                let indent = " ".repeat(usize::from(*depth));
                let _ = write!(out, "\n{indent}{}", node_line(vis.node, opts));
                rendered_elements += 1;
            }
            PlanLine::More {
                indent,
                count,
                under,
            } => {
                let spaces = " ".repeat(usize::from(*indent));
                let _ = write!(out, "\n{spaces}… {count} more under {under}");
            }
        }
    }

    if !opts.notes.is_empty() {
        let _ = write!(out, "\nnotes: {}", opts.notes.join(", "));
    }
    if !opts.errors.is_empty() {
        let _ = write!(out, "\nerrors: {}", opts.errors.join("; "));
    }
    if let Some(user) = &opts.user {
        let _ = write!(out, "\nuser: \"{}\"", escape(user));
    }
    out
}

fn render_header(out: &mut String, tree: &UiTree, opts: &RenderOptions) {
    let target = opts
        .target
        .as_deref()
        .filter(|target| !target.is_empty())
        .unwrap_or(&tree.process_name);
    let _ = write!(
        out,
        "[obs {} t={:.2}s] mode={} target=\"{}\" window=\"{}\"",
        opts.obs_id,
        opts.elapsed_secs,
        opts.mode,
        escape(target),
        escape(&tree.window_title)
    );
    let focus = tree
        .focus
        .and_then(|index| tree.nodes.get(index))
        .map(|node| node.el)
        .or_else(|| {
            tree.nodes
                .iter()
                .find(|node| node.focused)
                .map(|node| node.el)
        });
    if let Some(focus) = focus {
        let _ = write!(out, " focus={focus}");
    }
}

fn render_screen(out: &mut String, opts: &RenderOptions) {
    match &opts.frame {
        Some(frame) => {
            let _ = write!(
                out,
                "\nscreen {}x{} (frame attached)",
                frame.width, frame.height
            );
        }
        None => out.push_str("\nno frame"),
    }
}

fn node_line(node: &UiNode, opts: &RenderOptions) -> String {
    let mut line = format!("{} {}", node.el, node.control_type);
    if node.name.is_empty() {
        line.push_str(" \"\"");
    } else {
        let _ = write!(line, " \"{}\"", escape(&node.name));
    }
    if node.is_password {
        line.push_str(" value=<hidden>");
    } else if let Some(value) = &node.value {
        let _ = write!(
            line,
            " value=\"{}\"",
            escape(&truncate_chars(value, MAX_VALUE_CHARS))
        );
    }
    if !node.patterns.is_empty() {
        line.push_str(" [");
        let mut first = true;
        for pattern in PATTERN_ORDER {
            if node.patterns.contains(&pattern) {
                if !first {
                    line.push(',');
                }
                first = false;
                line.push_str(pattern.as_str());
            }
        }
        line.push(']');
    }
    if let (Some(frame), Some(bounds)) = (&opts.frame, node.bounds) {
        let rect = to_frame_rect(frame, bounds);
        let _ = write!(line, " @ {},{},{},{}", rect.x, rect.y, rect.w, rect.h);
    }
    line
}

/// Maps a physical-screen-pixel rectangle into frame pixels.
#[allow(clippy::cast_possible_truncation)]
// Rounded frame coordinates fit comfortably in i32 for any real screen size.
fn to_frame_rect(frame: &FrameGeometry, bounds: Rect) -> Rect {
    let scale_x = if frame.scale_x > 0.0 {
        f64::from(frame.scale_x)
    } else {
        1.0
    };
    let scale_y = if frame.scale_y > 0.0 {
        f64::from(frame.scale_y)
    } else {
        1.0
    };
    let x = (f64::from(bounds.x - frame.origin_x) / scale_x).round() as i32;
    let y = (f64::from(bounds.y - frame.origin_y) / scale_y).round() as i32;
    let w = (f64::from(bounds.w) / scale_x).round() as i32;
    let h = (f64::from(bounds.h) / scale_y).round() as i32;
    Rect::new(x, y, w.max(0), h.max(0))
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// A visible node after pruning/collapsing, with its visible children.
struct VisNode<'a> {
    node: &'a UiNode,
    children: Vec<VisNode<'a>>,
}

enum PlanLine<'a> {
    Elem {
        vis: &'a VisNode<'a>,
        depth: u16,
        parent: Option<ElRef>,
    },
    More {
        indent: u16,
        count: usize,
        under: ElRef,
    },
}

struct ArenaNode {
    index: usize,
    depth: u16,
    children: Vec<usize>,
}

fn prune<'a>(arena: &[ArenaNode], id: usize, nodes: &'a [UiNode], out: &mut Vec<VisNode<'a>>) {
    let arena_node = &arena[id];
    let node = &nodes[arena_node.index];
    if node.offscreen {
        return;
    }
    let mut children = Vec::new();
    for &child in &arena_node.children {
        prune(arena, child, nodes, &mut children);
    }
    let unnamed_container =
        node.name.is_empty() && matches!(node.control_type.as_str(), "pane" | "group");
    if unnamed_container {
        if children.len() <= 1 {
            // Collapse single-child decorative containers (and drop empty ones).
            out.extend(children);
        } else {
            out.push(VisNode { node, children });
        }
        return;
    }
    let meaningless_disabled =
        !node.enabled && node.name.is_empty() && node.value.is_none() && node.patterns.is_empty();
    if meaningless_disabled {
        out.extend(children);
        return;
    }
    out.push(VisNode { node, children });
}

fn build_visible(tree: &UiTree) -> Vec<VisNode<'_>> {
    // Reconstruct the hierarchy from pre-order nodes + depth values.
    let mut arena: Vec<ArenaNode> = Vec::with_capacity(tree.nodes.len());
    let mut roots: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for (index, node) in tree.nodes.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if arena[top].depth >= node.depth {
                stack.pop();
            } else {
                break;
            }
        }
        let id = arena.len();
        arena.push(ArenaNode {
            index,
            depth: node.depth,
            children: Vec::new(),
        });
        if let Some(&parent) = stack.last() {
            arena[parent].children.push(id);
        } else {
            roots.push(id);
        }
        stack.push(id);
    }

    let mut visible = Vec::new();
    for &root in &roots {
        prune(&arena, root, &tree.nodes, &mut visible);
    }
    visible
}

fn subtree_size(vis: &VisNode<'_>) -> usize {
    1 + vis.children.iter().map(subtree_size).sum::<usize>()
}

fn plan_children<'a>(
    children: &'a [VisNode<'a>],
    depth: u16,
    parent: Option<ElRef>,
    opts: &RenderOptions,
    plan: &mut Vec<PlanLine<'a>>,
) {
    for vis in children {
        plan.push(PlanLine::Elem { vis, depth, parent });
        if !vis.children.is_empty() {
            if depth >= opts.max_depth {
                plan.push(PlanLine::More {
                    indent: depth.saturating_add(1),
                    count: subtree_size(vis) - 1,
                    under: vis.node.el,
                });
            } else {
                plan_children(
                    &vis.children,
                    depth.saturating_add(1),
                    Some(vis.node.el),
                    opts,
                    plan,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_handles_quotes_and_control_chars() {
        assert_eq!(escape("a\"b\\c\nd\te\rf"), "a\\\"b\\\\c\\nd\\te\\rf");
    }

    #[test]
    fn truncate_respects_char_boundaries_and_marks_overflow() {
        assert_eq!(truncate_chars("abc", 3), "abc");
        assert_eq!(truncate_chars("abcd", 3), "abc…");
        assert_eq!(truncate_chars("ğüşiöç", 4), "ğüşi…");
        assert_eq!(truncate_chars("", 5), "");
    }
}
