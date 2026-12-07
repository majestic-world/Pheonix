use super::Agent;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{fmt, sync::Arc};

#[derive(Clone, Debug)]
pub(crate) struct Prompt {
    pub parts: Vec<PromptPart>,
    // Only live skill tokens chosen in the composer, never inferred from message text.
    pub selected_skills: Vec<String>,
}

#[derive(Clone)]
pub(crate) enum PromptPart {
    Text(String),
    Image {
        mime: &'static str,
        bytes: Arc<[u8]>,
    },
}

impl fmt::Debug for PromptPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.debug_tuple("Text").field(text).finish(),
            Self::Image { mime, bytes } => f
                .debug_struct("Image")
                .field("mime", mime)
                .field("len", &bytes.len())
                .finish(),
        }
    }
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self { parts: vec![PromptPart::Text(text)], selected_skills: Vec::new() }
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Prompt {
    pub(super) fn has_images(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, PromptPart::Image { .. }))
    }

    // Called by the protocol worker, never by the composer or history view.
    pub(super) fn into_content(mut self, agent: Agent) -> Value {
        if agent == Agent::Claude
            && let [PromptPart::Text(text)] = self.parts.as_mut_slice()
        {
            return Value::String(std::mem::take(text));
        }
        Value::Array(self.parts.into_iter().map(|part| match part {
            PromptPart::Text(text) => {
                let mut block = json!({"type":"text"});
                block["text"] = Value::String(text);
                if agent == Agent::Codex { block["text_elements"] = Value::Array(Vec::new()); }
                block
            }
            PromptPart::Image { mime, bytes } => match agent {
                Agent::Codex => {
                    let mut url = String::with_capacity(13 + mime.len() + bytes.len().div_ceil(3) * 4);
                    url.push_str("data:");
                    url.push_str(mime);
                    url.push_str(";base64,");
                    STANDARD.encode_string(&*bytes, &mut url);
                    let mut block = json!({"type":"image"});
                    block["url"] = Value::String(url);
                    block
                }
                Agent::Claude => {
                    let mut block = json!({"type":"image", "source":{"type":"base64", "media_type":mime}});
                    block["source"]["data"] = Value::String(STANDARD.encode(&*bytes));
                    block
                }
                Agent::Omp | Agent::OpenCode => {
                    let mut block = json!({"type":"image", "mimeType":mime});
                    block["data"] = Value::String(STANDARD.encode(&*bytes));
                    block
                }
            },
        }).collect())
    }
}

#[cfg(test)]
pub(super) fn mixed_fixture() -> Prompt {
    Prompt {
        parts: vec![
            PromptPart::Text("before".into()),
            PromptPart::Image {
                mime: "image/png",
                bytes: Arc::from([0xfb, 0xff]),
            },
            PromptPart::Text("after".into()),
        ],
        selected_skills: Vec::new(),
    }
}
