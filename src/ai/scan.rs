//! The read-only traversal: effective listings, strict replies, best-first descent.

use super::client::Client;
use super::context::{self, NodeInfo, RestInfo};
use super::junk;
use super::review::{Review, ReviewItem};
use super::schema::AiReply;
use super::{AiJob, Level};
use crate::scan::{Progress, SharedTree};
use crate::settings::Settings;
use crate::tree::Kind;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAX_REQUESTS: usize = 60;
const MAX_NODES: usize = 600;
const MAX_DEPTH: usize = 12;

/// A folder waiting to be checked, ordered by size so the biggest space is covered first.
#[derive(PartialEq, Eq)]
struct Pending {
    size: u64,
    node: u32,
    depth: usize,
}

impl Ord for Pending {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.size.cmp(&other.size).then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for Pending {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub fn run_node(job: Arc<AiJob>, tree: SharedTree, progress: Arc<Progress>, session: usize, node: u32, settings: Settings, ctx: eframe::egui::Context) {
    run(job, tree, progress, session, node, settings, ctx, true);
}

pub fn run_disk(job: Arc<AiJob>, tree: SharedTree, progress: Arc<Progress>, session: usize, settings: Settings, ctx: eframe::egui::Context) {
    let root = tree.read().unwrap().root;
    run(job, tree, progress, session, root, settings, ctx, false);
}

fn run(job: Arc<AiJob>, tree: SharedTree, progress: Arc<Progress>, session: usize, start: u32, settings: Settings, ctx: eframe::egui::Context, node_check: bool) {
    let level = if node_check { Level::Maximum } else { Level::from_str(&settings.ai_level) };
    let client = Client::new(&settings.ai_base_url, &settings.ai_key, &settings.ai_model);
    let mut learned = settings.ai_learned.clone();
    let mut review = Review { session, root: String::new(), items: Vec::new(), finished_at: None };
    let mut requests = 0usize;
    let mut visited = 0usize;
    let mut error: Option<String> = None;
    // `SQD_AI_MAX` caps the run for smoke tests; the normal budget is MAX_REQUESTS.
    let max_requests = std::env::var("SQD_AI_MAX").ok().and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or(MAX_REQUESTS);

    // A check started while the scan is still running would walk a partial tree
    // and finish with nothing. Wait for the scan, so the first press always works.
    if !wait_for_scan(&job, &progress, &ctx) {
        finish(job, review, learned, visited, requests, Some("cancelled".into()), &ctx);
        return;
    }

    let (start_kind, root_path, start_size) = {
        let t = tree.read().unwrap();
        (t.get(start).kind, t.root_path.clone(), t.get(start).size)
    };
    review.root = context::redact(&root_path);

    // A single file: ask about the file itself.
    if matches!(start_kind, Kind::File | Kind::SmallFiles) {
        let info = {
            let t = tree.read().unwrap();
            context::node_info(&t, start)
        };
        let user = build_prompt(&info, &[], &RestInfo { count: 0, size: 0, top_ext: Vec::new() }, level, &[]);
        requests += 1;
        match client.ask(&system_prompt(), &user) {
            Ok(reply) => apply_reply(&mut review, std::slice::from_ref(&info), &reply, &mut learned),
            Err(e) => error = Some(e),
        }
        finish(job, review, learned, visited, requests, error, &ctx);
        return;
    }

    // Best-first by size: the largest folders are always looked into, so a check
    // cannot end after one request just because the model returned no `need`.
    let mut pending: BinaryHeap<Pending> = BinaryHeap::new();
    let mut seen: HashSet<u32> = HashSet::new();
    pending.push(Pending { size: start_size, node: start, depth: 0 });
    seen.insert(start);

    while let Some(Pending { node, depth, .. }) = pending.pop() {
        if job.cancel.load(Ordering::Relaxed) {
            error = Some("cancelled".into());
            break;
        }
        if requests >= max_requests || visited >= MAX_NODES {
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

        // Every folder is queued for a closer look; the model only decides what
        // to delete, it does not decide whether the check continues.
        let mut ask: Vec<NodeInfo> = Vec::new();
        for c in &children {
            if c.kind_enum == Kind::Dir {
                if depth < MAX_DEPTH && seen.insert(c.node) {
                    pending.push(Pending { size: c.size, node: c.node, depth: depth + 1 });
                }
                if junk::classify(&c.name, &c.path).is_some() || junk::matches_learned(&c.name, &learned) {
                    // Known junk folder: its contents are cleaned, not the folder itself.
                    continue;
                }
                ask.push(c.clone());
            } else if let Some(group) = junk::classify(&c.name, &c.path) {
                push_item(&mut review, c, group, crate::i18n::tr(junk::reason(&c.name, &c.path)), true);
            } else if junk::matches_learned(&c.name, &learned) {
                push_item(&mut review, c, "learned", crate::i18n::tr("Matches a pattern found earlier"), true);
            } else {
                ask.push(c.clone());
            }
        }

        if !ask.is_empty() {
            let user = build_prompt(&info, &ask, &rest, level, &known_reasons(&review));
            requests += 1;
            match client.ask(&system_prompt(), &user) {
                Ok(reply) => apply_reply(&mut review, &ask, &reply, &mut learned),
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

/// Blocks until the scan that feeds this tree is done. Returns false if the
/// user cancelled either the scan or the check.
fn wait_for_scan(job: &AiJob, progress: &Progress, ctx: &eframe::egui::Context) -> bool {
    if progress.is_done() {
        return true;
    }
    {
        let mut st = job.state.lock().unwrap();
        st.current = crate::i18n::tr("Scanning…").to_string();
    }
    ctx.request_repaint();
    while !progress.is_done() {
        if job.cancel.load(Ordering::Relaxed) || progress.cancelled() {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
    true
}

fn push_item(review: &mut Review, c: &NodeInfo, group: &str, reason: &str, local: bool) {
    review.add(ReviewItem {
        path: c.path.clone(),
        full_path: c.full_path.clone(),
        name: c.name.clone(),
        size: c.size,
        reason: reason.to_string(),
        group: group.to_string(),
        local,
    });
}

/// Existing group labels, so the model reuses them instead of inventing near-duplicates.
fn known_reasons(review: &Review) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    for it in &review.items {
        if !it.local && !it.reason.trim().is_empty() {
            seen.insert(it.reason.clone());
        }
    }
    seen.into_iter().take(24).collect()
}

fn apply_reply(review: &mut Review, ask: &[NodeInfo], reply: &AiReply, learned: &mut Vec<String>) {
    let by_id: HashMap<&str, &NodeInfo> = ask.iter().map(|c| (c.id.as_str(), c)).collect();
    for item in &reply.items {
        let Some(c) = by_id.get(item.id.as_str()) else { continue };
        if item.action.eq_ignore_ascii_case("delete") && item.confidence >= 0.5 {
            let group = item.group.clone().unwrap_or_else(|| "other".into());
            if c.kind_enum == Kind::Dir && matches!(group.as_str(), "cache" | "logs" | "temp" | "build" | "trash") {
                // Cache folders are cleaned, not removed: their contents are already queued.
                continue;
            }
            push_item(review, c, &group, &item.reason, false);
            let pattern = junk::pattern_of(&c.name);
            if !learned.contains(&pattern) {
                learned.push(pattern);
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

fn build_prompt(info: &NodeInfo, children: &[NodeInfo], rest: &RestInfo, level: Level, known: &[String]) -> String {
    serde_json::json!({
        "mode": if children.is_empty() { "node" } else { "disk" },
        "level": level.as_str(),
        "node": info,
        "children": children,
        "rest": rest,
        "known": known,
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
when a child belongs to a group already listed in `known`, copy that exact label into reason instead of inventing a new wording; \
keep reason under 120 characters; write reason and summary in {lang}."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::local;

    /// Live smoke test: scans a folder and sends a few real requests.
    ///
    /// ```text
    /// SQD_AI_LOG=1 SQD_AI_MAX=10 SQD_AI_ROOT="C:\Users\me\AppData\Local" \
    ///   cargo test live_requests_are_logged -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn live_requests_are_logged() {
        let settings = Settings::load();
        if settings.ai_key.trim().is_empty() {
            eprintln!("no AI key configured; skipping");
            return;
        }
        let root = std::env::var("SQD_AI_ROOT").unwrap_or_else(|_| {
            let home = crate::settings::home_dir().unwrap_or_default();
            home.join("AppData/Local").to_string_lossy().into_owned()
        });
        eprintln!("scanning {root}");
        let progress = Arc::new(Progress::default());
        let tree = Arc::new(std::sync::RwLock::new(local::scan_blocking(
            std::path::Path::new(&root),
            crate::scan::ScanLimits::default(),
            progress.clone(),
        )));
        progress.done.store(true, Ordering::Relaxed);
        let ctx = eframe::egui::Context::default();
        let job = crate::ai::start_disk(tree, progress, 0, &settings, ctx);
        while !job.state.lock().unwrap().done {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let st = job.state.lock().unwrap();
        eprintln!("visited={} requests={} found={} error={:?}", st.visited, st.requests, st.found, st.error);
    }
}
