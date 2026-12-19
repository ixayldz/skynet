//! Gemini Live API wire format (`BidiGenerateContent` setup / realtimeInput / toolResponse).

use serde_json::{Value, json};

use super::{RealtimeConfig, RealtimeEvent, RealtimeInput, pcm16_bytes, pcm16_from_base64};
use crate::b64;

pub(super) fn setup(config: &RealtimeConfig) -> Vec<Value> {
    let declarations: Vec<Value> = config
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters
            })
        })
        .collect();
    let mut generation = json!({ "responseModalities": ["AUDIO"] });
    if let Some(voice) = &config.voice {
        generation["speechConfig"] = json!({
            "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": voice } }
        });
    }
    let model = if config.model.starts_with("models/") {
        config.model.clone()
    } else {
        format!("models/{}", config.model)
    };
    let mut setup = json!({
        "model": model,
        "generationConfig": generation,
        "systemInstruction": { "parts": [{ "text": config.instructions }] },
        "inputAudioTranscription": {},
        "outputAudioTranscription": {}
    });
    if !declarations.is_empty() {
        setup["tools"] = json!([{ "functionDeclarations": declarations }]);
    }
    vec![json!({ "setup": setup })]
}

fn frame(jpeg: &[u8]) -> Value {
    json!({ "realtimeInput": { "video": { "data": b64::encode(jpeg), "mimeType": "image/jpeg" } } })
}

pub(super) fn encode(input: &RealtimeInput) -> Vec<Value> {
    match input {
        RealtimeInput::Audio(samples) => vec![json!({
            "realtimeInput": { "audio": {
                "data": b64::encode(&pcm16_bytes(samples)),
                "mimeType": "audio/pcm;rate=16000"
            } }
        })],
        // Context without a turn: `turnComplete: false` does not ask for a reply.
        RealtimeInput::Screen { text, jpeg } => {
            let mut messages = vec![json!({
                "clientContent": {
                    "turns": [{ "role": "user", "parts": [{ "text": text }] }],
                    "turnComplete": false
                }
            })];
            if let Some(jpeg) = jpeg {
                messages.push(frame(jpeg));
            }
            messages
        }
        RealtimeInput::ToolResult {
            call_id,
            name,
            output,
            jpeg,
        } => {
            let mut messages = Vec::new();
            if let Some(jpeg) = jpeg {
                messages.push(frame(jpeg));
            }
            messages.push(json!({
                "toolResponse": { "functionResponses": [{
                    "id": call_id,
                    "name": name,
                    "response": { "output": output }
                }] }
            }));
            messages
        }
    }
}

pub(super) fn decode(message: &Value) -> Vec<RealtimeEvent> {
    let mut events = Vec::new();
    if message.get("setupComplete").is_some() {
        events.push(RealtimeEvent::Ready);
    }
    if let Some(content) = message.get("serverContent") {
        if let Some(text) = content
            .pointer("/inputTranscription/text")
            .and_then(Value::as_str)
        {
            events.push(RealtimeEvent::UserTranscript(text.to_owned()));
        }
        if content.get("interrupted").and_then(Value::as_bool) == Some(true) {
            events.push(RealtimeEvent::Interrupted);
        }
        if let Some(parts) = content
            .pointer("/modelTurn/parts")
            .and_then(Value::as_array)
        {
            for part in parts {
                let Some(data) = part.get("inlineData") else {
                    continue;
                };
                let is_audio = data
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .is_some_and(|mime| mime.starts_with("audio/pcm"));
                if let (true, Some(samples)) = (
                    is_audio,
                    data.get("data")
                        .and_then(Value::as_str)
                        .and_then(pcm16_from_base64),
                ) {
                    events.push(RealtimeEvent::Audio(samples));
                }
            }
        }
        if let Some(text) = content
            .pointer("/outputTranscription/text")
            .and_then(Value::as_str)
        {
            events.push(RealtimeEvent::ModelTranscript(text.to_owned()));
        }
        if content.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            events.push(RealtimeEvent::TurnDone);
        }
    }
    if let Some(calls) = message
        .pointer("/toolCall/functionCalls")
        .and_then(Value::as_array)
    {
        for call in calls {
            events.push(RealtimeEvent::ToolCall {
                call_id: call
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                name: call
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                arguments: call.get("args").cloned().unwrap_or_else(|| json!({})),
            });
        }
    }
    if let Some(left) = go_away(message) {
        events.push(RealtimeEvent::Reconnecting {
            time_left: Some(left),
        });
    }
    if let Some(error) = message.pointer("/error/message").and_then(Value::as_str) {
        events.push(RealtimeEvent::Error(error.to_owned()));
    }
    events
}

