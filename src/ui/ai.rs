//! AI cleanup review screen and the check controls in the side panel.

use super::app::{App, Modal, Screen};
use super::theme::with_alpha;
use super::widgets::{self, bold, cr, font, BtnStyle, Icon};
use crate::ai::review::{Group, ReviewItem, Row};
use crate::ai::Level;
use crate::i18n::{tr, trf};
use crate::sound::Sfx;
use crate::tree::fmt_size;
use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2};

impl App {
    pub fn open_ai_review(&mut self) {
        if self.screen != Screen::AiReview {
            self.ai.return_to = Some(self.screen);
        }
        self.screen = Screen::AiReview;
    }

    pub fn start_ai_node(&mut self, ctx: &egui::Context, si: usize, node: u32) {
        if !self.ai_ready() {
            return;
        }
        let Some(s) = self.sessions.get(si) else { return };
        let tree = s.tree.clone();
        let progress = s.progress.clone();
        if let Some(old) = &self.ai.job {
            old.cancel();
        }
        self.ai.job = Some(crate::ai::start_node(tree, progress, si, node, &self.settings, ctx.clone()));
        self.ai.review = None;
        self.ai.selected.clear();
        self.ai.expanded.clear();
        self.ai.synced = false;
        self.open_ai_review();
        self.sfx(Sfx::Blip);
    }

    pub fn start_ai_disk(&mut self, ctx: &egui::Context, si: usize) {
        if !self.ai_ready() {
            return;
        }
        let Some(s) = self.sessions.get(si) else { return };
        let tree = s.tree.clone();
        let progress = s.progress.clone();
        if let Some(old) = &self.ai.job {
            old.cancel();
        }
        self.ai.job = Some(crate::ai::start_disk(tree, progress, si, &self.settings, ctx.clone()));
        self.ai.review = None;
        self.ai.selected.clear();
        self.ai.expanded.clear();
        self.ai.synced = false;
        self.open_ai_review();
        self.sfx(Sfx::Blip);
    }

    fn ai_ready(&mut self) -> bool {
        if self.settings.ai_key.trim().is_empty() || self.settings.ai_model.trim().is_empty() {
            self.toasts.push(tr("Add an AI model and key in Settings first").into(), self.theme.warn);
            self.open_modal(Modal::Settings);
            return false;
        }
        true
    }

    /// Copies a finished job into the review state and persists learned patterns.
    pub fn poll_ai(&mut self) {
        if self.ai.synced {
            return;
        }
        let Some(job) = self.ai.job.clone() else { return };
        let (done, learned, review) = {
            let st = job.state.lock().unwrap();
            (st.done, st.learned.clone(), st.review.clone())
        };
        if done && !self.ai.synced {
            self.ai.synced = true;
            self.ai.review = Some(review);
            let mut changed = false;
            for pattern in learned {
                if !self.settings.ai_learned.contains(&pattern) {
                    self.settings.ai_learned.push(pattern);
                    changed = true;
                }
            }
            if changed {
                self.settings.save();
            }
        }
    }

