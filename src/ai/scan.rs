//! The read-only traversal: batched two-level snapshots, strict replies, best-first descent.

use super::client::Client;
use super::context::{self, NodeInfo, PromptNode, RestInfo};
use super::junk;
use super::review::{Review, ReviewItem};
use super::schema::AiReply;
use super::{AiJob, Level};
use crate::scan::{Progress, SharedTree};
use crate::settings::Settings;
use crate::tree::{Kind, Tree};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAX_REQUESTS: usize = 60;
const MAX_NODES: usize = 600;
const MAX_DEPTH: usize = 12;
/// Upper bound for one user message (~10k tokens at ~3.5 chars per token).
const MAX_PROMPT_CHARS: usize = 35_000;
/// Hard cap on items in one request, so a huge folder cannot blow the budget.
const MAX_ITEMS: usize = 400;
/// Nodes (each with a two-level subtree) per request.
const MAX_NODES_PER_REQUEST: usize = 6;
/// Direct children per node in the prompt.
const MAX_CHILDREN: usize = 24;
/// Grandchildren per child in the prompt.
const MAX_GRANDCHILDREN: usize = 8;
/// Largest grandchildren queued for a deeper look even if the model asks for none.
const FALLBACK_GRANDCHILDREN: usize = 2;

/// A folder waiting to be checked, ordered by size so the biggest space is covered first.
#[derive(Clone, Copy, PartialEq, Eq)]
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

/// Character/item budget for one request, filled greedily by size.
#[derive(Clone, Copy)]
struct Budget {
    chars: usize,
    items: usize,
}

impl Budget {
    fn new() -> Budget {
        Budget { chars: 0, items: 0 }
    }
    fn fits(&self, chars: usize) -> bool {
        self.chars + chars <= MAX_PROMPT_CHARS && self.items < MAX_ITEMS
    }
    fn add(&mut self, chars: usize) {
        self.chars += chars;
        self.items += 1;
    }
}

/// Approximate serialized size of one item without its children.
fn item_chars(n: &PromptNode) -> usize {
    n.name.len() + 72
}

