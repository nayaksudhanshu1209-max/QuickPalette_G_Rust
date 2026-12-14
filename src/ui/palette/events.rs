use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_1, VK_9, VK_A, VK_BACK, VK_C, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT, VK_M, VK_MENU, VK_N, VK_NEXT,
    VK_O, VK_OEM_COMMA, VK_P, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP, VK_V, VK_X,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::config::SearchBoxPosition;
use crate::hooks::{NOFOCUS_MOD_CTRL, NOFOCUS_MOD_SHIFT, wm};
use crate::ui::markdown::{ChatHitTarget, MdHitTarget};
use crate::win_utils::clipboard_io::{
    read_clipboard_image_png, read_clipboard_text, write_clipboard_text,
};
use crate::win_utils::shell_ops::pick_image_files;

use super::PaletteWindow;
use super::input::{BackspaceOutcome, EscLayerOutcome, MAX_ATTACHED_IMAGES, ModeChip};
use super::layout::HitTarget;

#[inline]
fn key_held(vk: u16) -> bool {
    (unsafe { GetKeyState(vk as i32) } as u16 & 0x8000) != 0
}

impl PaletteWindow {
    /// Handles `WM_KEYDOWN` / `WM_SYSKEYDOWN` on the focused palette window.
    pub(super) fn handle_key_down(&mut self, vk: u32) {
        let ctrl = key_held(VK_CONTROL.0);
        let shift = key_held(VK_SHIFT.0);
        let alt = key_held(VK_MENU.0);
        let vk16 = vk as u16;

        if self.popover.is_some() {
            self.handle_popover_key(vk16);
            return;
        }
        if ctrl && !alt && self.handle_ctrl_shortcut(vk16, shift) {
            return;
        }

        // Alt+1..9 quick-launches visible row #1..#9.
        if alt && !ctrl && (VK_1.0..=VK_9.0).contains(&vk16) {
            let abs = self.scroll_offset + (vk16 - VK_1.0) as usize;
            if abs < self.rows.len() {
                self.activate_row(abs, false);
            }
            return;
        }

        match vk16 {
            x if x == VK_ESCAPE.0 => self.handle_escape(),
            x if x == VK_RETURN.0 => self.handle_enter(shift, ctrl),
            x if x == VK_F2.0 && !ctrl && !alt => self.begin_inline_rename_for_selected(),
            x if x == VK_TAB.0 => {
                if !shift && self.input.accept_ghost_completion() {
                    self.on_input_changed();
                } else if !self.rows.is_empty() {
                    self.step_selection(if shift { -1 } else { 1 });
                }
            }
            x if x == VK_UP.0 => {
                if self.layout.chat_rect.is_some() && self.input.is_empty() {
                    self.ai_view_state.scroll_by(-48.0);
                    self.repaint();
                } else {
                    self.dock_focused = None;
                    self.step_selection(if self.is_bottom_anchor() { 1 } else { -1 });
                }
            }
            x if x == VK_DOWN.0 => {
                if self.layout.chat_rect.is_some() && self.input.is_empty() {
                    self.ai_view_state.scroll_by(48.0);
                    self.repaint();
                } else {
                    self.dock_focused = None;
                    self.step_selection(if self.is_bottom_anchor() { -1 } else { 1 });
                }
            }
            x if x == VK_PRIOR.0 => {
                if self.layout.chat_rect.is_some() {
                    self.ai_view_state.scroll_by(-180.0);
                    self.repaint();
                } else {
                    let p = self.viewport_capacity() as isize;
                    self.step_selection(if self.is_bottom_anchor() { p } else { -p });
                }
            }
            x if x == VK_NEXT.0 => {
                if self.layout.chat_rect.is_some() {
                    self.ai_view_state.scroll_by(180.0);
                    self.repaint();
                } else {
                    let p = self.viewport_capacity() as isize;
                    self.step_selection(if self.is_bottom_anchor() { -p } else { p });
                }
            }
            x if x == VK_LEFT.0 => {
                if self.can_navigate_dock() {
                    self.step_dock_focus(-1);
                } else {
                    self.dock_focused = None;
                    self.input.move_left(shift);
                    self.reset_caret_blink();
                    self.repaint();
                }
            }
            x if x == VK_RIGHT.0 => {
                if self.can_navigate_dock() {
                    self.step_dock_focus(1);
                } else if !shift && self.input.caret_is_at_end() && !self.results.is_empty() {
                    self.open_row_context_menu(self.selected_idx, false);
                } else {
                    self.dock_focused = None;
                    self.input.move_right(shift);
                    self.reset_caret_blink();
                    self.repaint();
                }
            }
            x if x == VK_HOME.0 => {
                self.dock_focused = None;
                self.input.move_home(shift);
                self.reset_caret_blink();
                self.repaint();
            }
            x if x == VK_END.0 => {
                self.dock_focused = None;
                self.input.move_end(shift);
                self.reset_caret_blink();
                self.repaint();
            }
            x if x == VK_BACK.0 => self.handle_backspace(),
            x if x == VK_DELETE.0 && self.input.delete_forward() => self.on_input_changed(),
            _ => {}
        }
    }

