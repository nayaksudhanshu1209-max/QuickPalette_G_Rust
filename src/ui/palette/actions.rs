use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::config::AppConfig;
use crate::hooks::wm;
use crate::win_utils::clipboard_io::write_clipboard_text;
use crate::win_utils::shell_open;

use super::PaletteWindow;
use super::input::ModeChip;
use super::layout::{PaletteRowView, PopoverEntry, PopoverKind, PopoverState};

impl PaletteWindow {
    /// Populates Phase 1 rows for the active mode chip or root query.
    /// In Phase 2 this delegates to the single-owner plugin registry and 2-pass quota ranker.
    pub(super) fn refresh_rows(&mut self) {
        self.rows.clear();
        let q = self.input.text.trim();

        match &self.input.active_chip {
            Some(ModeChip::Clipboard) => {
                self.rows.push(PaletteRowView {
                    id: "cb:ready".into(),
                    title: "Clipboard history listener active".into(),
                    subtitle: "Phase 3 connects persistent text & lossless PNG clipboard storage"
                        .into(),
                    badge: "No-Focus".into(),
                    category: Some("Clipboard".into()),
                    pinned: false,
                });
            }
            Some(ModeChip::Ask) => {
                let label = self
                    .config
                    .read()
                    .active_ai_model()
                    .map(|m| m.label.clone())
                    .unwrap_or_else(|| "BYOM AI".into());
                self.rows.push(PaletteRowView {
                    id: "ai:ready".into(),
                    title: format!("Ask {label}"),
                    subtitle: "Press Ctrl+M to switch models or Ctrl+O to attach images".into(),
                    badge: "BYOM".into(),
                    category: Some("AI".into()),
                    pinned: false,
                });
            }
            Some(ModeChip::Rename { target }) => {
                let name = target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                self.rows.push(PaletteRowView {
                    id: "rename:confirm".into(),
                    title: format!("Rename \"{name}\""),
                    subtitle: if q.is_empty() {
                        "Type the new filename and press Enter".into()
                    } else {
                        format!("New name: {q}")
                    },
                    badge: "Enter".into(),
                    category: Some("Rename".into()),
                    pinned: false,
                });
            }
            Some(chip) => {
                self.rows.push(PaletteRowView {
                    id: format!("chip:{}", chip.canonical_trigger()),
                    title: format!("{} mode active", chip.display_label()),
                    subtitle: if q.is_empty() {
                        "Type to filter results (plugins connect in Phase 2)".into()
                    } else {
                        format!("Query: {q}")
                    },
                    badge: chip.display_label(),
                    category: Some(chip.display_label()),
                    pinned: false,
                });
            }
            None if !q.is_empty() => {
                self.rows.push(PaletteRowView {
                    id: "root:search".into(),
                    title: format!("Search for \"{q}\""),
                    subtitle:
                        "Press Enter to launch • Right-click or → for menu • Ctrl+, for Settings"
                            .into(),
                    badge: "Phase 1".into(),
                    category: Some("Search".into()),
                    pinned: false,
                });
            }
            None => {}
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

    /// Opens the 100% solid opaque Context Menu popover for the selected row.
    pub(super) fn open_row_context_menu(&mut self, abs_idx: usize) {
        let Some(row) = self.rows.get(abs_idx) else {
            return;
        };

        let items = if self.no_focus_cb {
            vec![
                PopoverEntry {
                    id: "paste".into(),
                    label: "Paste Now".into(),
                    detail: "Enter".into(),
                    active: false,
                    destructive: false,
                },
                PopoverEntry {
                    id: "pin".into(),
                    label: if row.pinned {
                        "Unpin Clip".into()
                    } else {
                        "Pin Clip".into()
                    },
                    detail: "Ctrl+P".into(),
                    active: row.pinned,
                    destructive: false,
                },
                PopoverEntry {
                    id: "remove".into(),
                    label: "Remove Clip".into(),
                    detail: "Del".into(),
                    active: false,
                    destructive: true,
                },
            ]
        } else {
            vec![
                PopoverEntry {
                    id: "open".into(),
                    label: "Open".into(),
                    detail: "Enter".into(),
                    active: false,
                    destructive: false,
                },
                PopoverEntry {
                    id: "copy_title".into(),
                    label: "Copy Title".into(),
                    detail: String::new(),
                    active: false,
                    destructive: false,
                },
                PopoverEntry {
                    id: "hide".into(),
                    label: "Hide Item".into(),
                    detail: String::new(),
                    active: false,
                    destructive: true,
                },
            ]
        };

        self.popover = Some(PopoverState {
            kind: PopoverKind::ContextMenu,
            title: row.title.clone(),
            items,
            selected: 0,
            hovered: None,
        });
        self.recompute_layout_and_repaint(false);
    }

    /// Dispatches the user's chosen action from the Model Switcher or Context Menu popover.
    pub(super) fn execute_popover_action(&mut self, kind: PopoverKind, action_id: &str) {
        match kind {
            PopoverKind::ModelSwitcher => {
                let mut cfg = self.config.write();
                if cfg.set_active_ai_model(action_id) {
                    let _ = cfg.save();
                }
            }
            PopoverKind::ContextMenu => match action_id {
                "open" | "paste" => self.activate_row(self.selected_idx),
                "pin" => self.toggle_pin_selected_clip(),
                "remove" if self.selected_idx < self.rows.len() => {
                    self.rows.remove(self.selected_idx);
                    self.clamp_selection_and_scroll();
                }
                "copy_title" => {
                    if let Some(row) = self.rows.get(self.selected_idx) {
                        let _ = write_clipboard_text(&row.title);
                    }
                }
                "hide" => {
                    if let Some(row) = self.rows.get(self.selected_idx) {
                        let id = row.id.clone();
                        let mut cfg = self.config.write();
                        cfg.hide_id(&id);
                        let _ = cfg.save();
                        drop(cfg);
                        self.rows.remove(self.selected_idx);
                        self.clamp_selection_and_scroll();
                    }
                }
                _ => {}
            },
        }
    }

    /// Executes a Quick-Dock pinned button action (`chip:<trigger>`, `qp:settings`, `calc:`, etc.).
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
        } else if action == "calc:" {
            self.input.set_text("=");
            self.on_input_changed();
        } else if action.starts_with("http://") || action.starts_with("https://") {
            let _ = shell_open(&action, None, None, false);
            self.hide(true);
        } else {
            self.status_notice = Some(format!("Action ready in Phase 2: {action}"));
            self.repaint();
        }
    }

