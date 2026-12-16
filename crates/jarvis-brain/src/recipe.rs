//! Recipes (Tier 0 replay, `docs/07-BRAIN.md` §9, FR-43): a verified task is stored with
//! element *selectors* instead of `eN` numbers, literal text from the request becomes
//! parameters, and a similar request later replays the steps without a model call.

use std::collections::BTreeSet;

use jarvis_core::ir::{Action, ElRef};
use jarvis_core::obs::{UiNode, UiTree};
use serde::{Deserialize, Serialize};

/// Similarity a request needs to reuse a recipe.
pub const MATCH_THRESHOLD: f32 = 0.85;
/// Successful runs after which a recipe runs without asking first.
pub const TRUSTED_AFTER: u32 = 3;
/// Placeholder for the step's element in `action_template`.
pub const TARGET: &str = "{target}";

/// Finds an element again in a later snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementSelector {
    /// UIA control type (`button`, `edit`, …).
    pub control_type: String,
    /// The element's name at record time (matched exactly).
    pub name: String,
    /// UIA `AutomationId`, when the app sets one (strongest key).
    #[serde(default)]
    pub automation_id: String,
    /// Names of the named ancestors, outermost first (tie-breaker).
    #[serde(default)]
    pub path_hint: Vec<String>,
}

/// One replayable step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeStep {
    /// The action line with `{target}` for the element and `{param_N}` for parameters.
    pub action_template: String,
    /// The element the action needs, if any.
    #[serde(default)]
    pub target: Option<ElementSelector>,
}

/// A recorded, parameterized task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipe {
    /// File stem.
    pub id: String,
    /// Requests this recipe was recorded from, with `{param_N}` placeholders.
    pub utterance_examples: Vec<String>,
    /// Parameter names (`param_1`, …).
    #[serde(default)]
    pub params: Vec<String>,
    /// The steps in order.
    pub steps: Vec<RecipeStep>,
    /// Process name of the app the task ran in.
    pub app: String,
    /// When it was recorded (RFC 3339).
    pub created: String,
    /// Successful replays.
    #[serde(default)]
    pub success_count: u32,
    /// Failed replays.
    #[serde(default)]
    pub fail_count: u32,
}

/// An action that ran successfully during a task, with what is needed to record it.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutedStep {
    /// The action as executed.
    pub action: Action,
    /// The target element at execution time, if the action had one.
    pub target: Option<ElementSelector>,
}

/// The selector for element `el` in `tree` (`None` when it is not in the tree).
#[must_use]
pub fn selector_for(tree: &UiTree, el: ElRef) -> Option<ElementSelector> {
    let index = tree.nodes.iter().position(|node| node.el == el)?;
    let node = &tree.nodes[index];
    Some(ElementSelector {
        control_type: node.control_type.clone(),
        name: node.name.clone(),
        automation_id: node.automation_id.clone(),
        path_hint: ancestor_names(&tree.nodes, index),
    })
}

/// Named ancestors of `nodes[index]`, outermost first (pre-order tree with depths).
fn ancestor_names(nodes: &[UiNode], index: usize) -> Vec<String> {
    let mut want = nodes[index].depth;
    let mut names = Vec::new();
    for node in nodes[..index].iter().rev() {
        if want == 0 {
            break;
        }
        if node.depth < want {
            want = node.depth;
            if !node.name.trim().is_empty() {
                names.push(node.name.clone());
            }
        }
    }
    names.reverse();
    names
}

/// The element of `tree` matching `selector`, or `None` when none or several match equally.
#[must_use]
pub fn resolve(tree: &UiTree, selector: &ElementSelector) -> Option<ElRef> {
    let candidates: Vec<(usize, &UiNode)> = tree
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| {
            node.control_type == selector.control_type
                && if selector.automation_id.is_empty() {
                    node.name == selector.name
                } else {
                    node.automation_id == selector.automation_id
                }
        })
        .collect();
    match candidates.as_slice() {
        [] => None,
        [(_, node)] => Some(node.el),
        many => {
            // Several matches: keep those with the same name and ancestor path.
            let exact: Vec<&UiNode> = many
                .iter()
                .filter(|(index, node)| {
                    node.name == selector.name
                        && ancestor_names(&tree.nodes, *index) == selector.path_hint
                })
                .map(|(_, node)| *node)
                .collect();
            match exact.as_slice() {
                [node] => Some(node.el),
                _ => None,
            }
        }
    }
}

