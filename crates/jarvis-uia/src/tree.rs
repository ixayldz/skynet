//! Pure tree pruning and flattening for snapshots (`docs/03-ACTION-IR.md` §5).
//!
//! Kept separate from COM extraction so the rules can be unit tested offline.

use jarvis_core::ir::ElRef;
use jarvis_core::obs::UiNode;
use windows::Win32::UI::Accessibility::IUIAutomationElement;

/// A node collected from UI Automation before pruning.
pub(crate) struct CollectedNode {
    pub(crate) node: UiNode,
    /// The live UIA element, kept for later element actions. `None` in offline tests.
    pub(crate) element: Option<IUIAutomationElement>,
    pub(crate) children: Vec<CollectedNode>,
}

/// True for unnamed `pane`/`group` containers that are purely structural.
pub(crate) fn is_collapsible_container(node: &UiNode) -> bool {
    node.name.is_empty() && matches!(node.control_type.as_str(), "pane" | "group")
}

/// True for disabled nodes with no name, value or patterns worth showing.
pub(crate) fn is_meaningless_disabled(node: &UiNode) -> bool {
    !node.enabled && node.name.is_empty() && node.value.is_none() && node.patterns.is_empty()
}

/// Applies the observation pruning rules bottom-up:
/// - offscreen nodes are dropped together with their subtrees;
/// - unnamed `pane`/`group` containers with at most one visible child are collapsed;
/// - meaningless disabled nodes are dropped but their children are kept.
pub(crate) fn prune(nodes: Vec<CollectedNode>) -> Vec<CollectedNode> {
    let mut kept = Vec::new();
    for mut node in nodes {
        if node.node.offscreen {
            continue;
        }
        node.children = prune(node.children);
        if is_collapsible_container(&node.node) {
            if node.children.len() <= 1 {
                kept.extend(node.children);
            } else {
                kept.push(node);
            }
            continue;
        }
        if is_meaningless_disabled(&node.node) {
            kept.extend(node.children);
            continue;
        }
        kept.push(node);
    }
    kept
}

/// Flattens pruned nodes into pre-order [`UiNode`]s with fresh sequential [`ElRef`]s and
/// corrected depths, stopping after `limit` nodes.
///
/// `elements[i]` is the live element of `nodes[i]` (`None` for offline test nodes), so the
/// two vectors always have the same length and stay aligned.
pub(crate) fn flatten(
    nodes: Vec<CollectedNode>,
    limit: usize,
) -> (Vec<UiNode>, Vec<Option<IUIAutomationElement>>) {
    let mut flat_nodes = Vec::new();
    let mut elements = Vec::new();
    flatten_into(nodes, 0, limit, &mut flat_nodes, &mut elements);
    (flat_nodes, elements)
}

fn flatten_into(
    nodes: Vec<CollectedNode>,
    depth: u16,
    limit: usize,
    flat_nodes: &mut Vec<UiNode>,
    elements: &mut Vec<Option<IUIAutomationElement>>,
) {
    for CollectedNode {
        mut node,
        element,
        children,
    } in nodes
    {
        if flat_nodes.len() >= limit {
            break;
        }
        let Some(el_number) = u32::try_from(flat_nodes.len() + 1).ok() else {
            break;
        };
        let Some(el) = ElRef::new(el_number) else {
            break;
        };
        node.el = el;
        node.depth = depth;
        flat_nodes.push(node);
        elements.push(element);
        flatten_into(
            children,
            depth.saturating_add(1),
            limit,
            flat_nodes,
            elements,
        );
    }
}

/// Keeps element numbers stable across snapshots of the same window
/// (`docs/03-ACTION-IR.md` §5): a node whose `RuntimeId` was seen in the previous snapshot
/// keeps its `eN`; new nodes get numbers above every number in use.
#[derive(Debug, Default)]
pub(crate) struct StableRefs {
    hwnd: isize,
    by_runtime: std::collections::HashMap<Vec<i32>, u32>,
    next: u32,
}

/// Numbers grow over a session; start over past this.
const MAX_STABLE_REF: u32 = 9_999;

impl StableRefs {
    /// Renumbers `nodes` (fresh sequential refs from [`flatten`]) for window `hwnd`.
    pub(crate) fn assign(&mut self, hwnd: isize, nodes: &mut [UiNode]) {
        if hwnd != self.hwnd || self.next == 0 || self.next > MAX_STABLE_REF {
            self.hwnd = hwnd;
            self.by_runtime.clear();
            self.next = 1;
        }
        let mut used = std::collections::HashSet::new();
        let mut current = std::collections::HashMap::new();
        let mut fresh = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            let known = (!node.runtime_id.is_empty())
                .then(|| self.by_runtime.get(&node.runtime_id).copied())
                .flatten()
                .filter(|n| !used.contains(n));
            match known {
                Some(number) => {
                    used.insert(number);
                    current.insert(index, number);
                }
                None => fresh.push(index),
            }
        }
        let mut next = self.next.max(used.iter().max().map_or(1, |m| m + 1));
        for index in fresh {
            current.insert(index, next);
            next += 1;
        }
        self.by_runtime.clear();
        for (index, node) in nodes.iter_mut().enumerate() {
            let number = current.get(&index).copied().unwrap_or(next);
            if let Some(el) = ElRef::new(number) {
                node.el = el;
            }
            if !node.runtime_id.is_empty() {
                self.by_runtime.insert(node.runtime_id.clone(), number);
            }
        }
        self.next = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jarvis_core::obs::Pattern;

    fn node(el: u32, control_type: &str, name: &str) -> UiNode {
        UiNode::new(ElRef::new(el).unwrap(), control_type, name)
    }

