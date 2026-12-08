//! Blocking OpenRouter / OpenAI-compatible chat client.

use super::schema::{AiReply, ChatMessage, ChatRequest, ChatResponse, ResponseFormat};
use std::time::Duration;

pub struct Client {
    agent: ureq::Agent,
    base: String,
    key: String,
    model: String,
}

impl Client {
    pub fn new(base: &str, key: &str, model: &str) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(120)))
            .user_agent(concat!("SquirrelDisk/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Client {
            agent,
            base: base.trim_end_matches('/').to_string(),
            key: key.to_string(),
            model: model.to_string(),
        }
    }

    pub fn ask(&self, system: &str, user: &str) -> Result<AiReply, String> {
        let body = ChatRequest {
            model: &self.model,
            messages: vec![ChatMessage { role: "system", content: system }, ChatMessage { role: "user", content: user }],
            temperature: 0.0,
            max_tokens: 1500,
            response_format: Some(ResponseFormat { kind: "json_object" }),
        };
        match self.post(&body) {
            Ok(text) => super::schema::parse_reply(&text),
            // Some providers reject `response_format`; retry once without it.
            Err(e) if e.contains("response_format") || e.contains("400") => {
                let body = ChatRequest { response_format: None, ..body };
                let text = self.post(&body)?;
                super::schema::parse_reply(&text)
            }
            Err(e) => Err(e),
        }
    }

    fn post(&self, body: &ChatRequest<'_>) -> Result<String, String> {
        let url = format!("{}/chat/completions", self.base);
        let mut resp = self
            .agent
            .post(&url)
            .header("Authorization", &format!("Bearer {}", self.key))
            .header("Content-Type", "application/json")
            .header("HTTP-Referer", "https://github.com/adileo/squirreldisk")
            .header("X-Title", "SquirrelDisk")
            .send_json(body)
            .map_err(|e| e.to_string())?;
        let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
        let parsed: ChatResponse = serde_json::from_str(&text).map_err(|e| format!("bad response: {e}"))?;
        parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .ok_or_else(|| "the model returned an empty reply".to_string())
    }
}