fn element_of(action: &Action) -> Option<ElRef> {
    crate::actions::element_of(action)
}

/// Text an action types or sets.
fn typed_text(action: &Action) -> Option<&str> {
    match action {
        Action::Set { text, .. } | Action::Type { text } => Some(text.as_str()),
        _ => None,
    }
}

/// Builds a recipe from a verified task, or `None` when it cannot be replayed safely:
/// no steps, pixel actions (coordinates do not survive), an element without a selector,
/// or text that looks like a secret.
#[must_use]
pub fn record(task: &str, steps: &[ExecutedStep], app: &str, created: &str) -> Option<Recipe> {
    if steps.is_empty() || app.trim().is_empty() {
        return None;
    }
    let mut templates = Vec::new();
    let mut literals: Vec<String> = Vec::new();
    for step in steps {
        let replayable = matches!(
            step.action,
            Action::Invoke { .. }
                | Action::Set { .. }
                | Action::Focus { .. }
                | Action::Toggle { .. }
                | Action::Expand { .. }
                | Action::Collapse { .. }
                | Action::Select { .. }
                | Action::ScrollEl { .. }
                | Action::Type { .. }
                | Action::Keys { .. }
                | Action::Open { .. }
        );
        if !replayable {
            return None;
        }
        if let Some(text) = typed_text(&step.action) {
            if !jarvis_core::redact::find_secrets(text).is_empty() {
                return None;
            }
            // Literal text from the request becomes a parameter.
            let trimmed = text.trim();
            if !trimmed.is_empty()
                && task.contains(trimmed)
                && !literals.iter().any(|l| l == trimmed)
            {
                literals.push(trimmed.to_owned());
            }
        }
        let mut line = jarvis_ir::serialize_line(&step.action);
        if let Some(el) = element_of(&step.action) {
            step.target.as_ref()?;
            line = line.replacen(&el.to_string(), TARGET, 1);
        }
        templates.push((line, step.target.clone()));
    }
    // Longest literals first so a shorter one inside a longer one is not replaced first.
    literals.sort_by_key(|l| std::cmp::Reverse(l.chars().count()));
    let mut utterance = task.trim().to_owned();
    let mut params = Vec::new();
    for (index, literal) in literals.iter().enumerate() {
        let name = format!("param_{}", index + 1);
        let placeholder = format!("{{{name}}}");
        utterance = utterance.replace(literal.as_str(), &placeholder);
        for (line, _) in &mut templates {
            *line = line.replace(&escape_for_line(literal), &placeholder);
        }
        params.push(name);
    }
    let steps = templates
        .into_iter()
        .map(|(action_template, target)| RecipeStep {
            action_template,
            target,
        })
        .collect();
    Some(Recipe {
        id: recipe_id(&utterance, app),
        utterance_examples: vec![utterance],
        params,
        steps,
        app: app.to_owned(),
        created: created.to_owned(),
        success_count: 0,
        fail_count: 0,
    })
}

/// How a literal appears inside a serialized quoted string.
fn escape_for_line(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// A short readable file stem: ascii words of the utterance plus the app.
fn recipe_id(utterance: &str, app: &str) -> String {
    let without_params = regex::Regex::new(r"\{param_\d+\}").map_or_else(
        |_| utterance.to_owned(),
        |re| re.replace_all(utterance, " ").into_owned(),
    );
    let words: Vec<String> = without_params
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .map(str::to_ascii_lowercase)
        .collect();
    let app = app
        .trim_end_matches(".exe")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    let id = words.join("-");
    let id = if id.is_empty() { "recipe" } else { id.as_str() };
    format!("{app}-{id}")
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '{' && c != '}' && c != '_')
        .filter(|w| !w.is_empty() && (!w.starts_with("{param") || !w.ends_with('}')))
        .map(str::to_owned)
        .collect()
}

/// Parameter name and value pairs extracted from a request.
pub type Params = Vec<(String, String)>;

/// A matching recipe, the extracted parameters and the similarity score.
pub type RecipeMatch<'a> = (&'a Recipe, Params, f32);

