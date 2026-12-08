//! The read-only traversal: effective listings, strict replies, DFS on demand.

use super::client::Client;
use super::context::{self, NodeInfo, RestInfo};
use super::junk;
use super::review::{Review, ReviewItem};
use super::schema::AiReply;
use super::{AiJob, Level};
use crate::scan::SharedTree;
use crate::settings::Settings;
use crate::tree::Kind;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAX_REQUESTS: usize = 60;
const MAX_NODES: usize = 600;
const MAX_DEPTH: usize = 12;

pub fn run_node(job: Arc<AiJob>, tree: SharedTree, session: usize, node: u32, settings: Settings, ctx: eframe::egui::Context) {
    run(job, tree, session, node, settings, ctx, true);
}

pub fn run_disk(job: Arc<AiJob>, tree: SharedTree, session: usize, settings: Settings, ctx: eframe::egui::Context) {
    let root = tree.read().unwrap().root;
    run(job, tree, session, root, settings, ctx, false);
}

fn run(job: Arc<AiJob>, tree: SharedTree, session: usize, start: u32, settings: Settings, ctx: eframe::egui::Context, node_check: bool) {
    let level = if node_check { Level::Maximum } else { Level::from_str(&settings.ai_level) };
    let client = Client::new(&settings.ai_base_url, &settings.ai_key, &settings.ai_model);
    let mut learned = settings.ai_learned.clone();
    let mut review = Review { session, root: String::new(), items: Vec::new(), finished_at: None };
    let mut requests = 0usize;
    let mut visited = 0usize;
    let mut error: Option<String> = None;

    let (start_kind, root_path) = {
        let t = tree.read().unwrap();
        (t.get(start).kind, t.root_path.clone())
    };
    review.root = context::redact(&root_path);

    // A single file: ask about the file itself.
    if matches!(start_kind, Kind::File | Kind::SmallFiles) {
        let info = {
            let t = tree.read().unwrap();
            context::node_info(&t, start)
        };
        let user = build_prompt(&info, &[], &RestInfo { count: 0, size: 0, top_ext: Vec::new() }, level);
        match client.ask(&system_prompt(), &user) {
            Ok(reply) => {
                requests += 1;
                let mut no_stack = Vec::new();
                apply_reply(&mut review, std::slice::from_ref(&info), &reply, &mut learned, &mut no_stack, 0, true);
            }
            Err(e) => error = Some(e),
        }
        finish(job, review, learned, visited, requests, error, &ctx);
        return;
    }

    let mut stack: Vec<(u32, usize)> = vec![(start, 0)];
    while let Some((node, depth)) = stack.pop() {
        if job.cancel.load(Ordering::Relaxed) {
            error = Some("cancelled".into());
            break;
        }
        if requests >= MAX_REQUESTS || visited >= MAX_NODES {
            break;
        }
        let (info, children, rest) = {
            let t = tree.read().unwrap();
            if !t.is_alive(node) {
                continue;
            }
            let info = context::node_info(&t, node);
            let (children, rest) = context::effective_children(&t, node, level);
            (info, children, rest)
        };

        // Known junk is marked locally; the model only sees the ambiguous rest.
        let mut ask: Vec<NodeInfo> = Vec::new();
        for c in &children {
            if let Some(group) = junk::classify(&c.name, &c.path) {
                if c.kind_enum == Kind::Dir {
                    // Clean the contents, not the folder itself.
                    if depth < MAX_DEPTH {
                        stack.push((c.node, depth + 1));
                    }
                } else {
                    push_item(&mut review, c, group, crate::i18n::tr(junk::reason(&c.name, &c.path)));
                }
            } else if junk::matches_learned(&c.name, &learned) {
                if c.kind_enum == Kind::Dir {
                    if depth < MAX_DEPTH {
                        stack.push((c.node, depth + 1));
                    }
                } else {
                    push_item(&mut review, c, "learned", crate::i18n::tr("Matches a pattern found earlier"));
                }
            } else {
                ask.push(c.clone());
            }
        }

        if !ask.is_empty() {
            let user = build_prompt(&info, &ask, &rest, level);
            match client.ask(&system_prompt(), &user) {
                Ok(reply) => {
                    requests += 1;
                    apply_reply(&mut review, &ask, &reply, &mut learned, &mut stack, depth, false);
                }
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        visited += 1;
        publish(&job, &review, &learned, visited, requests, &info.path, &ctx);
    }
    finish(job, review, learned, visited, requests, error, &ctx);
}

fn push_item(review: &mut Review, c: &NodeInfo, group: &str, reason: &str) {
    review.add(ReviewItem {
        path: c.path.clone(),
        full_path: c.full_path.clone(),
        name: c.name.clone(),
        size: c.size,
        reason: reason.to_string(),
        group: group.to_string(),
    });
}

fn apply_reply(review: &mut Review, ask: &[NodeInfo], reply: &AiReply, learned: &mut Vec<String>, stack: &mut Vec<(u32, usize)>, depth: usize, single: bool) {
    let by_id: std::collections::HashMap<&str, &NodeInfo> = ask.iter().map(|c| (c.id.as_str(), c)).collect();
    for item in &reply.items {
        let Some(c) = by_id.get(item.id.as_str()) else { continue };
        if item.action.eq_ignore_ascii_case("delete") && item.confidence >= 0.5 {
            let group = item.group.clone().unwrap_or_else(|| "other".into());
            if c.kind_enum == Kind::Dir && matches!(group.as_str(), "cache" | "logs" | "temp" | "build" | "trash") {
                // Cache folders are cleaned, not removed.
                if depth < MAX_DEPTH {
                    stack.push((c.node, depth + 1));
                }
            } else {
                push_item(review, c, &group, &item.reason);
                let pattern = junk::pattern_of(&c.name);
                if !learned.contains(&pattern) {
                    learned.push(pattern);
                }
            }
        }
    }
    if !single {
        for need in &reply.need {
            if let Some(c) = by_id.get(need.id.as_str()) {
                if c.kind_enum == Kind::Dir && depth < MAX_DEPTH {
                    stack.push((c.node, depth + 1));
                }
            }
        }
    }
}

fn publish(job: &AiJob, review: &Review, learned: &[String], visited: usize, requests: usize, current: &str, ctx: &eframe::egui::Context) {
    let mut st = job.state.lock().unwrap();
    st.visited = visited;
    st.requests = requests;
    st.found = review.items.len();
    st.current = current.to_string();
    st.review = review.clone();
    st.learned = learned.to_vec();
    drop(st);
    ctx.request_repaint();
}

fn finish(job: Arc<AiJob>, mut review: Review, learned: Vec<String>, visited: usize, requests: usize, error: Option<String>, ctx: &eframe::egui::Context) {
    review.finished_at = Some(std::time::Instant::now());
    let mut st = job.state.lock().unwrap();
    st.running = false;
    st.done = true;
    st.error = error;
    st.visited = visited;
    st.requests = requests;
    st.found = review.items.len();
    st.review = review;
    st.learned = learned;
    drop(st);
    ctx.request_repaint();
}

fn build_prompt(info: &NodeInfo, children: &[NodeInfo], rest: &RestInfo, level: Level) -> String {
    serde_json::json!({
        "mode": if children.is_empty() { "node" } else { "disk" },
        "level": level.as_str(),
        "node": info,
        "children": children,
        "rest": rest,
    })
    .to_string()
}

fn system_prompt() -> String {
    let lang = crate::i18n::lang(crate::i18n::current()).native;
    format!(
        "You are a disk cleanup advisor inside a disk usage app. \
You receive a node and its largest children. Decide which children are safe to delete. \
If children is empty, judge the node itself. \
Answer ONLY with a JSON object, no prose, matching this schema:\n\
{{\"items\":[{{\"id\":\"n12\",\"action\":\"delete|keep|unsure\",\"confidence\":0.0,\"reason\":\"short\",\"group\":\"cache|logs|temp|build|duplicates|old-installer|other\"}}],\
\"need\":[{{\"id\":\"n13\",\"why\":\"short\"}}],\"summary\":\"short\"}}\n\
Rules: use only ids from the provided children; never invent ids; \
mark delete only when the data is clearly regenerable or junk; \
never mark system folders, user documents, photos, videos, source code or personal data; \
if a child needs a closer look, put it in need instead of guessing; \
keep reason under 120 characters; write reason and summary in {lang}."
    )
}
