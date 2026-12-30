//! The gate: evaluation order of `docs/06-SAFETY.md` §1.

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use skynet_core::config::SafetyConfig;
use skynet_core::ir::{
    Action, ActionEnvelope, ActionSource, ElRef, Key, MouseButton, ObsId, Point, Target,
};
use skynet_core::mode::Mode;
use skynet_core::obs::{FrameGeometry, UiNode, UiTree};
use skynet_core::redact::{find_secrets, redact};
use skynet_core::traits::LiveFocus;

use crate::audit::{AuditEntry, AuditLog, utc_timestamp};
use crate::builtin::{self, Moment};
use crate::hard::{
    RateGuard, RunDialogWatch, chord_text, is_acting, is_protected_target, is_run_dialog,
};
use crate::policy::{MatchInput, Policy};
use crate::risk::{NoRisk, RiskScorer};
use crate::shell;
use crate::{CREDENTIAL_RULE, GatedAction, Verdict, VerdictKind};

/// Longest run of consecutive typing remembered for the shell and secret checks.
const TYPED_MAX: usize = 4096;

/// What the gate knows about the moment an action is checked.
#[derive(Debug, Clone, Copy)]
pub struct GateContext<'a> {
    /// Current execution mode.
    pub mode: Mode,
    /// The kill switch fired.
    pub killed: bool,
    /// The latest observation's UI tree of the target window, if any.
    pub tree: Option<&'a UiTree>,
    /// Id of the latest observation; element references from older observations are stale.
    pub obs_id: Option<ObsId>,
    /// Frame geometry for mapping pixel actions to screen coordinates (`None`: points are
    /// already physical screen pixels).
    pub geometry: Option<FrameGeometry>,
    /// The target window runs elevated (higher integrity than Skynet).
    pub target_elevated: bool,
    /// The user's task text, quoted from the user (never from the screen).
    pub user_task: &'a str,
    /// Host of the browser URL when the address bar is readable.
    pub url_host: Option<&'a str>,
    /// The window and element that receive keys right now, read just before this check.
    /// `None` falls back to the focus in `tree`.
    pub live: Option<&'a LiveFocus>,
    /// Current time (injected for tests).
    pub now: Instant,
}

/// The window an action lands in and the element with the keyboard focus there.
struct Surface<'a> {
    process: &'a str,
    title: &'a str,
    focus: Option<&'a UiNode>,
}

/// Key presses go to the live foreground window, `switch` to the window it found, and
/// everything else to the observed one.
fn surface<'a>(action: &Action, ctx: &GateContext<'a>) -> Surface<'a> {
    let keyboard = matches!(
        action,
        Action::Type { .. } | Action::Keys { .. } | Action::Hold { .. }
    );
    // Only Drive sends real keys, to the window in front. Background posts them to the
    // observed window, whatever is in front.
    match ctx.live {
        Some(live) if matches!(action, Action::Switch { .. }) => Surface {
            process: &live.process_name,
            title: &live.window_title,
            focus: None,
        },
        Some(live) if keyboard && ctx.mode == Mode::Drive => Surface {
            process: &live.process_name,
            title: &live.window_title,
            focus: live.node.as_ref(),
        },
        _ => Surface {
            process: ctx.tree.map_or("", |t| t.process_name.as_str()),
            title: ctx.tree.map_or("", |t| t.window_title.as_str()),
            focus: focused_node(ctx.tree),
        },
    }
}

impl<'a> GateContext<'a> {
    /// A context for `mode` with nothing observed yet.
    #[must_use]
    pub fn new(mode: Mode, user_task: &'a str) -> Self {
        Self {
            mode,
            killed: false,
            tree: None,
            obs_id: None,
            geometry: None,
            target_elevated: false,
            user_task,
            url_host: None,
            live: None,
            now: Instant::now(),
        }
    }
}

/// The safety gate for one session. Holds per-task counters, so tasks call
/// [`SafetyGate::start_task`].
pub struct SafetyGate {
    policy: Policy,
    confirmations: bool,
    threshold: f32,
    risk: Arc<dyn RiskScorer>,
    audit: Option<AuditLog>,
    session: String,
    task_id: String,
    rate: RateGuard,
    run_dialog: RunDialogWatch,
    screen_secrets: Vec<String>,
    /// Text of the latest consecutive `type` actions, so splitting it does not hide it.
    typed: String,
    /// Keys held down by `hold` actions.
    held: Vec<Key>,
    /// Windows this task has read, as `(hwnd, pid)`.
    windows: Vec<(isize, u32)>,
    /// MCP tools that run without a confirmation (`server.tool`, `server.*`).
    mcp_allow: Vec<String>,
}