/// Extracts parameter values from `request` by aligning it with `template`
/// (`{param_N}` matches any non-empty text). `None` when the fixed parts do not line up.
#[must_use]
pub fn extract_params(template: &str, request: &str) -> Option<Vec<(String, String)>> {
    let mut pattern = String::from("(?i)^");
    let mut names = Vec::new();
    let mut rest = template.trim();
    while let Some(start) = rest.find("{param_") {
        pattern.push_str(&regex::escape(&rest[..start]));
        let end = rest[start..].find('}')? + start;
        names.push(rest[start + 1..end].to_owned());
        pattern.push_str("(.+?)");
        rest = &rest[end + 1..];
    }
    pattern.push_str(&regex::escape(rest));
    pattern.push('$');
    let regex = regex::Regex::new(&pattern).ok()?;
    let caps = regex.captures(request.trim())?;
    Some(
        names
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                (
                    name,
                    caps.get(i + 1)
                        .map_or_else(String::new, |m| m.as_str().trim().to_owned()),
                )
            })
            .collect(),
    )
}

/// The best recipe for `request` and its parameter values, when the score reaches
/// [`MATCH_THRESHOLD`]: token overlap of the fixed words, and the parameters must line up.
#[must_use]
pub fn find_match<'a>(recipes: &'a [Recipe], request: &str) -> Option<RecipeMatch<'a>> {
    let request_tokens = tokens(request);
    let mut best: Option<RecipeMatch<'a>> = None;
    for recipe in recipes {
        for example in &recipe.utterance_examples {
            let Some(values) = extract_params(example, request) else {
                continue;
            };
            if values.len() != recipe.params.len() || values.iter().any(|(_, v)| v.is_empty()) {
                continue;
            }
            // Words of the request without the parameter values vs the fixed words.
            let fixed = tokens(example);
            let mut said = request_tokens.clone();
            for (_, value) in &values {
                for word in tokens(value) {
                    said.remove(&word);
                }
            }
            let union = fixed.union(&said).count().max(1);
            #[allow(clippy::cast_precision_loss)]
            let score = fixed.intersection(&said).count() as f32 / union as f32;
            if score >= MATCH_THRESHOLD && best.as_ref().is_none_or(|(_, _, s)| score > *s) {
                best = Some((recipe, values, score));
            }
        }
    }
    best
}

/// The action line of `step` with `target` and parameter values filled in.
#[must_use]
pub fn fill_step(step: &RecipeStep, target: Option<ElRef>, params: &[(String, String)]) -> String {
    let mut line = step.action_template.clone();
    if let Some(el) = target {
        line = line.replace(TARGET, &el.to_string());
    }
    for (name, value) in params {
        line = line.replace(&format!("{{{name}}}"), &escape_for_line(value));
    }
    line
}

#[cfg(test)]
mod tests {
    use jarvis_core::ir::Point;

    use super::*;

    fn el(n: u32) -> ElRef {
        ElRef::new(n).unwrap()
    }

    fn fixture_tree() -> UiTree {
        let mut window = UiNode::new(el(1), "window", "Jarvis Fixture");
        window.depth = 0;
        let mut pane = UiNode::new(el(2), "pane", "");
        pane.depth = 1;
        let mut search = UiNode::new(el(11), "edit", "Search");
        search.depth = 2;
        let mut button = UiNode::new(el(12), "button", "Search");
        button.depth = 2;
        UiTree {
            nodes: vec![window, pane, search, button],
            process_name: "jarvis-fixture.exe".to_owned(),
            ..UiTree::default()
        }
    }

    fn search_steps() -> Vec<ExecutedStep> {
        let tree = fixture_tree();
        vec![
            ExecutedStep {
                action: Action::Set {
                    el: el(11),
                    text: "kedi".to_owned(),
                },
                target: selector_for(&tree, el(11)),
            },
            ExecutedStep {
                action: Action::Invoke { el: el(12) },
                target: selector_for(&tree, el(12)),
            },
        ]
    }