    pub fn ai_review_ui(&mut self, ui: &mut Ui, screen: Rect) {
        let theme = self.theme.clone();
        self.window_drag_area(ui, Rect::from_min_size(screen.min, Vec2::new(screen.width(), 90.0 + super::home::TITLEBAR_INSET)));
        let w = (screen.width() - 64.0).min(900.0);
        let x0 = screen.center().x - w / 2.0;
        let mut y = screen.top() + super::home::TITLEBAR_INSET + 24.0;

        {
            let p = ui.painter();
            p.text(Pos2::new(x0, y), Align2::LEFT_TOP, tr("AI cleanup review"), widgets::brand(26.0), theme.text);
            p.text(Pos2::new(x0, y + 34.0), Align2::LEFT_TOP, tr("Suggestions only — nothing is deleted automatically."), font(13.0), theme.text_dim);
        }
        let back = Rect::from_min_size(Pos2::new(x0 + w - 100.0, y), Vec2::new(100.0, 32.0));
        if widgets::button(ui, back, Id::new("ai-back"), tr("Back"), Some(Icon::Back), BtnStyle::Subtle, &theme).clicked() {
            self.screen = self.ai.return_to.take().unwrap_or(Screen::Home);
        }
        y += 64.0;

        if let Some(job) = self.ai.job.clone() {
            let (running, error, visited, requests, found, current) = {
                let st = job.state.lock().unwrap();
                (st.running, st.error.clone(), st.visited, st.requests, st.found, st.current.clone())
            };
            if running {
                let r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(w, 44.0));
                let p = ui.painter();
                p.rect_filled(r, cr(10.0), with_alpha(theme.surface, 0.8));
                p.text(
                    Pos2::new(r.left() + 14.0, r.center().y),
                    Align2::LEFT_CENTER,
                    trf("Checked {folders} folders · {requests} requests · {found} suggestions", &[("folders", &visited), ("requests", &requests), ("found", &found)]),
                    font(12.5),
                    theme.text_dim,
                );
                let cancel = Rect::from_min_size(Pos2::new(r.right() - 100.0, r.center().y - 14.0), Vec2::new(88.0, 28.0));
                if widgets::button(ui, cancel, Id::new("ai-cancel"), tr("Cancel"), None, BtnStyle::Subtle, &theme).clicked() {
                    job.cancel();
                }
                y += 54.0;
                if !current.is_empty() {
                    let p = ui.painter();
                    p.text(Pos2::new(x0, y), Align2::LEFT_TOP, widgets::truncate(p, &current, &font(11.0), w), font(11.0), theme.text_faint);
                    y += 18.0;
                }
            }
            if let Some(e) = error.filter(|e| e != "cancelled") {
                let p = ui.painter();
                p.text(Pos2::new(x0, y), Align2::LEFT_TOP, trf("AI check failed: {error}", &[("error", &e)]), font(12.5), theme.danger);
                y += 24.0;
            }
        }

        let Some(review) = self.ai.review.clone() else {
            let p = ui.painter();
            p.text(Pos2::new(x0, y + 20.0), Align2::LEFT_TOP, tr("No results yet. Run a check from a folder's menu or from the side panel."), font(13.0), theme.text_faint);
            return;
        };

        let groups = review.groups();
        let foot_top = screen.bottom() - 60.0;
        let list_top = y + 10.0;
        let list_bottom = foot_top - 10.0;
        if list_bottom <= list_top {
            return;
        }
        let list_rect = Rect::from_min_max(Pos2::new(x0, list_top), Pos2::new(x0 + w, list_bottom));

        const GROUP_H: f32 = 56.0;
        const ROW_H: f32 = 56.0;
        const ITEM_H: f32 = 30.0;

