//! Risk hook (`docs/06-SAFETY.md` §1 step 5): an async scorer that runs in parallel with
//! streaming. The decider-backed scorer arrives with T1.12; until then [`NoRisk`] is used.

use async_trait::async_trait;
use jarvis_core::ir::ActionEnvelope;

/// Scores how risky an action is, in `0.0..=1.0`.
#[async_trait]
pub trait RiskScorer: Send + Sync {
    /// Returns a risk score, or `None` when the scorer has no opinion.
    async fn score(&self, envelope: &ActionEnvelope, user_task: &str) -> Option<f32>;
}

/// Heuristic scorer that never has an opinion.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoRisk;

#[async_trait]
impl RiskScorer for NoRisk {
    async fn score(&self, _envelope: &ActionEnvelope, _user_task: &str) -> Option<f32> {
        None
    }
}
