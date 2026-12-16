//! `OpenAI` Realtime API wire format (GA `session.update` with `type: "realtime"`).

use serde_json::{Value, json};

use super::{
    RealtimeConfig, RealtimeEvent, RealtimeInput, parse_arguments, pcm16_bytes, pcm16_from_base64,
};
use crate::b64;

const TRANSCRIBE_MODEL: &str = "gpt-transcribe";
const DEFAULT_VOICE: &str = "marin";

pub(super) fn setup(config: &RealtimeConfig) -> Vec<Value> {
    let tools: Vec<Value> = config
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters
            })
        })
        .collect();
    let mut transcription = json!({ "model": TRANSCRIBE_MODEL });
    if let Some(language) = &config.language {
        transcription["language"] = json!(language);
    }
    vec![json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "instructions": config.instructions,
            "output_modalities": ["audio"],
            "audio": {
                "input": {
                    "format": { "type": "audio/pcm", "rate": 24_000 },
                    "transcription": transcription,
                    "turn_detection": { "type": "server_vad", "create_response": true, "interrupt_response": true }
                },
                "output": {
                    "format": { "type": "audio/pcm", "rate": 24_000 },
                    "voice": config.voice.as_deref().unwrap_or(DEFAULT_VOICE)
                }
            },
            "tools": tools,
            "tool_choice": "auto"
        }
    })]
}

fn screen_item(text: Option<&str>, jpeg: Option<&[u8]>) -> Value {
    let mut content = Vec::new();
    if let Some(text) = text {
        content.push(json!({ "type": "input_text", "text": text }));
    }
    if let Some(jpeg) = jpeg {
        content.push(json!({
            "type": "input_image",
            "image_url": format!("data:image/jpeg;base64,{}", b64::encode(jpeg))
        }));
    }
    json!({
        "type": "conversation.item.create",
        "item": { "type": "message", "role": "user", "content": content }
    })
}

pub(super) fn encode(input: &RealtimeInput) -> Vec<Value> {
    match input {
        RealtimeInput::Audio(samples) => vec![json!({
            "type": "input_audio_buffer.append",
            "audio": b64::encode(&pcm16_bytes(samples))
        })],
        // Added to the conversation only; no response.create, so the model does not answer it.
        RealtimeInput::Screen { text, jpeg } => vec![screen_item(Some(text), jpeg.as_deref())],
        RealtimeInput::ToolResult {
            call_id,
            output,
            jpeg,
            ..
        } => {
            let mut messages = vec![json!({
                "type": "conversation.item.create",
                "item": { "type": "function_call_output", "call_id": call_id, "output": output }
            })];
            if let Some(jpeg) = jpeg {
                messages.push(screen_item(None, Some(jpeg)));
            }
            messages.push(json!({ "type": "response.create" }));
            messages
        }
    }
}

pub(super) fn decode(message: &Value) -> Vec<RealtimeEvent> {
    let text = |key: &str| {
        message
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match message
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "session.updated" => vec![RealtimeEvent::Ready],
        "response.output_audio.delta" => pcm16_from_base64(&text("delta"))
            .map(RealtimeEvent::Audio)
            .into_iter()
            .collect(),
        "response.output_audio_transcript.delta" => {
            vec![RealtimeEvent::ModelTranscript(text("delta"))]
        }
        "conversation.item.input_audio_transcription.completed" => {
            vec![RealtimeEvent::UserTranscript(text("transcript"))]
        }
        "response.function_call_arguments.done" => vec![RealtimeEvent::ToolCall {
            call_id: text("call_id"),
            name: text("name"),
            arguments: parse_arguments(&text("arguments")),
        }],
        "input_audio_buffer.speech_started" => vec![RealtimeEvent::Interrupted],
        "response.done" => vec![RealtimeEvent::TurnDone],
        "error" => vec![RealtimeEvent::Error(
            message
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("unknown realtime error")
                .to_owned(),
        )],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::realtime::ToolDecl;

    fn config() -> RealtimeConfig {
        RealtimeConfig {
            model: "gpt-realtime-2.1".to_owned(),
            instructions: "be brief".to_owned(),
            voice: None,
            language: Some("tr".to_owned()),
            tools: vec![ToolDecl {
                name: "act".to_owned(),
                description: "run lines".to_owned(),
                parameters: json!({"type": "object", "properties": {"lines": {"type": "string"}}}),
            }],
        }
    }

    #[test]
    fn setup_configures_audio_transcription_and_tools() {
        let messages = setup(&config());
        let session = &messages[0]["session"];
        assert_eq!(messages[0]["type"], "session.update");
        assert_eq!(session["type"], "realtime");
        assert_eq!(session["audio"]["input"]["format"]["rate"], 24_000);
        assert_eq!(session["audio"]["input"]["transcription"]["language"], "tr");
        assert_eq!(session["audio"]["output"]["voice"], "marin");
        assert_eq!(session["tools"][0]["type"], "function");
        assert_eq!(session["tools"][0]["name"], "act");
    }

    #[test]
    fn encodes_audio_screens_and_tool_results() {
        let audio = encode(&RealtimeInput::Audio(vec![1, -1]));
        assert_eq!(audio[0]["type"], "input_audio_buffer.append");
        assert_eq!(audio[0]["audio"], "AQD//w==");
        let screen = encode(&RealtimeInput::Screen {
            text: "e1 button".to_owned(),
            jpeg: Some(b"foo".to_vec()),
        });
        assert_eq!(screen.len(), 1, "a screen never asks for a response");
        assert_eq!(
            screen[0]["item"]["content"][1]["image_url"],
            "data:image/jpeg;base64,Zm9v"
        );
        let result = encode(&RealtimeInput::ToolResult {
            call_id: "call_1".to_owned(),
            name: "act".to_owned(),
            output: "ok".to_owned(),
            jpeg: None,
        });
        let kinds: Vec<_> = result
            .iter()
            .map(|m| m["type"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(kinds, ["conversation.item.create", "response.create"]);
        assert_eq!(result[0]["item"]["call_id"], "call_1");
    }

    #[test]
    fn decodes_server_events() {
        let events = |m: Value| decode(&m);
        assert_eq!(
            events(json!({"type": "session.updated"})),
            [RealtimeEvent::Ready]
        );
        assert_eq!(
            events(json!({"type": "response.output_audio.delta", "delta": "AQD//w=="})),
            [RealtimeEvent::Audio(vec![1, -1])]
        );
        assert_eq!(
            events(
                json!({"type": "conversation.item.input_audio_transcription.completed", "transcript": "evet"})
            ),
            [RealtimeEvent::UserTranscript("evet".to_owned())]
        );
        assert_eq!(
            events(
                json!({"type": "response.function_call_arguments.done", "call_id": "c", "name": "act",
                          "arguments": "{\"lines\":\"invoke e4\"}"})
            ),
            [RealtimeEvent::ToolCall {
                call_id: "c".to_owned(),
                name: "act".to_owned(),
                arguments: json!({"lines": "invoke e4"})
            }]
        );
        assert_eq!(
            events(json!({"type": "input_audio_buffer.speech_started"})),
            [RealtimeEvent::Interrupted]
        );
        assert_eq!(
            events(json!({"type": "error", "error": {"message": "bad"}})),
            [RealtimeEvent::Error("bad".to_owned())]
        );
        assert_eq!(events(json!({"type": "rate_limits.updated"})), []);
    }
}
