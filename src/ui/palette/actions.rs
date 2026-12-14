use std::path::PathBuf;

use windows::Win32::Foundation::{LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, PostMessageW};

use crate::config::{AppConfig, SearchBucket};
use crate::hooks::wm;
use crate::plugins::commands_sys::execute_system_action;
use crate::plugins::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
    SystemQuickAction,
};
use crate::plugins::{result_to_row_view, top_ghost_suffix};
use crate::ui::context_menu::{
    ContextAction, move_to_recycle_bin, pick_icon_image_file, rename_file_inline,
    resolve_custom_icon_key, resolve_result_fs_path, reveal_in_explorer, show_result_context_menu,
};
use crate::ui::markdown::{ChatHitTarget, MdHitTarget};
use crate::win_utils::clipboard_io::write_clipboard_text;
use crate::win_utils::shell_open;

use super::PaletteWindow;
use super::input::ModeChip;
use super::layout::{PaletteRowView, PopoverEntry, PopoverKind, PopoverState};

impl PaletteWindow {
    /// Populates live result rows from `PluginRegistry`, `ClipboardPlugin`, or recent AI sessions.
    pub(super) fn refresh_rows(&mut self) {
        self.results.clear();
        self.rows.clear();
        self.input.ghost_suffix.clear();

        let raw_query = self.input.text.clone();
        let trimmed = raw_query.trim();

        match &self.input.active_chip {
            Some(ModeChip::Rename { target }) => {
                let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                self.rows.push(PaletteRowView {
                    id: "rename:confirm".into(),
                    title: format!("Rename \"{name}\""),
                    subtitle: if trimmed.is_empty() {
                        "Type the new filename and press Enter".into()
                    } else {
                        format!("New name: {trimmed}")
                    },
                    badge: "Enter".into(),
                    category: Some("Rename".into()),
                    pinned: false,
                    icon: Some(IconHint::Generic("edit")),
                    thumb_path: None,
                });
            }
            Some(ModeChip::Ask) => {
                // When no active AI session is open and input is empty, show 24h recent chats.
                if self.ai.active_session().is_none() && !self.ai.is_generating() && trimmed.is_empty() {
                    for s in self.ai.store.list_summaries().into_iter().take(12) {
                        let res = SearchResult {
                            id: format!("ai:session:{}", s.id),
                            title: s.title,
                            subtitle: format!("{} messages  •  Press Enter to resume", s.message_count),
                            badge: "Recent Chat".into(),
                            category: "AI".into(),
                            bucket: SearchBucket::Other,
                            kind: ResultKind::AiChat,
                            icon: IconHint::Generic("sparkles"),
                            score: 100,
                            pinned: false,
                            ghost_completion: None,
                            action: ResultAction::OpenAiChat {
                                session_id: Some(s.id),
                            },
                        };
                        self.rows.push(result_to_row_view(&res));
                        self.results.push(res);
                    }
                }
            }
            Some(ModeChip::Clipboard) => {
                let cfg = self.config.read();
                let ctx = AppContext {
                    config: &cfg,
                    host_hwnd: self.host_hwnd,
                    palette_hwnd: self.hwnd,
                    prev_fg_hwnd: self.prev_fg_hwnd,
                    raw_query: &raw_query,
                    trimmed_query: trimmed,
                    has_editable_caret: self.has_editable_caret,
                };
                let clips = self.clipboard.query_chip("cb", &ctx);
                drop(cfg);

                for res in clips {
                    let mut row = result_to_row_view(&res);
                    if let ResultAction::PasteClipboardClip { clip_id } = &res.action {
                        row.thumb_path = self.clipboard.image_path_for(clip_id);
                    }
                    self.rows.push(row);
                    self.results.push(res);
                }
            }
            chip => {
                let cfg = self.config.read();
                let ctx = AppContext {
                    config: &cfg,
                    host_hwnd: self.host_hwnd,
                    palette_hwnd: self.hwnd,
                    prev_fg_hwnd: self.prev_fg_hwnd,
                    raw_query: &raw_query,
                    trimmed_query: trimmed,
                    has_editable_caret: self.has_editable_caret,
                };
                let found = self.plugins.query(chip.as_ref(), &ctx);
                drop(cfg);

                if !trimmed.is_empty() {
                    self.input.ghost_suffix = top_ghost_suffix(&found);
                }
                for res in found {
                    self.rows.push(result_to_row_view(&res));
                    self.results.push(res);
                }
            }
        }

        self.clamp_selection_and_scroll();
    }

