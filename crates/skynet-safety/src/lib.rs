//! Safety gate: every action passes [`SafetyGate::check`] before the executor sees it
//! (`docs/06-SAFETY.md`).
//!
//! The executor only accepts a [`GatedAction`], which can only be built inside this crate,
//! so there is no code path from a model, recipe or MCP client to the OS that skips the gate.
//! Pure Rust, no Win32.

#![warn(clippy::pedantic)]

mod audit;
mod builtin;
mod gate;
mod hard;
mod policy;
mod risk;
mod shell;
mod url;

use std::fmt;

use skynet_core::ir::{Action, ActionEnvelope};

pub use audit::{AuditEntry, AuditLog, utc_date, utc_timestamp};
pub use gate::{GateContext, SafetyGate, screen_secrets};
pub use hard::{MAX_ACTIONS_PER_SECOND, MAX_ACTIONS_PER_TASK, is_acting};
pub use policy::{DEFAULT_POLICY_TOML, Policy, PolicyError, Rule, RuleWhen};
pub use risk::{NoRisk, RiskScorer};
pub use url::url_host;

/// Rule ids of compiled-in hard rules start with this prefix; they are never relaxed.
pub const HARD_RULE_PREFIX: &str = "hard:";

/// Rule id of the credential-entry check (a Confirm that `confirmations = false` never relaxes).
pub const CREDENTIAL_RULE: &str = "context:credential-entry";
/// Rule id of the question before another program's open window is read.
pub(crate) const WINDOW_RULE: &str = "window:read";

/// What the gate decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerdictKind {
    /// Run the action.
    Allow,
    /// Ask the user first; cancel on timeout.
    Confirm,
    /// Never run the action.
    Deny,
}

impl fmt::Display for VerdictKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "allow",
            Self::Confirm => "confirm",
            Self::Deny => "deny",
        })
    }
}

/// A gate decision with its plain-language reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// Allow, Confirm or Deny.
    pub kind: VerdictKind,
    /// Why, in words the user can read.
    pub reason: String,
    /// Id of the rule that decided, e.g. `send`, `hard:kill`, `context:stale`.
    pub rule_id: Option<String>,
    /// Risk score from the risk hook, if it ran and produced one.
    pub risk: Option<f32>,
    /// The whole task must stop (kill switch, runaway protection).
    pub stop_task: bool,
}

impl Verdict {
    fn new(kind: VerdictKind, reason: impl Into<String>, rule_id: Option<&str>) -> Self {
        Self {
            kind,
            reason: reason.into(),
            rule_id: rule_id.map(str::to_owned),
            risk: None,
            stop_task: false,
        }
    }

    pub(crate) fn allow(reason: impl Into<String>) -> Self {
        Self::new(VerdictKind::Allow, reason, None)
    }

    pub(crate) fn confirm(reason: impl Into<String>, rule_id: &str) -> Self {
        Self::new(VerdictKind::Confirm, reason, Some(rule_id))
    }

    pub(crate) fn deny(reason: impl Into<String>, rule_id: &str) -> Self {
        Self::new(VerdictKind::Deny, reason, Some(rule_id))
    }

    /// True when this verdict comes from a compiled-in hard rule, the credential check or the
    /// question before another program's window is read, which `confirmations = false` must never relax.
    #[must_use]
    pub fn is_unrelaxable(&self) -> bool {
        self.rule_id.as_deref().is_some_and(|id| {
            id.starts_with(HARD_RULE_PREFIX) || id == CREDENTIAL_RULE || id == WINDOW_RULE
        })
    }
}

mod private {
    /// Only this crate can name this type, so only this crate can build a [`super::GatedAction`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Seal;
}

/// An action that went through the safety gate, with the gate's verdict.
///
/// Cannot be constructed outside `skynet-safety`. The executor must only run actions whose
/// verdict is [`VerdictKind::Allow`]; a `Confirm` becomes runnable through
/// [`GatedAction::approve`] after the user said yes.
#[derive(Debug, Clone, PartialEq)]
pub struct GatedAction {
    inner: ActionEnvelope,
    verdict: Verdict,
    simulated: bool,
    _seal: private::Seal,
}

impl GatedAction {
    pub(crate) fn new(inner: ActionEnvelope, verdict: Verdict, simulated: bool) -> Self {
        Self {
            inner,
            verdict,
            simulated,
            _seal: private::Seal,
        }
    }

    /// The gated envelope.
    #[must_use]
    pub fn envelope(&self) -> &ActionEnvelope {
        &self.inner
    }

    /// The gated action.
    #[must_use]
    pub fn action(&self) -> &Action {
        &self.inner.action
    }

    /// The gate's verdict.
    #[must_use]
    pub fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    /// True when the executor may run it now.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        self.verdict.kind == VerdictKind::Allow
    }

    /// Dry-run: the executor must only simulate it (overlay), never touch the OS.
    #[must_use]
    pub fn is_simulated(&self) -> bool {
        self.simulated
    }

    /// Turns a `Confirm` into `Allow` after the user approved it.
    ///
    /// # Errors
    /// Returns the action unchanged when its verdict is not `Confirm` (a `Deny` can never be
    /// approved, and an `Allow` needs no approval).
    pub fn approve(self) -> Result<Self, Box<Self>> {
        if self.verdict.kind != VerdictKind::Confirm {
            return Err(Box::new(self));
        }
        let mut verdict = self.verdict;
        verdict.kind = VerdictKind::Allow;
        verdict.reason = format!("confirmed by the user: {}", verdict.reason);
        Ok(Self::new(self.inner, verdict, self.simulated))
    }
}
