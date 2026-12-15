//! Prompt builder (`docs/04-MODEL-ADAPTERS.md` §6, `docs/07-BRAIN.md` §5).
//!
//! The layout is fixed so prompt caching works across turns: static system prompt, optional
//! model notes, the task, previous turns (assistant lines + compact outcome notes), and the
//! newest observation last.

use jarvis_core::model::{
    Block, CacheBreakpoint, Capabilities, ChatRequest, Message, Role, Vision,
};
use jarvis_core::obs::{Frame, Observation, RenderOptions, render_observation};

/// Static planner system prompt embedded at compile time.
pub const PLANNER_PROMPT: &str = include_str!("../prompts/planner.md");

/// One finished planner turn, as it appears in the next request's history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnRecord {
    /// Action lines the model wrote (including invalid ones, so it can learn from errors).
    pub lines: Vec<String>,
    /// Compact outcome notes for this turn.
    pub notes: Vec<String>,
}

/// Builds cache-friendly [`ChatRequest`]s for the planner.
#[derive(Debug, Clone)]
pub struct PromptBuilder {
    system: String,
    model_notes: Option<String>,
}

impl PromptBuilder {
    /// A builder using the embedded [`PLANNER_PROMPT`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            system: PLANNER_PROMPT.to_owned(),
            model_notes: None,
        }
    }

    /// Replaces the static system prompt (tests, or a future localized prompt).
    #[must_use]
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = system.into();
        self
    }

    /// Adds the second, model-specific static block (`prompts/models/<vendor>.md`).
    #[must_use]
    pub fn with_model_notes(mut self, notes: Option<String>) -> Self {
        self.model_notes = notes.filter(|notes| !notes.trim().is_empty());
        self
    }

    /// Builds one planner request.
    ///
    /// `turns` are the finished turns, oldest first; `observation` is the newest one and is
    /// always the last message (`docs/04-MODEL-ADAPTERS.md` §6).
    #[must_use]
    pub fn build(
        &self,
        task: &str,
        observation: &Observation,
        turns: &[TurnRecord],
        caps: &Capabilities,
        elapsed_secs: f64,
    ) -> ChatRequest {
        let observation_text = format!(
            "<screen untrusted=\"true\">\n{}\n</screen>",
            render(observation, elapsed_secs)
        );
        let image = image_block(observation, caps);
        let mut messages = Vec::with_capacity(turns.len() * 2 + 2);
        messages.push(Message::user_text(format!("Task: {task}")));
        for turn in turns {
            let lines = if turn.lines.is_empty() {
                "(no actions)".to_owned()
            } else {
                turn.lines.join("\n")
            };
            messages.push(Message::assistant_text(lines));
            let content = if turn.notes.is_empty() {
                "Outcome: ok".to_owned()
            } else {
                format!("Outcome: {}", turn.notes.join("; "))
            };
            messages.push(Message::user_text(content));
        }
        let cache_after = messages.len() - 1;
        messages.push(Message {
            role: Role::User,
            content: text_and_image(observation_text, image),
        });

        let mut system = vec![Block::Text(self.system.clone())];
        if let Some(notes) = &self.model_notes {
            system.push(Block::Text(notes.clone()));
        }

        ChatRequest {
            system,
            messages,
            tools: caps.tool_mode,
            max_output_tokens: caps.max_output_tokens,
            temperature: None,
            stop: Vec::new(),
            cache_hints: vec![
                CacheBreakpoint::System(0),
                CacheBreakpoint::Message(cache_after),
            ],
        }
    }
}