    fn leaf(el: u32, control_type: &str, name: &str) -> CollectedNode {
        CollectedNode {
            node: node(el, control_type, name),
            element: None,
            children: Vec::new(),
        }
    }

    fn describe(nodes: &[UiNode]) -> Vec<String> {
        nodes
            .iter()
            .map(|node| {
                format!(
                    "{} {} \"{}\" d{}",
                    node.el, node.control_type, node.name, node.depth
                )
            })
            .collect()
    }

    #[test]
    fn prunes_offscreen_disabled_and_single_child_containers() {
        let mut offscreen = leaf(2, "pane", "Hidden");
        offscreen.node.offscreen = true;
        offscreen.children.push(leaf(3, "button", "Never"));

        let mut disabled = leaf(4, "text", "");
        disabled.node.enabled = false;

        let mut pane = leaf(5, "pane", "");
        pane.children.push(leaf(6, "button", "OK"));

        let mut window = leaf(1, "window", "App");
        window.children = vec![offscreen, disabled, pane, leaf(7, "button", "Cancel")];

        let pruned = prune(vec![window]);
        let (flat, elements) = flatten(pruned, 100);
        assert_eq!(elements.len(), flat.len());
        assert!(elements.iter().all(Option::is_none));
        assert_eq!(
            describe(&flat),
            vec![
                "e1 window \"App\" d0",
                "e2 button \"OK\" d1",
                "e3 button \"Cancel\" d1",
            ]
        );
    }

    #[test]
    fn keeps_unnamed_container_with_two_children() {
        let mut pane = leaf(2, "pane", "");
        pane.children = vec![leaf(3, "button", "OK"), leaf(4, "button", "Cancel")];
        let mut window = leaf(1, "window", "App");
        window.children = vec![pane];

        let (flat, _) = flatten(prune(vec![window]), 100);
        assert_eq!(
            describe(&flat),
            vec![
                "e1 window \"App\" d0",
                "e2 pane \"\" d1",
                "e3 button \"OK\" d2",
                "e4 button \"Cancel\" d2",
            ]
        );
    }

    #[test]
    fn keeps_meaningful_disabled_nodes_and_patterns() {
        let mut named = leaf(2, "button", "Disabled");
        named.node.enabled = false;

        let mut with_pattern = leaf(3, "button", "");
        with_pattern.node.enabled = false;
        with_pattern.node.patterns.push(Pattern::Invoke);

        let mut window = leaf(1, "window", "App");
        window.children = vec![named, with_pattern];

        let (flat, _) = flatten(prune(vec![window]), 100);
        assert_eq!(flat.len(), 3);
    }

    #[test]
    fn flatten_stops_at_limit_without_gaps_in_numbering() {
        let mut window = leaf(1, "window", "App");
        window.children = vec![
            leaf(2, "listitem", "A"),
            leaf(3, "listitem", "B"),
            leaf(4, "listitem", "C"),
        ];
        let (flat, _) = flatten(prune(vec![window]), 2);
        assert_eq!(
            describe(&flat),
            vec!["e1 window \"App\" d0", "e2 listitem \"A\" d1"]
        );
    }

    fn with_runtime(el: u32, name: &str, runtime: &[i32]) -> UiNode {
        let mut n = node(el, "button", name);
        n.runtime_id = runtime.to_vec();
        n
    }

    fn refs(nodes: &[UiNode]) -> Vec<u32> {
        nodes.iter().map(|n| n.el.get()).collect()
    }

    #[test]
    fn stable_refs_keep_numbers_for_the_same_runtime_ids() {
        let mut stable = StableRefs::default();
        let mut first = vec![
            with_runtime(1, "A", &[1]),
            with_runtime(2, "B", &[2]),
            with_runtime(3, "C", &[3]),
        ];
        stable.assign(7, &mut first);
        assert_eq!(refs(&first), [1, 2, 3]);
        // B disappeared, D appeared before C: A and C keep e1/e3, D gets a new number.
        let mut second = vec![
            with_runtime(1, "A", &[1]),
            with_runtime(2, "D", &[4]),
            with_runtime(3, "C", &[3]),
        ];
        stable.assign(7, &mut second);
        assert_eq!(refs(&second), [1, 4, 3]);
        // B comes back: it is new again (only the previous snapshot is remembered).
        let mut third = vec![with_runtime(1, "A", &[1]), with_runtime(2, "B", &[2])];
        stable.assign(7, &mut third);
        assert_eq!(refs(&third), [1, 5]);
    }

    #[test]
    fn another_window_or_missing_ids_start_fresh() {
        let mut stable = StableRefs::default();
        let mut first = vec![with_runtime(1, "A", &[1]), with_runtime(2, "B", &[2])];
        stable.assign(7, &mut first);
        let mut other = vec![with_runtime(1, "X", &[1]), with_runtime(2, "Y", &[9])];
        stable.assign(8, &mut other);
        assert_eq!(refs(&other), [1, 2], "a new window restarts numbering");
        let mut no_ids = vec![node(1, "text", "a"), node(2, "text", "b")];
        stable.assign(8, &mut no_ids);
        assert_eq!(
            refs(&no_ids),
            [3, 4],
            "nodes without RuntimeId never reuse a number"
        );
        let mut dupes = vec![with_runtime(1, "A", &[5]), with_runtime(2, "A2", &[5])];
        stable.assign(9, &mut dupes);
        let mut again = vec![with_runtime(1, "A", &[5]), with_runtime(2, "A2", &[5])];
        stable.assign(9, &mut again);
        assert_ne!(
            again[0].el, again[1].el,
            "duplicate runtime ids still get distinct refs"
        );
    }
}