        enum Line<'a> {
            Group(usize, &'a Group),
            Row(usize, usize, &'a Row),
            Item(&'a ReviewItem, usize),
        }

        let mut lines: Vec<(Line, f32)> = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            lines.push((Line::Group(gi, g), GROUP_H));
            if self.ai.expanded.contains(&g.key) {
                for (ri, r) in g.rows.iter().enumerate() {
                    lines.push((Line::Row(gi, ri, r), ROW_H));
                    if self.ai.expanded.contains(&r.key) {
                        for &i in &r.indices {
                            if let Some(it) = review.items.get(i) {
                                lines.push((Line::Item(it, i), ITEM_H));
                            }
                        }
                    }
                }
            }
        }
        let content_h: f32 = lines.iter().map(|(_, h)| *h).sum();
        let max_scroll = (content_h - (list_bottom - list_top)).max(0.0);
        if ui.rect_contains_pointer(list_rect) {
            self.ai.scroll -= ui.input(|i| i.smooth_scroll_delta.y);
        }
        self.ai.scroll = self.ai.scroll.clamp(0.0, max_scroll);

        enum Action {
            ToggleGroup(usize),
            ToggleRow(usize, usize),
            ToggleItem(usize),
            Expand(String),
        }
        let mut actions: Vec<Action> = Vec::new();
        let selected = &self.ai.selected;
        let mut yy = list_top - self.ai.scroll;

        ui.scope_builder(egui::UiBuilder::new().max_rect(list_rect), |ui| {
            ui.set_clip_rect(list_rect);
            for (line, h) in &lines {
                let top = yy;
                yy += *h;
                if top + *h <= list_top || top >= list_bottom {
                    continue;
                }
                match line {
                    Line::Group(gi, g) => {
                        let r = Rect::from_min_size(Pos2::new(x0, top), Vec2::new(w, h - 6.0));
                        let id = Id::new(("ai-g", &g.key));
                        let resp = ui.interact(r, id, Sense::click());
                        let hov = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.1);
                        ui.painter().rect_filled(r, cr(10.0), with_alpha(theme.surface, 0.6 + 0.3 * hov));

                        let all = g.rows.iter().flat_map(|r| r.indices.iter()).all(|i| selected.contains(i));
                        let mut checked = all;
                        let cb = Rect::from_min_size(Pos2::new(r.left() + 10.0, r.center().y - 10.0), Vec2::new(24.0, 20.0));
                        if widgets::checkbox(ui, cb, id.with("cb"), &mut checked, "", &theme).clicked() {
                            actions.push(Action::ToggleGroup(*gi));
                        }
                        let can_expand = g.rows.len() > 1 || g.rows.first().is_some_and(|r| r.count > 1);
                        if can_expand {
                            let ex = Rect::from_center_size(Pos2::new(r.left() + 46.0, r.center().y), Vec2::splat(20.0));
                            if widgets::icon_button(ui, ex, id.with("ex"), Icon::Expand, &theme, true).clicked() {
                                actions.push(Action::Expand(g.key.clone()));
                            }
                        }
                        let p = ui.painter();
                        p.text(Pos2::new(r.left() + 64.0, r.top() + 18.0), Align2::LEFT_CENTER, widgets::truncate(p, &g.reason, &bold(13.5), r.width() - 220.0), bold(13.5), theme.text);
                        p.text(Pos2::new(r.left() + 64.0, r.top() + 38.0), Align2::LEFT_CENTER, trf("{count} items", &[("count", &g.count)]), font(11.5), theme.text_dim);
                        p.text(Pos2::new(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER, fmt_size(g.size), bold(12.5), theme.text);
                    }
                    Line::Row(gi, ri, row) => {
                        let r = Rect::from_min_size(Pos2::new(x0 + 24.0, top), Vec2::new(w - 24.0, h - 6.0));
                        let id = Id::new(("ai-r", &row.key));
                        let resp = ui.interact(r, id, Sense::click());
                        let hov = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.1);
                        ui.painter().rect_filled(r, cr(10.0), with_alpha(theme.surface, 0.45 + 0.3 * hov));

                        let all = row.indices.iter().all(|i| selected.contains(i));
                        let mut checked = all;
                        let cb = Rect::from_min_size(Pos2::new(r.left() + 10.0, r.center().y - 10.0), Vec2::new(24.0, 20.0));
                        if widgets::checkbox(ui, cb, id.with("cb"), &mut checked, "", &theme).clicked() {
                            actions.push(Action::ToggleRow(*gi, *ri));
                        }
                        let mut tx = r.left() + 40.0;
                        if row.count > 1 {
                            let ex = Rect::from_center_size(Pos2::new(r.left() + 46.0, r.center().y), Vec2::splat(20.0));
                            if widgets::icon_button(ui, ex, id.with("ex"), Icon::Expand, &theme, true).clicked() {
                                actions.push(Action::Expand(row.key.clone()));
                            }
                            tx = r.left() + 64.0;
                        }
                        let p = ui.painter();
                        p.text(Pos2::new(tx, r.top() + 16.0), Align2::LEFT_CENTER, widgets::truncate(p, &row.label, &bold(12.5), r.width() - 200.0), bold(12.5), theme.text);
                        p.text(Pos2::new(tx, r.top() + 36.0), Align2::LEFT_CENTER, widgets::truncate(p, &row.path, &font(11.0), r.width() - 40.0), font(11.0), theme.text_faint);
                        p.text(Pos2::new(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER, fmt_size(row.size), bold(12.0), theme.text);
                    }
                    Line::Item(it, i) => {
                        let r = Rect::from_min_size(Pos2::new(x0 + 48.0, top), Vec2::new(w - 48.0, h - 2.0));
                        let id = Id::new(("ai-i", *i));
                        let resp = ui.interact(r, id, Sense::click());
                        let hov = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.1);
                        ui.painter().rect_filled(r, cr(8.0), with_alpha(theme.surface, 0.25 + 0.25 * hov));

                        let mut checked = selected.contains(i);
                        let cb = Rect::from_min_size(Pos2::new(r.left() + 10.0, r.center().y - 8.0), Vec2::new(20.0, 16.0));
                        if widgets::checkbox(ui, cb, id.with("cb"), &mut checked, "", &theme).clicked() {
                            actions.push(Action::ToggleItem(*i));
                        }
                        let p = ui.painter();
                        p.text(Pos2::new(r.left() + 40.0, r.center().y), Align2::LEFT_CENTER, widgets::truncate(p, &it.name, &font(12.0), r.width() - 160.0), font(12.0), theme.text_dim);
                        p.text(Pos2::new(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, fmt_size(it.size), font(11.5), theme.text_faint);
                    }
                }
            }
        });

        for a in actions {
            match a {
                Action::ToggleGroup(gi) => {
                    let g = &groups[gi];
                    let all = g.rows.iter().flat_map(|r| r.indices.iter()).all(|i| self.ai.selected.contains(i));
                    for r in &g.rows {
                        for i in &r.indices {
                            if all {
                                self.ai.selected.remove(i);
                            } else {
                                self.ai.selected.insert(*i);
                            }
                        }
                    }
                }
                Action::ToggleRow(gi, ri) => {
                    let row = &groups[gi].rows[ri];
                    let all = row.indices.iter().all(|i| self.ai.selected.contains(i));
                    for i in &row.indices {
                        if all {
                            self.ai.selected.remove(i);
                        } else {
                            self.ai.selected.insert(*i);
                        }
                    }
                }
                Action::ToggleItem(i) => {
                    if !self.ai.selected.remove(&i) {
                        self.ai.selected.insert(i);
                    }
                }
                Action::Expand(key) => {
                    if !self.ai.expanded.remove(&key) {
                        self.ai.expanded.insert(key);
                    }
                }
            }
        }

        let foot = Rect::from_min_size(Pos2::new(x0, foot_top), Vec2::new(w, 44.0));
        let p = ui.painter();
        p.line_segment([Pos2::new(x0, foot.top()), Pos2::new(x0 + w, foot.top())], Stroke::new(1.0, with_alpha(theme.stroke, 0.7)));
        let total: u64 = self.ai.selected.iter().filter_map(|i| review.items.get(*i)).map(|i| i.size).sum();
        p.text(
            Pos2::new(x0, foot.center().y),
            Align2::LEFT_CENTER,
            trf("{count} selected · {size}", &[("count", &self.ai.selected.len()), ("size", &fmt_size(total))]),
            font(12.5),
            theme.text_dim,
        );
        let add = Rect::from_min_size(Pos2::new(x0 + w - 240.0, foot.center().y - 16.0), Vec2::new(230.0, 32.0));
        if widgets::button_ex(ui, add, Id::new("ai-add"), tr("Add selected to collector"), Some(Icon::Acorn), BtnStyle::Primary, &theme, !self.ai.selected.is_empty()).clicked() {
            self.ai_add_selected();
        }
    }