impl std::fmt::Debug for SafetyGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SafetyGate")
            .field("rules", &self.policy.rules.len())
            .field("confirmations", &self.confirmations)
            .field("threshold", &self.threshold)
            .field("task_id", &self.task_id)
            .finish_non_exhaustive()
    }
}

impl SafetyGate {
    /// A gate with `policy` and the `[safety]` settings. The policy file's `threshold`
    /// overrides `safety.risk_threshold` when it is set.
    #[must_use]
    pub fn new(policy: Policy, config: &SafetyConfig) -> Self {
        #[allow(clippy::cast_possible_truncation)]
        let threshold = policy.threshold.unwrap_or(config.risk_threshold as f32);
        Self {
            policy,
            confirmations: config.confirmations,
            threshold,
            risk: Arc::new(NoRisk),
            audit: None,
            session: String::new(),
            task_id: String::new(),
            rate: RateGuard::default(),
            run_dialog: RunDialogWatch::default(),
            screen_secrets: Vec::new(),
            typed: String::new(),
            held: Vec::new(),
            windows: Vec::new(),
            mcp_allow: Vec::new(),
        }
    }

    /// MCP tools (`server.tool` or `server.*`) that need no confirmation; every other MCP
    /// call asks first (T5.7). Tool annotations from servers are never trusted for this.
    #[must_use]
    pub fn with_mcp_allow(mut self, allow: Vec<String>) -> Self {
        self.mcp_allow = allow;
        self
    }

    /// Replaces the user policy (it may be edited while a long session keeps its gate).
    pub fn set_policy(&mut self, policy: Policy) {
        if let Some(threshold) = policy.threshold {
            self.threshold = threshold;
        }
        self.policy = policy;
    }

    /// Uses `risk` for step 5 of the evaluation order.
    #[must_use]
    pub fn with_risk(mut self, risk: Arc<dyn RiskScorer>) -> Self {
        self.risk = risk;
        self
    }

    /// Writes every verdict to `audit` under `session`.
    #[must_use]
    pub fn with_audit(mut self, audit: AuditLog, session: impl Into<String>) -> Self {
        self.audit = Some(audit);
        self.session = session.into();
        self
    }

    /// Starts a new task: resets runaway counters and the launcher watch. Secrets seen on
    /// screen stay remembered.
    pub fn start_task(&mut self, task_id: impl Into<String>) {
        self.task_id = task_id.into();
        self.rate.reset();
        self.run_dialog.reset();
        self.typed.clear();
        self.held.clear();
        self.windows.clear();
    }

    /// Remembers secret-looking strings visible in an observation (names and values) so
    /// they cannot be typed into another field. Password values are never present.
    pub fn note_observation(&mut self, tree: &UiTree) {
        let window = (tree.hwnd, tree.pid);
        if tree.hwnd != 0 && tree.pid != 0 && !self.windows.contains(&window) {
            self.windows.push(window);
        }
        self.note_secrets(screen_secrets(tree));
    }

    /// Remembers secrets found in windows shown to the model outside this gate's checks.
    pub fn note_secrets(&mut self, secrets: Vec<String>) {
        for secret in secrets {
            if !self.screen_secrets.contains(&secret) {
                self.screen_secrets.push(secret);
            }
        }
    }

    /// Checks one action, including the async risk hook.
    pub async fn check(&mut self, envelope: ActionEnvelope, ctx: &GateContext<'_>) -> GatedAction {
        let started = Instant::now();
        let mut verdict = self.evaluate(&envelope, ctx);
        if verdict.kind == VerdictKind::Allow && is_acting(&envelope.action) && !ctx.killed {
            if let Some(score) = self.risk.score(&envelope, ctx.user_task).await {
                verdict.risk = Some(score);
                if score >= self.threshold {
                    verdict = Verdict {
                        risk: Some(score),
                        ..Verdict::confirm(format!("risk score {score:.2}"), "risk:score")
                    };
                }
            }
        }
        self.finish(envelope, verdict, ctx, started)
    }