/// Folds children dropped by the budget back into the overflow summary.
fn add_to_rest(rest: &mut RestInfo, items: &[NodeInfo]) {
    rest.count += items.len();
    rest.size += items.iter().map(|c| c.size).sum::<u64>();
    let mut exts: HashMap<String, u64> = rest.top_ext.iter().cloned().collect();
    for c in items {
        let key = c.ext.clone().unwrap_or_else(|| if c.kind_enum == Kind::Dir { "dir".into() } else { "other".into() });
        *exts.entry(key).or_default() += c.size;
    }
    let mut v: Vec<(String, u64)> = exts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.truncate(6);
    rest.top_ext = v;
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
        let user = build_prompt(&[context::prompt_node(&info)], level, &[]);
        requests += 1;
        match client.ask(&system_prompt(), &user) {
            Ok(reply) => {
                let mut meta = HashMap::new();
                meta.insert(info.id.clone(), (info.clone(), 0));
                let mut pending = BinaryHeap::new();
                let mut seen = HashSet::new();
                apply_reply(&mut review, &reply, &mut learned, &meta, &mut pending, &mut seen);
            }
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

    while !pending.is_empty() && requests < max_requests && visited < MAX_NODES {
        if job.cancel.load(Ordering::Relaxed) {
            error = Some("cancelled".into());
            break;
        }

        // Fill one request with as many nodes (each with a two-level subtree)
        // as fit in the budget.
        let mut batch: Vec<PromptNode> = Vec::new();
        let mut meta: HashMap<String, (NodeInfo, usize)> = HashMap::new();
        let mut budget = Budget::new();
        let mut current = String::new();
        {
            let t = tree.read().unwrap();
            while let Some(&Pending { node, depth, .. }) = pending.peek() {
                if batch.len() >= MAX_NODES_PER_REQUEST {
                    break;
                }
                if !budget.fits(200) && !batch.is_empty() {
                    break;
                }
                pending.pop();
                if !t.is_alive(node) {
                    continue;
                }
                let before = budget;
                match build_subtree(&t, node, depth, level, &mut budget, &mut review, &mut learned, &mut pending, &mut seen, &mut meta) {
                    Some(pn) => {
                        if current.is_empty() {
                            current = pn.name.clone();
                        }
                        batch.push(pn);
                        visited += 1;
                    }
                    None => {
                        budget = before;
                        visited += 1;
                    }
                }
            }
        }

        if batch.is_empty() {
            break;
        }

        let user = build_prompt(&batch, level, &known_reasons(&review));
        requests += 1;
        match client.ask(&system_prompt(), &user) {
            Ok(reply) => apply_reply(&mut review, &reply, &mut learned, &meta, &mut pending, &mut seen),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
        publish(&job, &review, &learned, visited, requests, &current, &ctx);
    }
    finish(job, review, learned, visited, requests, error, &ctx);
}

/// Builds a two-level snapshot of `id`: the node, its largest children, and
/// each child's largest children. Anything over the budget is folded into a
/// per-level `rest` summary. Returns `None` when there is nothing to ask about.
#[allow(clippy::too_many_arguments)]
fn build_subtree(
    t: &Tree,
    id: u32,
    depth: usize,
    level: Level,
    budget: &mut Budget,
    review: &mut Review,
    learned: &mut Vec<String>,
    pending: &mut BinaryHeap<Pending>,
    seen: &mut HashSet<u32>,
    meta: &mut HashMap<String, (NodeInfo, usize)>,
) -> Option<PromptNode> {
    let info = context::node_info(t, id);
    let (kids, mut rest) = context::effective_children(t, id, level);
    let mut node = context::prompt_node(&info);
    let mut dropped: Vec<NodeInfo> = Vec::new();
    let mut asked = 0usize;
    let mut fallback = 0usize;

    for c in kids {
        if let Some(group) = junk::classify(&c.name, &c.path) {
            if c.kind_enum == Kind::Dir {
                if depth + 1 < MAX_DEPTH && seen.insert(c.node) {
                    pending.push(Pending { size: c.size, node: c.node, depth: depth + 1 });
                }
            } else {
                push_item(review, &c, group, crate::i18n::tr(junk::reason(&c.name, &c.path)), true);
            }
            continue;
        }
        if junk::matches_learned(&c.name, &learned) {
            if c.kind_enum == Kind::Dir {
                if depth + 1 < MAX_DEPTH && seen.insert(c.node) {
                    pending.push(Pending { size: c.size, node: c.node, depth: depth + 1 });
                }
            } else {
                push_item(review, &c, "learned", crate::i18n::tr("Matches a pattern found earlier"), true);
            }
            continue;
        }

        let mut child = context::prompt_node(&c);
        let base = item_chars(&child);
        if node.children.len() >= MAX_CHILDREN || !budget.fits(base) {
            dropped.push(c);
            continue;
        }
        budget.add(base);
        asked += 1;
        meta.insert(child.id.clone(), (c.clone(), depth + 1));

        if c.kind_enum == Kind::Dir && depth + 1 < MAX_DEPTH {
            let (gk, mut grest) = context::effective_children(t, c.node, level);
            let mut gdropped: Vec<NodeInfo> = Vec::new();
            for g in gk {
                if let Some(group) = junk::classify(&g.name, &g.path) {
                    if g.kind_enum == Kind::Dir {
                        if depth + 2 < MAX_DEPTH && seen.insert(g.node) {
                            pending.push(Pending { size: g.size, node: g.node, depth: depth + 2 });
                        }
                    } else {
                        push_item(review, &g, group, crate::i18n::tr(junk::reason(&g.name, &g.path)), true);
                    }
                    continue;
                }
                if junk::matches_learned(&g.name, &learned) {
                    if g.kind_enum == Kind::Dir {
                        if depth + 2 < MAX_DEPTH && seen.insert(g.node) {
                            pending.push(Pending { size: g.size, node: g.node, depth: depth + 2 });
                        }
                    } else {
                        push_item(review, &g, "learned", crate::i18n::tr("Matches a pattern found earlier"), true);
                    }
                    continue;
                }
                // Queue the largest grandchildren so the check keeps going even
                // when the model returns no `need`.
                if g.kind_enum == Kind::Dir && fallback < FALLBACK_GRANDCHILDREN && depth + 2 < MAX_DEPTH && seen.insert(g.node) {
                    pending.push(Pending { size: g.size, node: g.node, depth: depth + 2 });
                    fallback += 1;
                }
                let gc = context::prompt_node(&g);
                let gbase = item_chars(&gc);
                if child.children.len() >= MAX_GRANDCHILDREN || !budget.fits(gbase) {
                    gdropped.push(g);
                    continue;
                }
                budget.add(gbase);
                asked += 1;
                meta.insert(gc.id.clone(), (g.clone(), depth + 2));
                child.children.push(gc);
            }
            if !gdropped.is_empty() {
                add_to_rest(&mut grest, &gdropped);
            }
            if grest.count > 0 {
                child.rest = Some(context::prompt_rest(&grest));
            }
        }
        node.children.push(child);
    }

    if !dropped.is_empty() {
        add_to_rest(&mut rest, &dropped);
    }
    if rest.count > 0 {
        node.rest = Some(context::prompt_rest(&rest));
    }
    if asked == 0 {
        return None;
    }
    Some(node)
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

fn apply_reply(
    review: &mut Review,
    reply: &AiReply,
    learned: &mut Vec<String>,
    meta: &HashMap<String, (NodeInfo, usize)>,
    pending: &mut BinaryHeap<Pending>,
    seen: &mut HashSet<u32>,
) {
    for item in &reply.items {
        let Some((info, _)) = meta.get(&item.id) else { continue };
        if item.action.eq_ignore_ascii_case("delete") && item.confidence >= 0.5 {
            let group = item.group.clone().unwrap_or_else(|| "other".into());
            if info.kind_enum == Kind::Dir && matches!(group.as_str(), "cache" | "logs" | "temp" | "build" | "trash") {
                // Cache folders are cleaned, not removed: their contents are already queued.
                continue;
            }
            push_item(review, info, &group, &item.reason, false);
            let pattern = junk::pattern_of(&info.name);
            if !learned.contains(&pattern) {
                learned.push(pattern);
            }
        }
    }
    for need in &reply.need {
        if let Some((info, depth)) = meta.get(&need.id) {
            if info.kind_enum == Kind::Dir && *depth < MAX_DEPTH && seen.insert(info.node) {
                pending.push(Pending { size: info.size, node: info.node, depth: *depth });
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

fn build_prompt(nodes: &[PromptNode], level: Level, known: &[String]) -> String {
    let mode = if nodes.len() == 1 && nodes[0].children.is_empty() { "node" } else { "disk" };
    serde_json::json!({
        "mode": mode,
        "level": level.as_str(),
        "nodes": nodes,
        "known": known,
    })
    .to_string()
}

fn system_prompt() -> String {
    let lang = crate::i18n::lang(crate::i18n::current()).native;
    format!(
        "You are a disk cleanup advisor inside a disk usage app. \
You receive one or more nodes, each with its children and grandchildren (up to two levels). \
Decide which items are safe to delete. Items can be at any level. \
Answer ONLY with a JSON object, no prose, matching this schema:\n\
{{\"items\":[{{\"id\":\"n12\",\"action\":\"delete|keep|unsure\",\"confidence\":0.0,\"reason\":\"short\",\"group\":\"cache|logs|temp|build|duplicates|old-installer|other\"}}],\
\"need\":[{{\"id\":\"n13\",\"why\":\"short\"}}],\"summary\":\"short\"}}\n\
Rules: use only ids from the provided nodes; never invent ids; \
mark delete only when the data is clearly regenerable or junk; \
never mark system folders, user documents, photos, videos, source code or personal data; \
if a folder needs a closer look, put it in need instead of guessing; \
when an item belongs to a group already listed in `known`, copy that exact label into reason instead of inventing a new wording; \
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
    /// SQD_AI_LOG=1 SQD_AI_MAX=10 SQD_AI_ROOT="C:\" \
    ///   cargo test live_requests_are_logged -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn live_requests_are_logged() {
        let mut settings = Settings::load();
        if let Ok(m) = std::env::var("SQD_AI_MODEL") {
            settings.ai_model = m;
        }
        if settings.ai_key.trim().is_empty() {
            eprintln!("no AI key configured; skipping");
            return;
        }
        let root = std::env::var("SQD_AI_ROOT").unwrap_or_else(|_| if cfg!(windows) { "C:\\".into() } else { "/".into() });
        eprintln!("scanning {root}");
        let progress = Arc::new(Progress::default());
        let limits = crate::scan::platform::volume_space(std::path::Path::new(&root))
            .map(|(total, avail)| crate::scan::ScanLimits::for_expected(total.saturating_sub(avail)))
            .unwrap_or_default();
        let tree = Arc::new(std::sync::RwLock::new(local::scan_blocking(
            std::path::Path::new(&root),
            limits,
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
