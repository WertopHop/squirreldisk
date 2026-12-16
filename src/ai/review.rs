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
    /// Marked by the local junk heuristics, not by the model. Local labels are
    /// not fed back as `known`, so the model does not copy them onto its items.
    pub local: bool,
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

/// Every suggestion that shares the same (or a very similar) reason.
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

/// Words that carry no meaning for grouping ("the", "and", "для", "при", …).
const STOP_WORDS: &[&str] = &[
    "the", "a", "an", "of", "and", "or", "to", "is", "are", "be", "can", "may", "will", "with", "for", "in", "on", "at", "by", "if", "it", "this", "that", "these", "those", "from", "as", "was", "were", "not", "no", "yes", "should", "must", "has", "have", "had", "its", "their", "they", "them", "you", "your", "we", "our", "all", "any", "some", "more", "most", "when", "then", "than", "so", "but", "also", "just", "only", "very", "into", "over", "under", "again", "once", "here", "there", "which", "who", "what", "how", "why",
    "и", "в", "во", "не", "что", "он", "на", "я", "с", "со", "как", "а", "то", "все", "она", "так", "его", "но", "да", "ты", "к", "у", "же", "вы", "за", "бы", "по", "только", "ее", "мне", "было", "вот", "от", "меня", "еще", "нет", "о", "из", "ему", "теперь", "когда", "даже", "ну", "вдруг", "ли", "если", "уже", "или", "ни", "быть", "был", "него", "до", "вас", "нибудь", "опять", "уж", "вам", "ведь", "там", "потом", "себя", "ничего", "ей", "может", "они", "тут", "где", "есть", "надо", "ней", "для", "мы", "тебя", "их", "чем", "была", "сам", "чтоб", "без", "будто", "чего", "раз", "тоже", "себе", "под", "будет", "ж", "тогда", "кто", "этот", "того", "потому", "этого", "какой", "совсем", "ним", "здесь", "этом", "один", "почти", "мой", "тем", "чтобы", "нее", "сейчас", "были", "куда", "зачем", "всех", "никогда", "можно", "при", "наконец", "два", "об", "другой", "хоть", "после", "над", "больше", "тот", "через", "эти", "нас", "про", "всего", "них", "какая", "много", "разве", "три", "эту", "моя", "впрочем", "хорошо", "свою", "этой", "перед", "иногда", "лучше", "чуть", "том", "нельзя", "такой", "им", "более", "всегда", "конечно", "всю", "между",
];

fn is_stop_word(t: &str) -> bool {
    STOP_WORDS.contains(&t)
}

/// Strips common inflectional suffixes so "кэша"/"кэш" and "файл"/"файлы" match.
fn stem(t: &str) -> String {
    const SUFFIXES: &[&str] = &[
        "ами", "ями", "ов", "ев", "ей", "ой", "ый", "ий", "ая", "яя", "ое", "ее", "ые", "ие", "ам", "ям", "ах", "ях", "ом", "ем", "ую", "юю", "ся", "сь", "ing", "ed", "es", "s", "а", "я", "ы", "и", "у", "ю", "е", "о", "ь",
    ];
    let mut s = t.to_string();
    for suf in SUFFIXES {
        if s.chars().count() > suf.chars().count() + 2 && s.ends_with(suf) {
            s.truncate(s.len() - suf.len());
            break;
        }
    }
    s
}

/// Meaningful, stemmed tokens of a reason, used to detect near-duplicate labels.
fn reason_tokens(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in s.split(|c: char| !c.is_alphanumeric()) {
        if raw.chars().count() < 3 {
            continue;
        }
        let t = stem(&raw.to_lowercase());
        if t.chars().count() < 3 || is_stop_word(&t) || out.contains(&t) {
            continue;
        }
        out.push(t);
    }
    out
}

/// Jaccard similarity of two token sets.
fn similarity(a: &[String], b: &[String]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut used = vec![false; b.len()];
    let mut shared = 0usize;
    for x in a {
        if let Some(i) = b.iter().position(|y| y == x) {
            if !used[i] {
                used[i] = true;
                shared += 1;
            }
        }
    }
    let union = a.len() + b.len() - shared;
    shared as f32 / union as f32
}