    fn ai_add_selected(&mut self) {
        let Some(review) = self.ai.review.clone() else { return };
        let si = review.session;
        let Some(s) = self.sessions.get_mut(si) else { return };
        let ids: Vec<u32> = {
            let t = s.tree.read().unwrap();
            self.ai
                .selected
                .iter()
                .filter_map(|i| {
                    let it = review.items.get(*i)?;
                    let (id, exact) = t.find_path(&it.full_path);
                    (exact && t.is_alive(id) && id != t.root).then_some(id)
                })
                .collect()
        };
        let mut added = 0;
        for id in ids {
            if s.collect(id) {
                added += 1;
            }
        }
        if added > 0 {
            self.sfx(Sfx::Plop);
            self.screen = Screen::Session(si);
            self.toasts.push(trf("{count} items added to the collector", &[("count", &added)]), self.theme.ok);
        } else {
            self.toasts.push(tr("Nothing could be added — the files may have changed").into(), self.theme.warn);
        }
    }

    /// Level switch and the "check disk" button at the bottom of the side panel.
    pub fn ai_panel_block(&mut self, ui: &mut Ui, rect: Rect, si: usize) {
        let theme = self.theme.clone();
        let p = ui.painter();
        p.line_segment([Pos2::new(rect.left(), rect.top()), Pos2::new(rect.right(), rect.top())], Stroke::new(1.0, with_alpha(theme.stroke, 0.7)));

        let running = self.ai.job.as_ref().is_some_and(|j| j.is_running());
        let found = self.ai.review.as_ref().map(|r| r.items.len()).unwrap_or(0);
        let y = rect.top() + 8.0;
        let bw = (rect.width() - 12.0) / 2.0;
        let med = Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(bw, 26.0));
        let max = Rect::from_min_size(Pos2::new(rect.left() + bw + 12.0, y), Vec2::new(bw, 26.0));
        if widgets::button(ui, med, Id::new(("ai-lvl", si, 0)), tr("Medium"), None, if self.ai.level == Level::Medium { BtnStyle::Primary } else { BtnStyle::Subtle }, &theme).clicked() {
            self.ai.level = Level::Medium;
            self.settings.ai_level = "medium".into();
            self.settings.save();
        }
        if widgets::button(ui, max, Id::new(("ai-lvl", si, 1)), tr("Maximum"), None, if self.ai.level == Level::Maximum { BtnStyle::Primary } else { BtnStyle::Subtle }, &theme).clicked() {
            self.ai.level = Level::Maximum;
            self.settings.ai_level = "maximum".into();
            self.settings.save();
        }

