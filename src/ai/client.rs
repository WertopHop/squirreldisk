//! Blocking OpenRouter / OpenAI-compatible chat client.

use super::schema::{AiReply, ChatMessage, ChatRequest, ChatResponse, Reasoning, ResponseFormat};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

pub struct Client {
    agent: ureq::Agent,
    base: String,
    key: String,
    model: String,
    /// `SQD_AI_LOG=1` appends every request and reply to `ai.log` in the config folder.
    log: bool,
    seq: AtomicUsize,
}

impl Client {
    pub fn new(base: &str, key: &str, model: &str) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(120)))
            .user_agent(concat!("SquirrelDisk/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        let log = std::env::var_os("SQD_AI_LOG").is_some_and(|v| v != "0");
        Client {
            agent,
            base: base.trim_end_matches('/').to_string(),
            key: key.to_string(),
            model: model.to_string(),
            log,
            seq: AtomicUsize::new(0),
        }
    }

    pub fn ask(&self, system: &str, user: &str) -> Result<AiReply, String> {
        let n = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        // Log before sending, so a hung or killed request still leaves a trace.
        if self.log {
            self.log_request(n, system, user);
        }
        let body = ChatRequest {
            model: &self.model,
            messages: vec![ChatMessage { role: "system", content: system }, ChatMessage { role: "user", content: user }],
            temperature: 0.0,
            max_tokens: 10000,
            response_format: Some(ResponseFormat { kind: "json_object" }),
            reasoning: Some(Reasoning { effort: "low" }),
        };
        let (result, raw) = match self.post(&body) {
            Ok(text) => (super::schema::parse_reply(&text), Some(text)),
            // Some providers reject `response_format` or `reasoning`; retry once without them.
            Err(e) if e.contains("response_format") || e.contains("400") => {
                let body = ChatRequest { response_format: None, reasoning: None, ..body };
                match self.post(&body) {
                    Ok(text) => (super::schema::parse_reply(&text), Some(text)),
                    Err(e) => (Err(e), None),
                }
            }
            Err(e) => (Err(e), None),
        };
        if self.log {
            self.log_reply(n, raw.as_deref(), &result);
        }
        result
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
        let choice = parsed.choices.into_iter().next().ok_or_else(|| "the model returned no choices".to_string())?;
        match choice.message.content {
            Some(c) if !c.trim().is_empty() => Ok(c),
            _ => {
                let why = if choice.message.reasoning.is_some() {
                    "the model used all tokens for reasoning; raise max_tokens"
                } else {
                    "the model returned an empty reply"
                };
                Err(format!("{why} (finish_reason: {})", choice.finish_reason.unwrap_or_default()))
            }
        }
    }

    fn log_request(&self, n: usize, system: &str, user: &str) {
        let Some(dir) = crate::settings::config_dir() else { return };
        let _ = std::fs::create_dir_all(&dir);
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("ai.log")) else { return };
        use std::io::Write;
        let _ = writeln!(f, "\n===== request #{n} =====");
        let _ = writeln!(f, "--- system ---\n{system}");
        let _ = writeln!(f, "--- user ---\n{user}");
    }

    fn log_reply(&self, n: usize, raw: Option<&str>, result: &Result<AiReply, String>) {
        let Some(dir) = crate::settings::config_dir() else { return };
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("ai.log")) else { return };
        use std::io::Write;
        match result {
            Ok(r) => {
                let _ = writeln!(f, "--- reply #{n} ---\n{}", raw.unwrap_or(""));
                let _ = writeln!(f, "parsed: {} items, {} need", r.items.len(), r.need.len());
            }
            Err(e) => {
                let _ = writeln!(f, "--- error #{n} ---\n{e}");
            }
        }
    }
}