    /// Checks one action without the risk hook (deterministic steps only).
    pub fn check_sync(&mut self, envelope: ActionEnvelope, ctx: &GateContext<'_>) -> GatedAction {
        let started = Instant::now();
        let verdict = self.evaluate(&envelope, ctx);
        self.finish(envelope, verdict, ctx, started)
    }

    fn finish(
        &mut self,
        envelope: ActionEnvelope,
        mut verdict: Verdict,
        ctx: &GateContext<'_>,
        started: Instant,
    ) -> GatedAction {
        if verdict.kind == VerdictKind::Confirm && !self.confirmations && !verdict.is_unrelaxable()
        {
            verdict.kind = VerdictKind::Allow;
            verdict.reason = format!("confirmations are off ({})", verdict.reason);
        }
        // Refused text was not typed; what was typed before it still counts.
        if verdict.kind == VerdictKind::Deny
            && let Action::Type { text } = &envelope.action
            && self.typed.ends_with(text.as_str())
        {
            self.typed.truncate(self.typed.len() - text.len());
        }
        let mut simulated = false;
        if ctx.mode == Mode::DryRun && !ctx.killed {
            simulated = true;
            if verdict.kind != VerdictKind::Allow {
                verdict.reason = format!("dry run; would {}: {}", verdict.kind, verdict.reason);
                verdict.kind = VerdictKind::Allow;
                verdict.stop_task = false;
            }
        }
        self.write_audit(&envelope, &verdict, started);
        GatedAction::new(envelope, verdict, simulated)
    }

    /// Writes the user's answer to a `Confirm` verdict to the audit log
    /// (`docs/06-SAFETY.md` §4.4): verdict `confirmed` or `cancelled`, reason `by <via>`.
    pub fn record_confirmation(&self, gated: &GatedAction, approved: bool, via: &str) {
        let Some(audit) = &self.audit else {
            return;
        };
        let envelope = gated.envelope();
        let entry = AuditEntry {
            t: utc_timestamp(SystemTime::now()),
            session: self.session.clone(),
            task_id: self.task_id.clone(),
            source: source_text(&envelope.source),
            line: redact(&skynet_ir::serialize_line(&envelope.action)),
            verdict: if approved { "confirmed" } else { "cancelled" }.to_owned(),
            reason: format!("by {via}"),
            rule_id: gated.verdict().rule_id.clone(),
            risk: gated.verdict().risk,
            outcome: None,
            ms: 0.0,
        };
        if let Err(err) = audit.record(&entry) {
            tracing::warn!(%err, "could not write the audit log");
        }
    }

    fn write_audit(&self, envelope: &ActionEnvelope, verdict: &Verdict, started: Instant) {
        let Some(audit) = &self.audit else {
            return;
        };
        let entry = AuditEntry {
            t: utc_timestamp(SystemTime::now()),
            session: self.session.clone(),
            task_id: self.task_id.clone(),
            source: source_text(&envelope.source),
            line: redact(&skynet_ir::serialize_line(&envelope.action)),
            verdict: verdict.kind.to_string(),
            reason: redact(&verdict.reason),
            rule_id: verdict.rule_id.clone(),
            risk: verdict.risk,
            outcome: None,
            ms: started.elapsed().as_secs_f64() * 1000.0,
        };
        if let Err(err) = audit.record(&entry) {
            tracing::warn!(%err, "could not write the audit log");
        }
    }

