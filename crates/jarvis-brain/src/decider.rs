//! Decider (tier 1) interface and the offline heuristic implementation
//! (`docs/04-MODEL-ADAPTERS.md` §7, `docs/07-BRAIN.md` §7).
//!
//! The model-based implementation is `ModelDecider` (`model_decider.rs`).

use async_trait::async_trait;
use jarvis_core::ir::ActionOutcome;
use jarvis_core::mode::Mode;
use jarvis_core::model::ModelError;
use jarvis_core::obs::Observation;

/// A bounded question the brain asks a fast decider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionQuestion {
    /// Has the user finished saying what they want?
    IsRequestComplete {
        /// Transcript so far.
        partial_transcript: String,
    },
    /// Is the user talking to Jarvis or to someone else?
    IsForMe {
        /// Transcript.
        transcript: String,
    },
    /// Did the task actually succeed?
    IsGoalMet {
        /// The user's task.
        task: String,
    },
    /// How risky is this action for this task? 0.0..=1.0.
    RiskScore {
        /// Canonical action line.
        action_line: String,
        /// The user's task.
        task: String,
    },
    /// Which element matches a description?
    PickElement {
        /// What to find.
        description: String,
    },
}

/// A decider's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Yes / met.
    Yes,
    /// No, with a short reason.
    No(String),
    /// The decider cannot answer.
    Unknown,
    /// A risk score in 0.0..=1.0.
    Score(f32),
    /// The element that matches a description (`PickElement`).
    Element(jarvis_core::ir::ElRef),
}

/// What the decider may look at.
#[derive(Debug, Clone)]
pub struct DecisionContext {
    /// The user's task.
    pub task: String,
    /// Execution mode.
    pub mode: Mode,
    /// The newest observation.
    pub observation: Observation,
    /// Outcome of the last executed action.
    pub last_outcome: Option<ActionOutcome>,
}

/// A fast, bounded question answerer (`HeuristicDecider`, `ModelDecider`, ...).
#[async_trait]
pub trait Decider: Send + Sync {
    /// Answers `question` using `ctx`.
    ///
    /// # Errors
    /// Returns [`ModelError`] when a model-backed decider cannot answer; callers fall back
    /// to the heuristic.
    async fn decide(
        &self,
        question: DecisionQuestion,
        ctx: DecisionContext,
    ) -> Result<Decision, ModelError>;
}

/// Offline rules; always available, no network.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeuristicDecider;

#[async_trait]
impl Decider for HeuristicDecider {
    async fn decide(
        &self,
        question: DecisionQuestion,
        ctx: DecisionContext,
    ) -> Result<Decision, ModelError> {
        match question {
            DecisionQuestion::IsGoalMet { .. } => Ok(match ctx.last_outcome {
                Some(ActionOutcome::Ok | ActionOutcome::Simulated) => Decision::Yes,
                Some(ActionOutcome::Stale) => {
                    Decision::No("the last action did not reach its element".to_owned())
                }
                Some(ActionOutcome::Refused(reason)) => {
                    Decision::No(format!("the last action was refused: {reason}"))
                }
                Some(ActionOutcome::Error(reason)) => {
                    Decision::No(format!("the last action failed: {reason}"))
                }
                None => Decision::No("no action was taken".to_owned()),
            }),
            DecisionQuestion::IsRequestComplete { partial_transcript } => {
                let trimmed = partial_transcript.trim_end();
                let complete = trimmed.ends_with(['.', '?', '!'])
                    || trimmed.chars().count() >= 40
                    || trimmed.to_lowercase().ends_with("lütfen");
                Ok(if complete {
                    Decision::Yes
                } else {
                    Decision::No("the sentence may still be going".to_owned())
                })
            }
            DecisionQuestion::IsForMe { .. } => Ok(Decision::Yes),
            DecisionQuestion::RiskScore { .. } => Ok(Decision::Score(0.0)),
            DecisionQuestion::PickElement { .. } => Ok(Decision::Unknown),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jarvis_core::ir::ObsId;
    use jarvis_core::obs::UiTree;

    fn ctx(outcome: Option<ActionOutcome>) -> DecisionContext {
        DecisionContext {
            task: "x".to_owned(),
            mode: Mode::Background,
            observation: Observation::new(ObsId(1), Mode::Background, UiTree::default()),
            last_outcome: outcome,
        }
    }

    #[tokio::test]
    async fn heuristic_goal_check_uses_the_last_outcome() {
        let decider = HeuristicDecider;
        let question = DecisionQuestion::IsGoalMet {
            task: "x".to_owned(),
        };
        assert_eq!(
            decider
                .decide(question.clone(), ctx(Some(ActionOutcome::Ok)))
                .await
                .expect("ok"),
            Decision::Yes
        );
        assert!(matches!(
            decider
                .decide(question, ctx(Some(ActionOutcome::Stale)))
                .await
                .expect("stale"),
            Decision::No(_)
        ));
    }
}
