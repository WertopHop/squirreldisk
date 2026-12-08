//! Suggestions collected during a check, plus local grouping for the review screen.

use super::junk::pattern_of;
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct ReviewItem {
    pub path: String,
    pub full_path: String,
    pub name: String,
    pub size: u64,
    pub reason: String,
    pub group: String,
}

#[derive(Clone, Debug, Default)]
pub struct Review {
    pub session: usize,
    pub root: String,
    pub items: Vec<ReviewItem>,
    pub finished_at: Option<Instant>,
}

/// A set of similar siblings: same parent folder and same name pattern.
#[derive(Clone, Debug)]
pub struct Row {
    /// Stable identity used for the expand/collapse state.
    pub key: String,
    pub label: String,
    pub path: String,
    pub size: u64,
    pub count: usize,
    pub indices: Vec<usize>,
}

/// Every suggestion that shares the same reason, e.g. all "Hermes cache" items.
#[derive(Clone, Debug)]
pub struct Group {
    /// Stable identity used for the expand/collapse state.
    pub key: String,
    pub reason: String,
    pub size: u64,
    pub count: usize,
    pub rows: Vec<Row>,
}

fn is_under(child: &str, parent: &str) -> bool {
    child.len() > parent.len() && child.starts_with(parent) && matches!(child.as_bytes()[parent.len()], b'/' | b'\\')
}

impl Review {
    /// Adds a suggestion, keeping the set minimal: a folder hides its children.
    pub fn add(&mut self, item: ReviewItem) {
        if self.items.iter().any(|i| i.path == item.path || is_under(&item.path, &i.path)) {
            return;
        }
        self.items.retain(|i| !is_under(&i.path, &item.path));
        self.items.push(item);
    }

    /// Groups suggestions by reason, then folds similar siblings inside each group.
    ///
    /// Every collection is ordered, so the list never reshuffles between frames.
    pub fn groups(&self) -> Vec<Group> {
        let mut by_reason: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, it) in self.items.iter().enumerate() {
            let reason = if it.reason.trim().is_empty() { crate::i18n::tr("Other") } else { it.reason.as_str() };
            by_reason.entry(reason).or_default().push(i);
        }

        let mut groups: Vec<(u8, Group)> = Vec::new();
        for (reason, indices) in by_reason {
            let mut buckets: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
            for &i in &indices {
                let it = &self.items[i];
                let parent = it.path.rsplit_once(|c| c == '/' || c == '\\').map(|(p, _)| p.to_string()).unwrap_or_default();
                buckets.entry((parent, pattern_of(&it.name))).or_default().push(i);
            }

            let mut rows = Vec::new();
            for ((parent, pattern), mut idx) in buckets {
                idx.sort_unstable();
                if idx.len() >= 3 {
                    let size: u64 = idx.iter().map(|i| self.items[*i].size).sum();
                    rows.push(Row {
                        key: format!("r:{reason}|{parent}|{pattern}"),
                        label: format!("{} × {}", idx.len(), pattern),
                        path: parent,
                        size,
                        count: idx.len(),
                        indices: idx,
                    });
                } else {
                    for i in idx {
                        let it = &self.items[i];
                        rows.push(Row {
                            key: format!("r:{reason}|{}", it.path),
                            label: it.name.clone(),
                            path: it.path.clone(),
                            size: it.size,
                            count: 1,
                            indices: vec![i],
                        });
                    }
                }
            }
            rows.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.label.cmp(&b.label)).then_with(|| a.path.cmp(&b.path)));

            let size: u64 = indices.iter().map(|i| self.items[*i].size).sum();
            let rank = indices.iter().map(|i| group_rank(&self.items[*i].group)).min().unwrap_or(7);
            groups.push((
                rank,
                Group {
                    key: format!("g:{reason}"),
                    reason: reason.to_string(),
                    size,
                    count: indices.len(),
                    rows,
                },
            ));
        }

        groups.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.size.cmp(&a.1.size)).then_with(|| a.1.reason.cmp(&b.1.reason)));
        groups.into_iter().map(|(_, g)| g).collect()
    }
}

fn group_rank(g: &str) -> u8 {
    match g {
        "cache" => 0,
        "logs" => 1,
        "temp" => 2,
        "build" => 3,
        "duplicates" => 4,
        "old-installer" => 5,
        "trash" => 6,
        _ => 7,
    }
}