    /// Steps 1–4 and 6 of the evaluation order.
    fn evaluate(&mut self, envelope: &ActionEnvelope, ctx: &GateContext<'_>) -> Verdict {
        let action = &envelope.action;
        // Kill switch: before anything else, in every mode.
        if ctx.killed {
            return Verdict {
                stop_task: true,
                ..Verdict::deny("the kill switch was pressed", "hard:kill")
            };
        }
        let acting = is_acting(action);
        // 1. Mode filter.
        if ctx.mode == Mode::Guide && acting {
            return Verdict::deny("guide mode never acts", "mode:guide");
        }
        if !acting {
            return Verdict::allow("does not act");
        }
        // 2. Hard rules.
        if let Some(verdict) = self.hard_rules(action, ctx) {
            return verdict;
        }
        // 3. Context checks.
        if let Some(verdict) = context_checks(envelope, ctx) {
            return verdict;
        }
        // 4. User policy.
        let input = match_input(action, ctx);
        if let Some(rule) = self.policy.first_match(&input) {
            return Verdict {
                kind: rule.verdict,
                reason: rule.reason.clone(),
                rule_id: Some(rule.id.clone()),
                risk: None,
                stop_task: false,
            };
        }
        // 4a. Built-in confirmations: sending, deleting, paying, Enter in message fields.
        let place = surface(action, ctx);
        let builtin = builtin::check(&Moment {
            action,
            target: target_node(action, ctx),
            focus: place.focus,
            process: place.process,
            held: &self.held,
        });
        self.track_held(action);
        if let Some(verdict) = builtin {
            return verdict;
        }
        // 4b. Another program's window is only read after the user agreed, once per task.
        if matches!(action, Action::Switch { .. }) {
            return match ctx.live {
                None => Verdict::deny("the window to switch to is not known", "window:unknown"),
                Some(live) if self.windows.contains(&(live.hwnd, live.pid)) => {
                    Verdict::allow("this task already works in that window")
                }
                Some(live) => Verdict::confirm(
                    format!(
                        "lets Skynet read and use the open window \"{}\"",
                        live.window_title
                    ),
                    crate::WINDOW_RULE,
                ),
            };
        }
        // 5a. MCP tools act outside the screen: confirm unless the user allowed the tool.
        if let Action::Mcp { server, tool, .. } = action {
            let name = format!("{server}.{tool}");
            if self
                .mcp_allow
                .iter()
                .any(|pattern| mcp_pattern_matches(pattern, server, tool))
            {
                return Verdict::allow(format!("MCP tool {name} is on the allow list"));
            }
            return Verdict::confirm(format!("calls the MCP tool {name}"), "mcp:confirm");
        }
        // 6. Default.
        Verdict::allow("no rule matched")
    }

    fn hard_rules(&mut self, action: &Action, ctx: &GateContext<'_>) -> Option<Verdict> {
        if let Some(reason) = self.rate.record(ctx.now) {
            return Some(Verdict {
                stop_task: true,
                ..Verdict::deny(reason, "hard:runaway")
            });
        }
        let Surface {
            process,
            title,
            focus,
        } = surface(action, ctx);
        let observed = ctx
            .tree
            .is_some_and(|t| is_protected_target(&t.process_name, &t.window_title));
        if observed || is_protected_target(process, title) {
            return Some(Verdict::deny(
                "Skynet never acts on Windows Security, UAC or sign-in prompts",
                "hard:protected-target",
            ));
        }
        if let Action::Open { target } = action {
            if shell::opens_shell(target) {
                return Some(Verdict::deny(
                    "refusing to open a shell, a script or a system tool that runs commands",
                    "hard:open-shell",
                ));
            }
        }
        let launcher =
            self.run_dialog.armed() || is_run_dialog(title) || shell::is_launcher(process);
        let opened_launcher = self.run_dialog.observe(action);
        self.remember_typing(action);
        if let Some(text) = typed_text(action) {
            // Typing in several pieces is judged as one text.
            let whole = if matches!(action, Action::Type { .. }) {
                self.typed.as_str()
            } else {
                text
            };
            let starts_shell = (launcher && !opened_launcher && shell::is_shell_text(whole))
                || (process.eq_ignore_ascii_case("explorer.exe") && shell::is_command_line(whole));
            if starts_shell {
                return Some(Verdict::deny(
                    "refusing to start a shell or a system tool from the Start menu, the Run dialog or Explorer",
                    "hard:run-dialog-shell",
                ));
            }
            let leaks_secret = self.screen_secrets.iter().any(|secret| {
                whole.contains(secret.as_str()) && !ctx.user_task.contains(secret.as_str())
            });
            if leaks_secret {
                return Some(Verdict::deny(
                    "refusing to type a key or token that was shown on screen",
                    "hard:secret-exfiltration",
                ));
            }
        }
        let embedded = matches!(
            action,
            Action::Type { .. } | Action::Keys { .. } | Action::Hold { .. }
        ) && builtin::is_embedded_terminal(focus);
        if shell::is_terminal(process) || embedded {
            return self.terminal_rules(action);
        }
        None
    }