/// Groups reasons that differ by a word or two into one cluster.
/// Returns the cluster index for every unique reason, plus the canonical label.
fn cluster_reasons(unique: &[&str]) -> (Vec<usize>, Vec<String>) {
    let toks: Vec<Vec<String>> = unique.iter().map(|r| reason_tokens(r)).collect();
    let mut assign = vec![0usize; unique.len()];
    let mut reps: Vec<usize> = Vec::new();
    for i in 0..unique.len() {
        let mut best: Option<usize> = None;
        let mut best_sim = 0.0f32;
        for &rep in &reps {
            let sim = similarity(&toks[i], &toks[rep]);
            if sim > best_sim {
                best_sim = sim;
                best = Some(rep);
            }
        }
        match best {
            Some(rep) if best_sim >= 0.4 => assign[i] = assign[rep],
            _ => {
                assign[i] = reps.len();
                reps.push(i);
            }
        }
    }
    let mut labels: Vec<String> = vec![String::new(); reps.len()];
    for i in 0..unique.len() {
        if labels[assign[i]].is_empty() {
            labels[assign[i]] = unique[i].to_string();
        }
    }
    (assign, labels)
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
    /// Reasons that differ by a word or two ("…Roblox; загрузится заново" vs
    /// "…Roblox; можно загрузить повторно") are merged into one group, so the
    /// model cannot split the same junk into a dozen near-identical groups.
    ///
    /// Every collection is ordered, so the list never reshuffles between frames.
    pub fn groups(&self) -> Vec<Group> {
        // Count reasons; the most frequent wording becomes the cluster label.
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for it in &self.items {
            let reason = if it.reason.trim().is_empty() { crate::i18n::tr("Other") } else { it.reason.as_str() };
            *counts.entry(reason).or_default() += 1;
        }
        let mut unique: Vec<&str> = counts.keys().copied().collect();
        unique.sort_by(|a, b| counts[*b].cmp(&counts[*a]).then_with(|| a.cmp(b)));
        let (assign, labels) = cluster_reasons(&unique);
        let index: BTreeMap<&str, usize> = unique.iter().enumerate().map(|(i, r)| (*r, i)).collect();

        let mut by_cluster: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, it) in self.items.iter().enumerate() {
            let reason = if it.reason.trim().is_empty() { crate::i18n::tr("Other") } else { it.reason.as_str() };
            let ui = index[reason];
            by_cluster.entry(assign[ui]).or_default().push(i);
        }

        let mut groups: Vec<(u8, Group)> = Vec::new();
        for (cluster, indices) in by_cluster {
            let reason = labels[cluster].clone();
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
                    reason,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn item(reason: &str, name: &str) -> ReviewItem {
        ReviewItem {
            path: format!("/x/{name}"),
            full_path: format!("/x/{name}"),
            name: name.into(),
            size: 10,
            reason: reason.into(),
            group: "cache".into(),
            local: false,
        }
    }

    #[test]
    fn near_duplicate_reasons_merge_into_one_group() {
        let mut r = Review::default();
        r.add(item("Хэшированный файл кэша Roblox; при необходимости загрузится заново.", "a.dat"));
        r.add(item("Хэшированный кэш Roblox; данные можно загрузить повторно.", "b.dat"));
        r.add(item("Хэшированный кэш Roblox; файлы можно загрузить повторно.", "c.dat"));
        let g = r.groups();
        assert_eq!(g.len(), 1, "near-duplicate reasons must form one group");
        assert_eq!(g[0].count, 3);
    }

    #[test]
    fn different_apps_stay_apart() {
        let mut r = Review::default();
        r.add(item("Chrome cache", "a.dat"));
        r.add(item("Roblox cache", "b.dat"));
        assert_eq!(r.groups().len(), 2);
    }

    #[test]
    fn empty_reason_falls_back_to_other() {
        let mut r = Review::default();
        r.add(item("", "a.dat"));
        let g = r.groups();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].reason, crate::i18n::tr("Other"));
    }
}