    #[test]
    fn records_selectors_and_parameters() {
        let recipe = record(
            "Arama kutusuna kedi yaz ve Search'e bas",
            &search_steps(),
            "jarvis-fixture.exe",
            "2026-12-16T00:00:00Z",
        )
        .unwrap();
        assert_eq!(
            recipe.utterance_examples,
            ["Arama kutusuna {param_1} yaz ve Search'e bas"]
        );
        assert_eq!(recipe.params, ["param_1"]);
        assert_eq!(
            recipe.steps[0].action_template,
            "set {target} \"{param_1}\""
        );
        assert_eq!(recipe.steps[1].action_template, "invoke {target}");
        let selector = recipe.steps[0].target.as_ref().unwrap();
        assert_eq!(
            (selector.control_type.as_str(), selector.name.as_str()),
            ("edit", "Search")
        );
        assert_eq!(selector.path_hint, ["Jarvis Fixture"]);
        assert_eq!(recipe.id, "jarvisfixture-arama-kutusuna-yaz-ve-search-e");
        let toml = toml::to_string(&recipe).unwrap();
        assert_eq!(toml::from_str::<Recipe>(&toml).unwrap(), recipe);
    }

    #[test]
    fn unreplayable_tasks_are_not_recorded() {
        let click = vec![ExecutedStep {
            action: Action::Click {
                at: Point::new(1, 2),
                button: jarvis_core::ir::MouseButton::Left,
                count: 1,
            },
            target: None,
        }];
        assert!(record("tıkla", &click, "app.exe", "t").is_none());
        let secret = vec![ExecutedStep {
            action: Action::Type {
                text: "sk-proj-AbCdEf1234567890GhIjKlMn".to_owned(),
            },
            target: None,
        }];
        assert!(record("anahtarı yaz", &secret, "app.exe", "t").is_none());
        let no_selector = vec![ExecutedStep {
            action: Action::Invoke { el: el(3) },
            target: None,
        }];
        assert!(record("bas", &no_selector, "app.exe", "t").is_none());
        assert!(record("x", &[], "app.exe", "t").is_none());
    }

    #[test]
    fn matching_extracts_parameters_and_rejects_other_requests() {
        let recipe = record(
            "Arama kutusuna kedi yaz ve Search'e bas",
            &search_steps(),
            "jarvis-fixture.exe",
            "t",
        )
        .unwrap();
        let recipes = vec![recipe];
        let (found, params, score) =
            find_match(&recipes, "arama kutusuna köpek balığı yaz ve Search'e bas").unwrap();
        assert_eq!(found.id, recipes[0].id);
        assert_eq!(params, [("param_1".to_owned(), "köpek balığı".to_owned())]);
        assert!(score >= MATCH_THRESHOLD);
        assert!(find_match(&recipes, "Not defterine kedi yaz").is_none());
        assert!(
            find_match(
                &recipes,
                "Arama kutusuna kedi yaz, Search'e bas ve sonucu kaydet"
            )
            .is_none()
        );
    }

    #[test]
    fn steps_resolve_selectors_in_a_new_snapshot() {
        let recipe = record(
            "Arama kutusuna kedi yaz ve Search'e bas",
            &search_steps(),
            "jarvis-fixture.exe",
            "t",
        )
        .unwrap();
        // The new snapshot numbers elements differently.
        let mut tree = fixture_tree();
        for (node, number) in tree.nodes.iter_mut().zip([1, 2, 40, 41]) {
            node.el = el(number);
        }
        let first = &recipe.steps[0];
        let target = resolve(&tree, first.target.as_ref().unwrap());
        assert_eq!(target, Some(el(40)));
        let params = [("param_1".to_owned(), "say \"hi\"".to_owned())];
        assert_eq!(
            fill_step(first, target, &params),
            "set e40 \"say \\\"hi\\\"\""
        );
        // Two identical candidates with different paths: the path hint decides; none → None.
        let mut other = UiNode::new(el(49), "pane", "Other");
        other.depth = 1;
        let mut twin = UiNode::new(el(50), "edit", "Search");
        twin.depth = 2;
        tree.nodes.push(other);
        tree.nodes.push(twin);
        assert_eq!(resolve(&tree, first.target.as_ref().unwrap()), Some(el(40)));
        let missing = ElementSelector {
            control_type: "button".to_owned(),
            name: "Nope".to_owned(),
            automation_id: String::new(),
            path_hint: Vec::new(),
        };
        assert_eq!(resolve(&tree, &missing), None);
    }
}