/// `goAway.timeLeft` (or a plain placeholder) when the server asks to reconnect.
fn go_away(message: &Value) -> Option<String> {
    let go = message.get("goAway")?;
    let left = match go.get("timeLeft") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(Value::Number(number)) => format!("{number}s"),
        _ => "a few seconds".to_owned(),
    };
    Some(left)
}

/// New resumption handle from `sessionResumptionUpdate` when the session is resumable.
pub(super) fn resumption_handle(message: &Value) -> Option<String> {
    let update = message.get("sessionResumptionUpdate")?;
    if update.get("resumable").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    update
        .get("newHandle")
        .and_then(Value::as_str)
        .filter(|handle| !handle.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::realtime::ToolDecl;

    #[test]
    fn setup_names_the_model_tools_and_transcription() {
        let config = RealtimeConfig {
            model: "gemini-3.8-live".to_owned(),
            instructions: "be brief".to_owned(),
            voice: Some("Puck".to_owned()),
            language: None,
            tools: vec![ToolDecl {
                name: "act".to_owned(),
                description: "run lines".to_owned(),
                parameters: json!({"type": "object"}),
            }],
        };
        let setup = &setup(&config)[0]["setup"];
        assert_eq!(setup["model"], "models/gemini-3.8-live");
        assert_eq!(setup["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(
            setup["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Puck"
        );
        assert_eq!(setup["tools"][0]["functionDeclarations"][0]["name"], "act");
        assert!(setup["inputAudioTranscription"].is_object());
    }

    #[test]
    fn encodes_audio_screens_and_tool_results() {
        let audio = encode(&RealtimeInput::Audio(vec![1, -1]));
        assert_eq!(
            audio[0]["realtimeInput"]["audio"]["mimeType"],
            "audio/pcm;rate=16000"
        );
        assert_eq!(audio[0]["realtimeInput"]["audio"]["data"], "AQD//w==");
        let screen = encode(&RealtimeInput::Screen {
            text: "e1".to_owned(),
            jpeg: Some(b"foo".to_vec()),
        });
        assert_eq!(screen[0]["clientContent"]["turnComplete"], false);
        assert_eq!(screen[1]["realtimeInput"]["video"]["data"], "Zm9v");
        let result = encode(&RealtimeInput::ToolResult {
            call_id: "c1".to_owned(),
            name: "act".to_owned(),
            output: "ok".to_owned(),
            jpeg: None,
        });
        assert_eq!(
            result[0]["toolResponse"]["functionResponses"][0]["id"],
            "c1"
        );
        assert_eq!(
            result[0]["toolResponse"]["functionResponses"][0]["response"]["output"],
            "ok"
        );
    }

    #[test]
    fn decodes_server_messages() {
        assert_eq!(
            decode(&json!({"setupComplete": {}})),
            [RealtimeEvent::Ready]
        );
        let content = json!({"serverContent": {
            "inputTranscription": {"text": "evet"},
            "modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": "AQD//w=="}}]},
            "outputTranscription": {"text": "Tamam"},
            "turnComplete": true
        }});
        assert_eq!(
            decode(&content),
            [
                RealtimeEvent::UserTranscript("evet".to_owned()),
                RealtimeEvent::Audio(vec![1, -1]),
                RealtimeEvent::ModelTranscript("Tamam".to_owned()),
                RealtimeEvent::TurnDone
            ]
        );
        assert_eq!(
            decode(&json!({"serverContent": {"interrupted": true}})),
            [RealtimeEvent::Interrupted]
        );
        assert_eq!(
            decode(
                &json!({"toolCall": {"functionCalls": [{"id": "c1", "name": "act", "args": {"lines": "invoke e4"}}]}})
            ),
            [RealtimeEvent::ToolCall {
                call_id: "c1".to_owned(),
                name: "act".to_owned(),
                arguments: json!({"lines": "invoke e4"})
            }]
        );
    }

    #[test]
    fn go_away_and_resumption_updates_are_recognized() {
        assert_eq!(
            decode(&json!({"goAway": {"timeLeft": "30s"}})),
            [RealtimeEvent::Reconnecting {
                time_left: Some("30s".to_owned())
            }]
        );
        assert_eq!(
            decode(&json!({"goAway": {}})),
            [RealtimeEvent::Reconnecting {
                time_left: Some("a few seconds".to_owned())
            }]
        );
        assert_eq!(
            resumption_handle(
                &json!({"sessionResumptionUpdate": {"resumable": true, "newHandle": "h1"}})
            ),
            Some("h1".to_owned())
        );
        assert_eq!(
            resumption_handle(
                &json!({"sessionResumptionUpdate": {"resumable": false, "newHandle": "h1"}})
            ),
            None
        );
        assert_eq!(
            decode(&json!({"setupComplete": {}})),
            [RealtimeEvent::Ready]
        );
    }
}
