//! AI cleanup advisor: read-only suggestions from an OpenAI-compatible model.
//!
//! The model never deletes anything. It only fills a review list; the user
//! decides what to add to the existing collector and confirm.

pub mod client;
pub mod context;
pub mod junk;
pub mod review;
pub mod scan;
pub mod schema;

use crate::scan::{Progress, SharedTree};
use crate::settings::Settings;
use crate::ui::app::Screen;
use review::Review;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Medium,
    Maximum,
}

impl Level {
    pub fn from_str(s: &str) -> Level {
        if s == "maximum" {
            Level::Maximum
        } else {
            Level::Medium
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Medium => "medium",
            Level::Maximum => "maximum",
        }
    }

    pub fn limit(self) -> usize {
        match self {
            Level::Medium => 30,
            Level::Maximum => 60,
        }
    }

    pub fn coverage(self) -> f32 {
        match self {
            Level::Medium => 0.90,
            Level::Maximum => 0.98,
        }
    }
}

#[derive(Default)]
pub struct JobState {
    pub running: bool,
    pub done: bool,
    pub error: Option<String>,
    pub visited: usize,
    pub requests: usize,
    pub found: usize,
    pub current: String,
    pub review: Review,
    pub learned: Vec<String>,
}

pub struct AiJob {
    pub cancel: AtomicBool,
    pub state: Mutex<JobState>,
}

impl AiJob {
    fn new() -> AiJob {
        AiJob {
            cancel: AtomicBool::new(false),
            state: Mutex::new(JobState { running: true, ..Default::default() }),
        }
    }

    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap().running
    }

    pub fn cancel(&self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct AiState {
    pub job: Option<Arc<AiJob>>,
    pub review: Option<Review>,
    pub level: Level,
    pub return_to: Option<Screen>,
    pub selected: std::collections::HashSet<usize>,
    /// Expand/collapse state keyed by `Group::key` and `Row::key`.
    pub expanded: std::collections::HashSet<String>,
    pub scroll: f32,
    pub synced: bool,
}

impl Default for AiState {
    fn default() -> Self {
        AiState {
            job: None,
            review: None,
            level: Level::Medium,
            return_to: None,
            selected: Default::default(),
            expanded: Default::default(),
            scroll: 0.0,
            synced: false,
        }
    }
}

impl AiState {
    pub fn new(settings: &Settings) -> AiState {
        AiState { level: Level::from_str(&settings.ai_level), ..Default::default() }
    }
}

pub fn start_node(tree: SharedTree, progress: Arc<Progress>, session: usize, node: u32, settings: &Settings, ctx: eframe::egui::Context) -> Arc<AiJob> {
    let job = Arc::new(AiJob::new());
    let j = job.clone();
    let s = settings.clone();
    std::thread::spawn(move || scan::run_node(j, tree, progress, session, node, s, ctx));
    job
}

pub fn start_disk(tree: SharedTree, progress: Arc<Progress>, session: usize, settings: &Settings, ctx: eframe::egui::Context) -> Arc<AiJob> {
    let job = Arc::new(AiJob::new());
    let j = job.clone();
    let s = settings.clone();
    std::thread::spawn(move || scan::run_disk(j, tree, progress, session, s, ctx));
    job
}