    /// A terminal runs what is typed into it: every way to put text there or to press Enter
    /// asks, and destructive commands are refused.
    fn terminal_rules(&self, action: &Action) -> Option<Verdict> {
        let text = match action {
            Action::Type { .. } => Some(self.typed.as_str()),
            Action::Set { text, .. } => Some(text.as_str()),
            _ => None,
        };
        if text.is_some_and(shell::is_destructive_command) {
            return Some(Verdict::deny(
                "refusing to type a destructive or hidden command into a terminal",
                "hard:destructive-command",
            ));
        }
        let runs = match action {
            Action::Type { .. } | Action::Set { .. } => true,
            Action::Click { button, .. } => *button == MouseButton::Right,
            Action::Keys { chord } => {
                chord.contains(&Key::Enter)
                    || matches!(
                        chord_text(chord).as_str(),
                        "ctrl+v" | "ctrl+shift+v" | "shift+insert"
                    )
            }
            Action::Hold { key } => *key == Key::Enter,
            _ => false,
        };
        runs.then(|| Verdict::confirm("a terminal runs what is typed into it", "hard:terminal"))
    }

    /// Joins consecutive `type` actions; any other action starts over.
    fn remember_typing(&mut self, action: &Action) {
        match action {
            Action::Type { text } => {
                if self.typed.len() + text.len() > TYPED_MAX {
                    self.typed.clear();
                }
                self.typed.push_str(text);
            }
            _ => self.typed.clear(),
        }
    }

    fn track_held(&mut self, action: &Action) {
        match action {
            Action::Hold { key } if !self.held.contains(key) => self.held.push(*key),
            Action::Release { key } => self.held.retain(|held| held != key),
            _ => {}
        }
    }
}

/// Secret-looking strings in the title, names and values of a window.
#[must_use]
pub fn screen_secrets(tree: &UiTree) -> Vec<String> {
    std::iter::once(tree.window_title.as_str())
        .chain(
            tree.nodes
                .iter()
                .flat_map(|node| std::iter::once(node.name.as_str()).chain(node.value.as_deref())),
        )
        .flat_map(find_secrets)
        .collect()
}

/// Step 3: stale references, elevated targets and credential entry.
fn context_checks(envelope: &ActionEnvelope, ctx: &GateContext<'_>) -> Option<Verdict> {
    let action = &envelope.action;
    if let Some(el) = element_ref(action) {
        if ctx.obs_id.is_some_and(|current| current != envelope.obs_id) {
            return Some(Verdict::deny(
                format!("{el} refers to an older observation; re-observe first"),
                "context:stale",
            ));
        }
        let present = ctx
            .tree
            .is_some_and(|tree| tree.nodes.iter().any(|n| n.el == el));
        if !present {
            return Some(Verdict::deny(
                format!("{el} is not in the current observation"),
                "context:stale",
            ));
        }
    }
    if ctx.target_elevated {
        return Some(Verdict::deny(
            "the target window runs as administrator; Skynet cannot act on it safely",
            "context:elevated",
        ));
    }
    let credential = match action {
        Action::Set { el, .. } => node_by_el(ctx.tree, *el).is_some_and(|n| n.is_password),
        _ => builtin::may_type_password(action, surface(action, ctx).focus, ctx.tree),
    };
    if credential {
        return Some(Verdict::confirm("credential entry", CREDENTIAL_RULE));
    }
    None
}

fn match_input<'a>(action: &'a Action, ctx: &GateContext<'a>) -> MatchInput<'a> {
    let place = surface(action, ctx);
    MatchInput {
        op: action.op(),
        element: target_node(action, ctx),
        focus: place.focus,
        process: place.process,
        window_title: place.title,
        text: typed_text(action).or(match action {
            Action::Open { target } => Some(target.as_str()),
            Action::Switch { window } => Some(window.as_str()),
            _ => None,
        }),
        chord: match action {
            Action::Keys { chord } => Some(chord_text(chord)),
            _ => None,
        },
        url_host: ctx.url_host,
    }
}

/// Text an action types or sets.
fn typed_text(action: &Action) -> Option<&str> {
    match action {
        Action::Type { text } | Action::Set { text, .. } => Some(text.as_str()),
        _ => None,
    }
}

