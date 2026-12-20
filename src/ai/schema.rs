//! Wire types for the OpenAI-compatible chat API and the strict reply schema.

use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub struct ChatMessage<'a> {
    pub role: &'a str,
    pub content: &'a str,
}

#[derive(Serialize)]
pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: Vec<ChatMessage<'a>>,
    pub temperature: f32,
    pub max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    /// Reasoning models (e.g. DeepSeek) otherwise spend the whole budget on
    /// chain-of-thought and return no content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
}

#[derive(Serialize)]
pub struct ResponseFormat {
    #[serde(rename = "type")]
    pub kind: &'static str,
}

#[derive(Serialize)]
pub struct Reasoning {
    pub effort: &'static str,
}

#[derive(Deserialize)]
pub struct ChatResponse {
    #[serde(default)]
    pub choices: Vec<Choice>,
}

#[derive(Deserialize)]
pub struct Choice {
    pub message: Message,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Deserialize)]
pub struct Message {
    #[serde(default)]
    pub content: Option<String>,
    /// Reasoning models (e.g. DeepSeek) put their chain of thought here.
    #[serde(default)]
    pub reasoning: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct AiReply {
    #[serde(default)]
    pub items: Vec<AiItem>,
    /// Kept for compatibility: the traversal now looks into every folder, so
    /// `need` is only a hint and no longer drives the descent.
    #[serde(default)]
    #[allow(dead_code)]
    pub need: Vec<AiNeed>,
    #[serde(default)]
    #[allow(dead_code)]
    pub summary: Option<String>,
}

#[derive(Deserialize)]
pub struct AiItem {
    pub id: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
pub struct AiNeed {
    pub id: String,
    #[serde(default)]
    pub why: Option<String>,
}

/// Extracts the JSON object from a reply that may be wrapped in prose or fences.
pub fn parse_reply(text: &str) -> Result<AiReply, String> {
    let start = text.find('{').ok_or("the model did not return JSON")?;
    let end = text.rfind('}').ok_or("the model did not return JSON")?;
    if end <= start {
        return Err("the model did not return JSON".into());
    }
    serde_json::from_str(&text[start..=end]).map_err(|e| format!("bad JSON from the model: {e}"))
}
