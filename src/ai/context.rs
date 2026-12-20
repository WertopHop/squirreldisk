//! Turns tree nodes into the compact, size-filtered snapshots sent to the model.

use super::Level;
use crate::tree::{Kind, Tree};
use serde::Serialize;

#[derive(Serialize, Clone)]
pub struct NodeInfo {
    pub id: String,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub files: u32,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age_days: Option<u64>,
    #[serde(skip)]
    pub node: u32,
    #[serde(skip)]
    pub kind_enum: Kind,
    #[serde(skip)]
    pub full_path: String,
}

#[derive(Serialize, Clone)]
pub struct RestInfo {
    pub count: usize,
    pub size: u64,
    pub top_ext: Vec<(String, u64)>,
}

pub fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Dir => "dir",
        Kind::File => "file",
        Kind::SmallFiles => "small_files",
        Kind::Link => "link",
        Kind::Mount => "mount",
        Kind::Hidden => "hidden",
    }
}

pub fn ext_of(name: &str) -> Option<String> {
    let (_, e) = name.rsplit_once('.')?;
    if e.is_empty() || e.len() > 8 {
        return None;
    }
    Some(e.to_ascii_lowercase())
}

/// Replaces the home directory with `~` so the model never sees the user name.
pub fn redact(path: &str) -> String {
    if let Some(home) = crate::settings::home_dir() {
        let h = home.to_string_lossy();
        if let Some(rest) = path.strip_prefix(h.as_ref()) {
            return format!("~{rest}");
        }
    }
    path.to_string()
}

fn age_days(path: &str) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let age = std::time::SystemTime::now().duration_since(modified).ok()?;
    Some(age.as_secs() / 86_400)
}

pub fn node_info(tree: &Tree, id: u32) -> NodeInfo {
    let n = tree.get(id);
    let path = tree.path(id);
    NodeInfo {
        id: format!("n{id}"),
        name: n.name.to_string(),
        path: redact(&path),
        size: n.size,
        files: n.files,
        kind: kind_name(n.kind),
        ext: ext_of(&n.name),
        age_days: if tree.source.is_local() && n.kind == Kind::File { age_days(&path) } else { None },
        node: id,
        kind_enum: n.kind,
        full_path: path,
    }
}

/// The "effective check": the largest children that cover most of the folder,
/// with a fixed budget that does not depend on the window size.
pub fn effective_children(tree: &Tree, id: u32, level: Level) -> (Vec<NodeInfo>, RestInfo) {
    let kids = tree.sorted_children(id);
    let total = tree.get(id).size.max(1);
    let limit = level.limit();
    let coverage = level.coverage();
    let mut out = Vec::new();
    let mut sum = 0u64;
    let mut i = 0;
    while i < kids.len() && out.len() < limit {
        let size = tree.get(kids[i]).size;
        if !out.is_empty() && (sum + size) as f32 > coverage * total as f32 {
            break;
        }
        out.push(node_info(tree, kids[i]));
        sum += size;
        i += 1;
    }
    let rest = &kids[i..];
    let rest_size: u64 = rest.iter().map(|c| tree.get(*c).size).sum();
    let mut exts: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for c in rest {
        let n = tree.get(*c);
        let key = ext_of(&n.name).unwrap_or_else(|| if n.kind == Kind::Dir { "dir".into() } else { "other".into() });
        *exts.entry(key).or_default() += n.size;
    }
    let mut top_ext: Vec<(String, u64)> = exts.into_iter().collect();
    top_ext.sort_by(|a, b| b.1.cmp(&a.1));
    top_ext.truncate(6);
    (out, RestInfo { count: rest.len(), size: rest_size, top_ext })
}

/// Compact wire format for the model: no full path (the parent's name gives
/// context), sizes in megabytes, and a two-level tree with per-level overflow.
#[derive(Serialize, Clone)]
pub struct PromptNode {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub mb: f64,
    pub files: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub age: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PromptNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest: Option<PromptRest>,
}

#[derive(Serialize, Clone)]
pub struct PromptRest {
    pub count: usize,
    pub mb: f64,
    pub top_ext: Vec<(String, f64)>,
}

pub fn mb(bytes: u64) -> f64 {
    ((bytes as f64 / 1_048_576.0) * 10.0).round() / 10.0
}

pub fn prompt_node(info: &NodeInfo) -> PromptNode {
    PromptNode {
        id: info.id.clone(),
        name: info.name.clone(),
        kind: info.kind,
        mb: mb(info.size),
        files: info.files,
        ext: info.ext.clone(),
        age: info.age_days,
        children: Vec::new(),
        rest: None,
    }
}

pub fn prompt_rest(rest: &RestInfo) -> PromptRest {
    PromptRest {
        count: rest.count,
        mb: mb(rest.size),
        top_ext: rest.top_ext.iter().map(|(e, s)| (e.clone(), mb(*s))).collect(),
    }
}