    /// Handles `Ctrl+<key>` palette shortcuts; returns `true` when consumed.
    fn handle_ctrl_shortcut(&mut self, vk16: u16, shift: bool) -> bool {
        let is_ai = self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai);
        let is_cb = self.input.active_chip.as_ref().is_some_and(ModeChip::is_no_focus_cb);

        match vk16 {
            x if x == VK_OEM_COMMA.0 => {
                self.hide(false);
                let _ = unsafe { PostMessageW(Some(self.host_hwnd), wm::OPEN_SETTINGS, WPARAM(0), LPARAM(0)) };
                true
            }
            x if x == VK_M.0 => {
                self.open_model_switcher();
                true
            }
            x if x == VK_N.0 && is_ai => {
                self.start_fresh_ai_chat();
                true
            }
            x if x == VK_O.0 && is_ai => {
                self.pick_and_attach_images();
                true
            }
            x if x == VK_P.0 && is_cb => {
                self.toggle_pin_selected_clip();
                true
            }
            x if x == VK_A.0 => {
                self.input.select_all();
                self.reset_caret_blink();
                self.repaint();
                true
            }
            x if x == VK_C.0 => {
                self.handle_copy_shortcut(shift);
                true
            }
            x if x == VK_X.0 => {
                if let Some(sel) = self.input.selected_text().map(str::to_string) {
                    let _ = write_clipboard_text(&sel);
                    let _ = self.input.backspace();
                    self.on_input_changed();
                }
                true
            }
            x if x == VK_V.0 => {
                self.handle_paste_shortcut();
                true
            }
            x if x == VK_BACK.0 => {
                if self.input.delete_word_backward() {
                    self.on_input_changed();
                }
                true
            }
            x if x == VK_DELETE.0 => {
                if self.input.delete_word_forward() {
                    self.on_input_changed();
                }
                true
            }
            x if x == VK_LEFT.0 => {
                self.input.move_word_left(shift);
                self.reset_caret_blink();
                self.repaint();
                true
            }
            x if x == VK_RIGHT.0 => {
                self.input.move_word_right(shift);
                self.reset_caret_blink();
                self.repaint();
                true
            }
            _ => false,
        }
    }

    fn handle_enter(&mut self, shift: bool, ctrl: bool) {
        let is_ai = self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai);
        if shift && !ctrl && is_ai {
            if self.input.insert_char('\n', true) {
                self.on_input_changed();
            }
            return;
        }
        if let Some(dock_idx) = self.dock_focused {
            self.activate_dock_item(dock_idx);
        } else if !self.rows.is_empty() {
            self.activate_row(self.selected_idx, ctrl && shift);
        } else if is_ai {
            self.dispatch_ai_prompt();
        }
    }

    /// Handles `WM_CHAR` typed text input and `<trigger> + Space` Mode Chip activation.
    pub(super) fn handle_char(&mut self, ch: char) {
        if self.popover.is_some() || ch.is_control() {
            return;
        }
        self.dock_focused = None;

        if ch == ' ' {
            let bangs = self.config.read().bangs.clone();
            if let Some(chip) = self.input.try_activate_chip_on_space(&bangs) {
                self.on_chip_activated(chip);
                return;
            }
        }

        let allow_nl = self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai);
        if self.input.insert_char(ch, allow_nl) {
            self.on_input_changed();
        }
    }

    /// Handles keys forwarded by `HookManager` while no-focus `cb` mode is active.
    pub(super) fn handle_no_focus_key(&mut self, vk: u32, mods: usize) {
        if !self.visible || !self.no_focus_cb {
            return;
        }
        let ctrl = (mods & NOFOCUS_MOD_CTRL) != 0;
        let shift = (mods & NOFOCUS_MOD_SHIFT) != 0;
        let vk16 = vk as u16;

        if self.popover.is_some() {
            self.handle_popover_key(vk16);
            return;
        }
        if ctrl && vk16 == VK_P.0 {
            self.toggle_pin_selected_clip();
            return;
        }

        match vk16 {
            x if x == VK_ESCAPE.0 => self.hide(true),
            x if x == VK_UP.0 => self.step_selection(if self.is_bottom_anchor() { 1 } else { -1 }),
            x if x == VK_DOWN.0 => self.step_selection(if self.is_bottom_anchor() { -1 } else { 1 }),
            x if x == VK_TAB.0 => self.step_selection(if shift { -1 } else { 1 }),
            x if x == VK_PRIOR.0 => {
                let p = self.viewport_capacity() as isize;
                self.step_selection(if self.is_bottom_anchor() { p } else { -p });
            }
            x if x == VK_NEXT.0 => {
                let p = self.viewport_capacity() as isize;
                self.step_selection(if self.is_bottom_anchor() { -p } else { p });
            }
            x if x == VK_RETURN.0 && !self.rows.is_empty() => {
                self.activate_row(self.selected_idx, false);
            }
            x if x == VK_DELETE.0 && self.selected_idx < self.rows.len() => {
                self.delete_selected_clip();
            }
            x if x == VK_RIGHT.0 && !self.results.is_empty() => {
                self.open_row_context_menu(self.selected_idx, false);
            }
            _ => {}
        }
    }

    pub(super) fn handle_mouse_move(&mut self, dip_x: f32, dip_y: f32) {
        if self.dragging_input {
            let off = self.renderer.hit_test_input(
                &self.input.text,
                dip_x - self.layout.text_rect.x,
                dip_y - self.layout.text_rect.y,
                self.layout.text_rect.w,
            );
            self.input.set_caret_from_utf16(off, true);
            self.repaint();
            return;
        }

        let target = self.layout.hit_test(dip_x, dip_y);
        let mut dirty = false;

        if let Some(pop) = self.popover.as_mut() {
            let new_hov = match target {
                HitTarget::PopoverItem(idx) => Some(idx),
                _ => None,
            };
            if pop.hovered != new_hov {
                pop.hovered = new_hov;
                dirty = true;
            }
        } else {
            let new_row = match target {
                HitTarget::Row(i) => Some(i),
                _ => None,
            };
            let new_dock = match target {
                HitTarget::DockItem(i) => Some(i),
                _ => None,
            };
            if self.hovered_vis_idx != new_row {
                self.hovered_vis_idx = new_row;
                dirty = true;
            }
            if self.dock_hovered != new_dock {
                self.dock_hovered = new_dock;
                dirty = true;
            }
            if target == HitTarget::ChatArea {
                let hov_code = self.chat_hits.iter().find_map(|h| match h {
                    ChatHitTarget::Markdown(MdHitTarget::CopyCode { copy_id, rect, .. })
                        if rect.contains(dip_x, dip_y) =>
                    {
                        Some(*copy_id)
                    }
                    _ => None,
                });
                if self.ai_view_state.hovered_copy_code_id != hov_code {
                    self.ai_view_state.hovered_copy_code_id = hov_code;
                    dirty = true;
                }
            } else if self.ai_view_state.hovered_copy_code_id.is_some() {
                self.ai_view_state.hovered_copy_code_id = None;
                dirty = true;
            }
        }
        if dirty {
            self.repaint();
        }
    }

    pub(super) fn handle_lbutton_down(&mut self, dip_x: f32, dip_y: f32) {
        match self.layout.hit_test(dip_x, dip_y) {
            HitTarget::PopoverScrim => {
                self.popover = None;
                self.recompute_layout_and_repaint(false);
            }
            HitTarget::PopoverItem(idx) => {
                if let Some(pop) = self.popover.take()
                    && let Some(entry) = pop.items.get(idx)
                {
                    self.execute_popover_action(pop.kind, &entry.id);
                }
                self.recompute_layout_and_repaint(false);
            }
            HitTarget::StatusPill => self.open_model_switcher(),
            HitTarget::ModeChip => {
                self.input.active_chip = None;
                self.exit_no_focus_cb_if_needed();
                self.on_input_changed();
            }
            HitTarget::DockItem(idx) => self.activate_dock_item(idx),
            HitTarget::Row(vis_idx) => {
                let abs = self.scroll_offset + vis_idx;
                if abs < self.rows.len() {
                    self.selected_idx = abs;
                    self.activate_row(abs, false);
                }
            }
            HitTarget::ChatArea => self.handle_chat_click(dip_x, dip_y),
            HitTarget::InputText => {
                self.dock_focused = None;
                let off = self.renderer.hit_test_input(
                    &self.input.text,
                    dip_x - self.layout.text_rect.x,
                    dip_y - self.layout.text_rect.y,
                    self.layout.text_rect.w,
                );
                self.input.set_caret_from_utf16(off, key_held(VK_SHIFT.0));
                self.dragging_input = true;
                let _ = unsafe { SetCapture(self.hwnd) };
                self.reset_caret_blink();
                self.repaint();
            }
            HitTarget::None => {}
        }
    }

    pub(super) fn handle_lbutton_up(&mut self) {
        if self.dragging_input {
            self.dragging_input = false;
            let _ = unsafe { ReleaseCapture() };
        }
    }

    pub(super) fn handle_rbutton_up(&mut self, dip_x: f32, dip_y: f32) {
        if let HitTarget::Row(vis_idx) = self.layout.hit_test(dip_x, dip_y) {
            let abs = self.scroll_offset + vis_idx;
            if abs < self.results.len() {
                self.selected_idx = abs;
                self.open_row_context_menu(abs, true);
            }
        }
    }

    pub(super) fn handle_mouse_wheel(&mut self, delta: i16) {
        if let Some(pop) = self.popover.as_mut() {
            pop.move_selection(if delta > 0 { -1 } else { 1 });
            self.repaint();
            return;
        }
        if self.layout.chat_rect.is_some() {
            let step = -(f32::from(delta) / 120.0) * 48.0;
            self.ai_view_state.scroll_by(step);
            self.repaint();
            return;
        }
        if self.rows.is_empty() {
            return;
        }
        let step = if delta > 0 { -1 } else { 1 };
        self.step_selection(if self.is_bottom_anchor() { -step } else { step });
    }

    fn handle_popover_key(&mut self, vk: u16) {
        match vk {
            x if x == VK_ESCAPE.0 || x == VK_LEFT.0 => {
                self.popover = None;
                self.recompute_layout_and_repaint(false);
            }
            x if x == VK_UP.0 => {
                if let Some(pop) = self.popover.as_mut() {
                    pop.move_selection(-1);
                }
                self.repaint();
            }
            x if x == VK_DOWN.0 || x == VK_TAB.0 => {
                if let Some(pop) = self.popover.as_mut() {
                    pop.move_selection(1);
                }
                self.repaint();
            }
            x if x == VK_RETURN.0 => {
                if let Some(pop) = self.popover.take()
                    && let Some(entry) = pop.selected_entry()
                {
                    self.execute_popover_action(pop.kind, &entry.id);
                }
                self.recompute_layout_and_repaint(false);
            }
            _ => {}
        }
    }

    fn handle_escape(&mut self) {
        if self.popover.take().is_some() {
            self.recompute_layout_and_repaint(false);
            return;
        }
        if self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai) && self.ai.is_generating() {
            self.ai.cancel_active();
            self.repaint();
            return;
        }
        match self.input.peel_esc_layer() {
            EscLayerOutcome::ClearedSelection
            | EscLayerOutcome::ClearedQuote
            | EscLayerOutcome::ClearedImages
            | EscLayerOutcome::CancelledRename => self.on_input_changed(),
            EscLayerOutcome::HidePalette => {
                self.stash_ai_draft_if_active();
                self.hide(true);
            }
        }
    }

    fn handle_backspace(&mut self) {
        self.dock_focused = None;
        match self.input.backspace() {
            BackspaceOutcome::None => {}
            BackspaceOutcome::ClearedChip => {
                self.exit_no_focus_cb_if_needed();
                self.on_input_changed();
            }
            BackspaceOutcome::TextChanged
            | BackspaceOutcome::ClearedQuote
            | BackspaceOutcome::RemovedImage => self.on_input_changed(),
        }
    }

    fn handle_copy_shortcut(&mut self, shift: bool) {
        if let Some(sel) = self.input.selected_text() {
            let _ = write_clipboard_text(sel);
        } else if !shift && !self.input.text.is_empty() {
            let _ = write_clipboard_text(&self.input.text);
        }
    }

    fn handle_paste_shortcut(&mut self) {
        let is_ai = self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai);
        if is_ai
            && self.input.attached_images.len() < MAX_ATTACHED_IMAGES
            && let Some(img) = read_clipboard_image_png()
            && let Ok(staged) = self.ai.store.stage_attachment_bytes(&img.png_bytes, "png")
            && self.input.attach_image(staged)
        {
            self.recompute_layout_and_repaint(false);
            return;
        }

        if let Some(txt) = read_clipboard_text(64 * 1024)
            && self.input.insert_str(&txt, is_ai)
        {
            self.on_input_changed();
        }
    }

    fn pick_and_attach_images(&mut self) {
        let remaining = MAX_ATTACHED_IMAGES.saturating_sub(self.input.attached_images.len());
        if remaining == 0 {
            return;
        }
        self.suppress_deactivate = true;
        let files = pick_image_files(Some(self.hwnd), remaining);
        self.suppress_deactivate = false;

        let mut added = false;
        for path in files {
            added |= self.input.attach_image(path);
        }
        if added {
            self.recompute_layout_and_repaint(false);
        }
    }

    fn can_navigate_dock(&self) -> bool {
        self.layout.dock_rect.is_some()
            && !self.layout.dock_rects.is_empty()
            && self.input.is_empty()
    }

    fn step_dock_focus(&mut self, delta: isize) {
        let len = self.layout.dock_rects.len() as isize;
        if len == 0 {
            return;
        }
        let next = match self.dock_focused {
            Some(cur) => (cur as isize + delta).rem_euclid(len) as usize,
            None => if delta >= 0 { 0 } else { (len - 1) as usize },
        };
        self.dock_focused = Some(next);
        self.repaint();
    }

    fn is_bottom_anchor(&self) -> bool {
        self.config.read().search_box_position == SearchBoxPosition::Bottom
    }
}