    /// Activates the currently selected row (extended with plugin execution in Phase 2).
    pub(super) fn activate_row(&mut self, abs_idx: usize) {
        if self.rows.get(abs_idx).is_some() {
            self.hide(true);
        }
    }

    /// Toggles the pinned flag on the selected clipboard row (`Ctrl+P`).
    pub(super) fn toggle_pin_selected_clip(&mut self) {
        if let Some(row) = self.rows.get_mut(self.selected_idx) {
            row.pinned = !row.pinned;
            row.badge = if row.pinned {
                "Pinned".into()
            } else {
                String::new()
            };
            self.repaint();
        }
    }

    /// Saves the current unsent `?` draft and starts a fresh AI chat (`Ctrl+N`).
    pub(super) fn start_fresh_ai_chat(&mut self) {
        self.stash_ai_draft_if_active();
        self.input.clear_text_only();
        self.input.quoted_reply = None;
        self.input.attached_images.clear();
        self.status_notice = None;
        self.on_input_changed();
    }

    /// Dispatches the active `?` prompt (wired to the BYOM WinHTTP SSE engine in Phase 4).
    pub(super) fn dispatch_ai_prompt(&mut self) {
        if !self.input.text.trim().is_empty() || !self.input.attached_images.is_empty() {
            let label = self
                .config
                .read()
                .active_ai_model()
                .map(|m| m.label.clone())
                .unwrap_or_else(|| "BYOM AI".into());
            self.status_notice = Some(format!("{label} (Phase 4)"));
            self.repaint();
        }
    }

    /// Preserves unsent `?` input and quoted-reply text in `ai_chat_drafts` when hiding or switching.
    pub(super) fn stash_ai_draft_if_active(&mut self) {
        if self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai)
            && (!self.input.text.is_empty() || self.input.quoted_reply.is_some())
        {
            self.ai_chat_drafts.insert(
                "active".into(),
                (self.input.text.clone(), self.input.quoted_reply.clone()),
            );
        }
    }
}