    /// Computes the right-aligned Status Pill text (active AI model label or transient notice).
    pub(super) fn active_status_pill(&self, cfg: &AppConfig) -> Option<String> {
        if let Some(note) = &self.status_notice {
            return Some(note.clone());
        }
        if self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai) {
            return cfg.active_ai_model().map(|m| m.label.clone());
        }
        None
    }

    /// Opens the 100% solid opaque `Ctrl+M` Model Switcher popover.
    pub(super) fn open_model_switcher(&mut self) {
        let cfg = self.config.read();
        let active_id = cfg.ai.active_model_id.clone();
        let items: Vec<PopoverEntry> = cfg
            .ai_models
            .iter()
            .map(|m| PopoverEntry {
                id: m.id.clone(),
                label: m.label.clone(),
                detail: m.endpoint_host(),
                active: m.id == active_id,
                destructive: false,
            })
            .collect();
        let selected = items.iter().position(|e| e.active).unwrap_or(0);
        drop(cfg);

        if !items.is_empty() {
            self.popover = Some(PopoverState {
                kind: PopoverKind::ModelSwitcher,
                title: "Switch AI Model (Ctrl+M)".into(),
                items,
                selected,
                hovered: None,
            });
            self.recompute_layout_and_repaint(false);
        }
    }

    /// Opens the native Windows context menu for the selected result row.
    pub(super) fn open_row_context_menu(&mut self, abs_idx: usize, from_mouse: bool) {
        let Some(result) = self.results.get(abs_idx).cloned() else {
            return;
        };

        let (sx, sy) = if from_mouse {
            let mut pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut pt) };
            (pt.x, pt.y)
        } else {
            let mut wr = RECT::default();
            let _ = unsafe { GetWindowRect(self.hwnd, &mut wr) };
            let vis_idx = abs_idx.saturating_sub(self.scroll_offset);
            let rc = self.layout.row_rects.get(vis_idx).copied().unwrap_or_default();
            let x = wr.left + ((rc.x + rc.w * 0.6) * self.work_area.scale).round() as i32;
            let y = wr.top + ((rc.y + rc.h * 0.5) * self.work_area.scale).round() as i32;
            (x, y)
        };

        let has_custom = resolve_custom_icon_key(&result)
            .is_some_and(|k| self.icons.has_custom_override(&k));

        self.suppress_deactivate = true;
        let chosen = show_result_context_menu(self.hwnd, sx, sy, &result, has_custom);
        self.suppress_deactivate = false;

        let Some(action) = chosen else {
            return;
        };

        match action {
            ContextAction::Open => self.activate_row(abs_idx, false),
            ContextAction::RunAsAdmin => self.activate_row(abs_idx, true),
            ContextAction::OpenFileLocation(path) => {
                let _ = reveal_in_explorer(&path);
                self.hide(true);
            }
            ContextAction::CopyTarget(text) => {
                let _ = write_clipboard_text(&text);
                self.hide(true);
            }
            ContextAction::BeginInlineRename(path) => self.begin_inline_rename(path),
            ContextAction::MoveToRecycleBin(path) => {
                self.suppress_deactivate = true;
                let res = move_to_recycle_bin(self.hwnd, &path);
                self.suppress_deactivate = false;
                if res.is_ok() {
                    self.plugins.notify_file_removed(&path);
                    self.on_input_changed();
                } else if let Err(err) = res {
                    self.status_notice = Some(err);
                    self.repaint();
                }
            }
            ContextAction::TogglePinClip(clip_id) => {
                self.clipboard.toggle_pin(&clip_id);
                self.on_input_changed();
            }
            ContextAction::DeleteClip(clip_id) => {
                if let Some(p) = self.clipboard.image_path_for(&clip_id) {
                    self.icons.invalidate_thumbnail(&p);
                }
                self.clipboard.remove_clip(&clip_id);
                self.on_input_changed();
            }
            ContextAction::SetCustomIcon(key) => {
                self.suppress_deactivate = true;
                let picked = pick_icon_image_file(self.hwnd);
                self.suppress_deactivate = false;
                if let Some(img_path) = picked {
                    match self.icons.import_custom_icon(&key, &img_path) {
                        Ok(_) => self.repaint(),
                        Err(err) => {
                            self.status_notice = Some(err);
                            self.repaint();
                        }
                    }
                }
            }
            ContextAction::ResetCustomIcon(key) => {
                self.icons.remove_custom_icon(&key);
                self.repaint();
            }
            ContextAction::HideItem(id) => {
                let mut cfg = self.config.write();
                cfg.hide_id(&id);
                let _ = cfg.save();
                drop(cfg);
                self.on_input_changed();
            }
        }
    }

    pub(super) fn begin_inline_rename(&mut self, path: PathBuf) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        self.input.active_chip = Some(ModeChip::Rename { target: path });
        self.input.set_text(&name);
        self.input.select_all();
        self.status_notice = None;
        self.on_input_changed();
    }

    pub(super) fn begin_inline_rename_for_selected(&mut self) {
        if let Some(res) = self.results.get(self.selected_idx)
            && matches!(res.kind, ResultKind::File | ResultKind::Folder)
            && let Some(path) = resolve_result_fs_path(res)
        {
            self.begin_inline_rename(path);
        }
    }

    /// Dispatches the user's chosen action from the Model Switcher popover.
    pub(super) fn execute_popover_action(&mut self, kind: PopoverKind, action_id: &str) {
        if kind == PopoverKind::ModelSwitcher {
            let mut cfg = self.config.write();
            if cfg.set_active_ai_model(action_id) {
                let _ = cfg.save();
            }
        }
    }

    /// Executes a Quick-Dock pinned button action (`chip:<trigger>`, `qp:settings`, `cmd:<slug>`, `calc:`, URL).
    pub(super) fn activate_dock_item(&mut self, idx: usize) {
        let action = self
            .config
            .read()
            .quick_dock
            .items
            .get(idx)
            .map(|i| i.action.clone());
        let Some(action) = action else {
            return;
        };
        self.dock_focused = None;

        if let Some(trigger) = action.strip_prefix("chip:") {
            let bangs = self.config.read().bangs.clone();
            if let Some(chip) = ModeChip::from_trigger(trigger, &bangs) {
                self.input.clear_text_only();
                self.input.active_chip = Some(chip.clone());
                self.on_chip_activated(chip);
            }
        } else if action == "qp:settings" {
            self.hide(false);
            let _ = unsafe {
                PostMessageW(Some(self.host_hwnd), wm::OPEN_SETTINGS, WPARAM(0), LPARAM(0))
            };
        } else if let Some(slug) = action.strip_prefix("cmd:") {
            if let Some(sys_act) = SystemQuickAction::from_slug(slug) {
                match execute_system_action(sys_act) {
                    Ok(outcome) => self.apply_exec_outcome(outcome),
                    Err(err) => {
                        self.status_notice = Some(err);
                        self.repaint();
                    }
                }
            }
        } else if action == "calc:" {
            self.input.set_text("=");
            self.on_input_changed();
        } else if action.starts_with("http://") || action.starts_with("https://") {
            let _ = shell_open(&action, None, None, false);
            self.hide(true);
        } else if shell_open(&action, None, None, false).is_ok() {
            self.hide(true);
        }
    }

    /// Executes the selected row (or commits an active inline file rename).
    pub(super) fn activate_row(&mut self, abs_idx: usize, force_admin: bool) {
        if let Some(ModeChip::Rename { target }) = self.input.active_chip.clone() {
            let new_name = self.input.text.trim().to_string();
            match rename_file_inline(&target, &new_name) {
                Ok(new_path) => {
                    self.plugins.notify_file_renamed(&target, &new_path);
                    self.input.active_chip = None;
                    self.input.clear_text_only();
                    self.status_notice = Some("Renamed".to_string());
                    self.on_input_changed();
                }
                Err(err) => {
                    self.status_notice = Some(err);
                    self.repaint();
                }
            }
            return;
        }

        let Some(mut result) = self.results.get(abs_idx).cloned() else {
            return;
        };

        if let ResultAction::OpenAiChat {
            session_id: Some(sid),
        } = &result.action
        {
            if self.ai.select_session(sid) {
                self.ai_view_state.reset_for_session();
                self.ai_view_state.scroll_to_bottom();
                self.on_input_changed();
            }
            return;
        }

        if force_admin
            && let ResultAction::ShellOpen { run_as_admin, .. } = &mut result.action
        {
            *run_as_admin = true;
        }

        let raw_query = self.input.text.clone();
        let trimmed = raw_query.trim();
        let cfg_guard = self.config.read();
        let ctx = AppContext {
            config: &cfg_guard,
            host_hwnd: self.host_hwnd,
            palette_hwnd: self.hwnd,
            prev_fg_hwnd: self.prev_fg_hwnd,
            raw_query: &raw_query,
            trimmed_query: trimmed,
            has_editable_caret: self.has_editable_caret,
        };

        let outcome = if result.kind == ResultKind::ClipboardItem {
            self.clipboard.execute(&result, &ctx)
        } else {
            self.plugins.execute_result(&result, &ctx, &self.config)
        };
        drop(cfg_guard);

        match outcome {
            Ok(out) => self.apply_exec_outcome(out),
            Err(err) => {
                self.status_notice = Some(err);
                self.repaint();
            }
        }
    }

    fn apply_exec_outcome(&mut self, outcome: ExecOutcome) {
        match outcome {
            ExecOutcome::HideAndReset => self.hide(true),
            ExecOutcome::HideKeepState => self.hide(false),
            ExecOutcome::KeepOpenStatus(msg) => {
                self.status_notice = Some(msg);
                self.repaint();
            }
            ExecOutcome::SwitchToAskAndSend(prompt) => {
                self.input.clear_text_only();
                self.input.active_chip = Some(ModeChip::Ask);
                self.status_notice = None;
                let cfg_snap = self.config.read().clone();
                if let Err(err) = self.ai.submit_prompt(&prompt, Vec::new(), None, &cfg_snap) {
                    self.status_notice = Some(err);
                }
                self.ai_view_state.scroll_to_bottom();
                self.on_input_changed();
            }
            ExecOutcome::OpenSettings => {
                self.hide(false);
                let _ = unsafe {
                    PostMessageW(Some(self.host_hwnd), wm::OPEN_SETTINGS, WPARAM(0), LPARAM(0))
                };
            }
            ExecOutcome::ReloadConfig => {
                let _ = unsafe {
                    PostMessageW(Some(self.host_hwnd), wm::RELOAD_CONFIG, WPARAM(0), LPARAM(0))
                };
            }
            ExecOutcome::ClearIconCache => {
                self.icons.clear_cache();
                self.status_notice = Some("Icon cache cleared".to_string());
                self.repaint();
            }
            ExecOutcome::RequestExit => {
                let _ = unsafe {
                    PostMessageW(Some(self.host_hwnd), wm::REQUEST_EXIT, WPARAM(0), LPARAM(0))
                };
            }
        }
    }

    /// Toggles the pinned flag on the selected clipboard row (`Ctrl+P`).
    pub(super) fn toggle_pin_selected_clip(&mut self) {
        if let Some(res) = self.results.get(self.selected_idx)
            && let ResultAction::PasteClipboardClip { clip_id } = &res.action
        {
            self.clipboard.toggle_pin(clip_id);
            self.on_input_changed();
        }
    }

    /// Deletes the selected clipboard clip (`Delete` in `cb` mode).
    pub(super) fn delete_selected_clip(&mut self) {
        if let Some(res) = self.results.get(self.selected_idx)
            && let ResultAction::PasteClipboardClip { clip_id } = &res.action
        {
            if let Some(p) = self.clipboard.image_path_for(clip_id) {
                self.icons.invalidate_thumbnail(&p);
            }
            self.clipboard.remove_clip(clip_id);
            self.on_input_changed();
        }
    }

    /// Saves the current unsent `?` draft and starts a fresh AI chat (`Ctrl+N`).
    pub(super) fn start_fresh_ai_chat(&mut self) {
        self.stash_ai_draft_if_active();
        self.ai.start_new_chat();
        self.ai_view_state.reset_for_session();
        self.input.clear_text_only();
        self.input.quoted_reply = None;
        self.input.attached_images.clear();
        self.status_notice = None;
        self.on_input_changed();
    }

    /// Stages any attached images and dispatches the active `?` prompt via `AiRuntime`.
    pub(super) fn dispatch_ai_prompt(&mut self) {
        let prompt = self.input.text.trim().to_string();
        if prompt.is_empty() && self.input.attached_images.is_empty() {
            return;
        }

        let mut staged = Vec::with_capacity(self.input.attached_images.len());
        for path in &self.input.attached_images {
            match self.ai.store.stage_attachment_file(path) {
                Ok(p) => staged.push(p),
                Err(_) => staged.push(path.clone()),
            }
        }
        let quote = self.input.quoted_reply.take();
        self.input.clear_text_only();
        self.input.attached_images.clear();
        self.status_notice = None;

        let cfg_snap = self.config.read().clone();
        if let Err(err) = self
            .ai
            .submit_prompt(&prompt, staged, quote.as_deref(), &cfg_snap)
        {
            self.status_notice = Some(err);
        }
        self.ai_view_state.scroll_to_bottom();
        self.on_input_changed();
    }

    /// Handles clicks on interactive elements inside the `?` AI chat viewport.
    pub(super) fn handle_chat_click(&mut self, dip_x: f32, dip_y: f32) {
        let hit = self
            .chat_hits
            .iter()
            .rev()
            .find(|h| h.rect().contains(dip_x, dip_y))
            .cloned();
        let Some(target) = hit else {
            return;
        };

        match target {
            ChatHitTarget::Markdown(MdHitTarget::CopyCode { copy_id, code, .. }) => {
                if write_clipboard_text(&code).is_ok() {
                    self.ai_view_state.copied_code_id = Some(copy_id);
                    self.repaint();
                }
            }
            ChatHitTarget::Markdown(MdHitTarget::Link { url, .. }) => {
                let _ = shell_open(&url, None, None, false);
            }
            ChatHitTarget::CopyMessage {
                message_id,
                content,
                ..
            } => {
                if write_clipboard_text(&content).is_ok() {
                    self.ai_view_state.copied_message_id = Some(message_id);
                    self.repaint();
                }
            }
            ChatHitTarget::QuoteMessage { snippet, .. } => {
                self.input.quoted_reply = Some(snippet);
                self.recompute_layout_and_repaint(false);
            }
            ChatHitTarget::RetryLast { .. } => {
                let cfg_snap = self.config.read().clone();
                if let Err(err) = self.ai.retry_last_turn(&cfg_snap) {
                    self.status_notice = Some(err);
                }
                self.ai_view_state.scroll_to_bottom();
                self.recompute_layout_and_repaint(false);
            }
            ChatHitTarget::ToggleReasoning { message_id, .. } => {
                self.ai_view_state.toggle_reasoning(&message_id);
                self.repaint();
            }
            ChatHitTarget::RemovePendingImage { index, .. } => {
                if index < self.input.attached_images.len() {
                    self.input.attached_images.remove(index);
                    self.recompute_layout_and_repaint(false);
                }
            }
            ChatHitTarget::ClearQuote { .. } => {
                self.input.quoted_reply = None;
                self.recompute_layout_and_repaint(false);
            }
        }
    }

    /// Preserves unsent `?` input and quoted-reply text when hiding or switching chats.
    pub(super) fn stash_ai_draft_if_active(&mut self) {
        if self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai)
            && (!self.input.text.is_empty() || self.input.quoted_reply.is_some())
        {
            self.ai
                .save_draft(&self.input.text, self.input.quoted_reply.clone());
            self.ai_chat_drafts.insert(
                "active".into(),
                (self.input.text.clone(), self.input.quoted_reply.clone()),
            );
        }
    }
}