/// The element reference an action points at, if any.
fn element_ref(action: &Action) -> Option<ElRef> {
    match action {
        Action::Invoke { el }
        | Action::Set { el, .. }
        | Action::Focus { el }
        | Action::Toggle { el }
        | Action::Expand { el }
        | Action::Collapse { el }
        | Action::Select { el }
        | Action::ScrollEl { el, .. }
        | Action::Point {
            target: Target::El(el),
            ..
        }
        | Action::Circle {
            target: Target::El(el),
            ..
        }
        | Action::Highlight {
            target: Target::El(el),
        } => Some(*el),
        _ => None,
    }
}

/// The element an action affects: its `eN`, the element under a pixel action, or the
/// focused element when a key chord activates it (Enter/Space without modifiers).
/// Other keyboard actions do not "press" the focused element, so they have none.
fn target_node<'a>(action: &Action, ctx: &GateContext<'a>) -> Option<&'a UiNode> {
    if let Some(el) = element_ref(action) {
        return node_by_el(ctx.tree, el);
    }
    let point = match action {
        // A click lands on the button around a label, not on the label itself.
        Action::Click { at, .. } => {
            let at = to_screen(*at, ctx.geometry);
            return pressable_at(ctx.tree, at).or_else(|| node_at(ctx.tree, at));
        }
        Action::Move { at } => Some(*at),
        Action::Drag { from, .. } => Some(*from),
        Action::Draw { points, .. } => points.first().copied(),
        Action::Scroll { at, .. } => *at,
        Action::Keys { chord } if activates_focus(chord) => return surface(action, ctx).focus,
        Action::Hold { key } if activates_focus(&[*key]) => return surface(action, ctx).focus,
        _ => None,
    };
    point.and_then(|point| node_at(ctx.tree, to_screen(point, ctx.geometry)))
}

/// True for chords that press the focused control: Enter or Space on their own.
fn activates_focus(chord: &[Key]) -> bool {
    matches!(chord, [Key::Enter | Key::Space])
}

fn node_by_el(tree: Option<&UiTree>, el: ElRef) -> Option<&UiNode> {
    tree?.nodes.iter().find(|node| node.el == el)
}

fn focused_node(tree: Option<&UiTree>) -> Option<&UiNode> {
    let tree = tree?;
    tree.focus.and_then(|index| tree.nodes.get(index))
}

/// The deepest (last in pre-order) node whose bounds contain `point`.
fn node_at(tree: Option<&UiTree>, point: Point) -> Option<&UiNode> {
    tree?.nodes.iter().rev().find(|node| contains(node, point))
}

/// The innermost button, menu item or link whose bounds contain `point`.
fn pressable_at(tree: Option<&UiTree>, point: Point) -> Option<&UiNode> {
    tree?
        .nodes
        .iter()
        .rev()
        .find(|node| builtin::is_pressable(&node.control_type) && contains(node, point))
}

fn contains(node: &UiNode, point: Point) -> bool {
    node.bounds.is_some_and(|b| {
        point.x >= b.x
            && point.x < b.x.saturating_add(b.w)
            && point.y >= b.y
            && point.y < b.y.saturating_add(b.h)
    })
}

#[allow(clippy::cast_possible_truncation)]
fn to_screen(point: Point, geometry: Option<FrameGeometry>) -> Point {
    match geometry {
        Some(g) => Point::new(
            g.origin_x + (f64::from(point.x) * f64::from(g.scale_x)).round() as i32,
            g.origin_y + (f64::from(point.y) * f64::from(g.scale_y)).round() as i32,
        ),
        None => point,
    }
}

fn source_text(source: &ActionSource) -> String {
    match source {
        ActionSource::Reflex => "reflex".to_owned(),
        ActionSource::Recipe { id } => format!("recipe:{id}"),
        ActionSource::Planner { model } => format!("planner:{model}"),
        ActionSource::Mcp { client } => format!("mcp:{client}"),
        ActionSource::User => "user".to_owned(),
    }
}

/// `server.tool`, `server.*` or `*`.
fn mcp_pattern_matches(pattern: &str, server: &str, tool: &str) -> bool {
    let pattern = pattern.trim();
    if pattern == "*" {
        return true;
    }
    match pattern.split_once('.') {
        Some((s, "*")) => s == server,
        Some((s, t)) => s == server && t == tool,
        None => false,
    }
}