        let y = y + 32.0;
        if running {
            let p = ui.painter();
            p.text(Pos2::new(rect.left(), y + 13.0), Align2::LEFT_CENTER, tr("Checking…"), font(12.0), theme.text_dim);
            let cancel = Rect::from_min_size(Pos2::new(rect.right() - 90.0, y), Vec2::new(90.0, 26.0));
            if widgets::button(ui, cancel, Id::new(("ai-cancel-panel", si)), tr("Cancel"), None, BtnStyle::Subtle, &theme).clicked() {
                if let Some(j) = &self.ai.job {
                    j.cancel();
                }
            }
        } else {
            let check = Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width() - 100.0, 28.0));
            if widgets::button(ui, check, Id::new(("ai-check", si)), tr("Check disk with AI"), Some(Icon::Bolt), BtnStyle::Primary, &theme).clicked() {
                self.start_ai_disk(ui.ctx(), si);
            }
            if found > 0 {
                let rev = Rect::from_min_size(Pos2::new(rect.right() - 92.0, y), Vec2::new(92.0, 28.0));
                if widgets::button(ui, rev, Id::new(("ai-review", si)), &trf("Review ({n})", &[("n", &found)]), None, BtnStyle::Subtle, &theme).clicked() {
                    self.open_ai_review();
                }
            }
        }
    }
}