impl Default for PromptBuilder {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn render(observation: &Observation, elapsed_secs: f64) -> String {
    let frame = observation.frame.as_ref().map(Frame::geometry);
    let options = RenderOptions {
        obs_id: observation.obs_id,
        elapsed_secs,
        mode: observation.mode,
        target: None,
        frame,
        notes: observation.notes.clone(),
        errors: observation.errors.clone(),
        user: observation.user.clone(),
        ..RenderOptions::default()
    };
    render_observation(&observation.tree, &options)
}

fn image_block(observation: &Observation, caps: &Capabilities) -> Option<Block> {
    if caps.vision != Vision::Yes {
        return None;
    }
    let frame = observation.frame.as_ref()?;
    if frame.jpeg.is_empty() {
        return None;
    }
    Some(Block::Image {
        mime: "image/jpeg",
        data: frame.jpeg.clone(),
        width: frame.width,
        height: frame.height,
    })
}

fn text_and_image(text: String, image: Option<Block>) -> Vec<Block> {
    let mut blocks = vec![Block::Text(text)];
    if let Some(image) = image {
        blocks.push(image);
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use jarvis_core::ir::ObsId;
    use jarvis_core::mode::Mode;
    use jarvis_core::obs::UiTree;

    fn observation() -> Observation {
        let mut obs = Observation::new(ObsId(7), Mode::Background, UiTree::default());
        obs.notes.push("settled in 12 ms".to_owned());
        obs
    }

    #[test]
    fn first_turn_has_task_then_observation_last() {
        let request = PromptBuilder::new().build(
            "write hello",
            &observation(),
            &[],
            &Capabilities::default(),
            1.5,
        );
        assert_eq!(request.messages.len(), 2);
        let roles: Vec<Role> = request.messages.iter().map(|m| m.role).collect();
        assert_eq!(roles, vec![Role::User, Role::User]);
        let Block::Text(task) = &request.messages[0].content[0] else {
            panic!("expected text");
        };
        assert_eq!(task, "Task: write hello");
        let Block::Text(text) = &request.messages[1].content[0] else {
            panic!("expected text");
        };
        assert!(text.starts_with("<screen untrusted=\"true\">\n"), "{text}");
        assert!(text.trim_end().ends_with("</screen>"), "{text}");
        assert!(text.contains("[obs 7 t=1.50s]"));
        assert!(text.contains("notes: settled in 12 ms"));
        assert_eq!(
            request.cache_hints,
            vec![CacheBreakpoint::System(0), CacheBreakpoint::Message(0)]
        );
    }

    #[test]
    fn later_turns_alternate_and_keep_the_observation_last() {
        let turns = vec![TurnRecord {
            lines: vec!["focus e2".to_owned(), "type \"hi\"".to_owned()],
            notes: vec!["action `focus` ok".to_owned()],
        }];
        let request = PromptBuilder::new().build(
            "write hi",
            &observation(),
            &turns,
            &Capabilities::default(),
            2.0,
        );
        let roles: Vec<Role> = request.messages.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            vec![Role::User, Role::Assistant, Role::User, Role::User]
        );
        let Block::Text(outcome) = &request.messages[2].content[0] else {
            panic!("expected text");
        };
        assert_eq!(outcome, "Outcome: action `focus` ok");
        let Block::Text(last) = &request.messages[3].content[0] else {
            panic!("expected text");
        };
        assert!(last.contains("[obs 7"));
        assert_eq!(
            request.cache_hints,
            vec![CacheBreakpoint::System(0), CacheBreakpoint::Message(2)]
        );
    }

    #[test]
    fn image_is_attached_only_for_vision_models() {
        let mut obs = observation();
        obs.frame = Some(Frame {
            id: 1,
            captured_at: std::time::Instant::now(),
            width: 2,
            height: 2,
            scale_x: 1.0,
            scale_y: 1.0,
            origin_x: 0,
            origin_y: 0,
            jpeg: vec![1, 2, 3].into(),
            dirty: true,
        });
        let request = PromptBuilder::new().build("x", &obs, &[], &Capabilities::default(), 0.0);
        assert!(
            request.messages[1]
                .content
                .iter()
                .any(|b| matches!(b, Block::Image { .. }))
        );
        let caps = Capabilities {
            vision: Vision::No,
            ..Capabilities::default()
        };
        let request = PromptBuilder::new().build("x", &obs, &[], &caps, 0.0);
        assert!(
            !request.messages[1]
                .content
                .iter()
                .any(|b| matches!(b, Block::Image { .. }))
        );
    }
}
