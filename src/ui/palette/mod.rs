pub mod actions;
pub mod events;
pub mod input;
pub mod layout;
pub mod render;
pub mod render_panels;

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::RwLock;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GWLP_USERDATA, GetWindowLongPtrW,
    HWND_TOPMOST, KillTimer, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ACTIVATE,
    WM_CHAR, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::ai::AiRuntime;
use crate::config::{AppConfig, SearchBoxPosition};
use crate::hooks::{HookManager, wm};
use crate::icons::IconEngine;
use crate::plugins::PluginRegistry;
use crate::plugins::clipboard::ClipboardPlugin;
use crate::plugins::types::SearchResult;
use crate::ui::markdown::{AiChatViewState, ChatHitTarget};
use crate::win_utils::shell_ops::has_active_editable_caret;
use crate::win_utils::{
    MonitorWorkArea, capture_foreground_window, compute_palette_rect, force_foreground_window,
    restore_foreground_window, work_area_for_window,
};

use self::input::{InputState, ModeChip};
use self::layout::{PaletteAnimator, PaletteLayout, PaletteRowView, PopoverState};
use self::render::{PaletteRenderer, RenderFrame};

const PALETTE_CLASS_NAME: PCWSTR = w!("QuickPaletteOverlayClass");
const TIMER_ANIM: usize = 1;
const TIMER_CARET: usize = 2;
const AI_AUTO_RESUME_SECS: u64 = 60;

/// Frameless topmost Direct2D layered command palette window.
pub struct PaletteWindow {
    pub(super) hwnd: HWND,
    pub(super) host_hwnd: HWND,
    pub(super) config: Arc<RwLock<AppConfig>>,
    pub(super) plugins: Arc<PluginRegistry>,
    pub(super) clipboard: Arc<ClipboardPlugin>,
    pub(super) icons: Arc<IconEngine>,
    pub(super) ai: Arc<AiRuntime>,
    pub(super) renderer: PaletteRenderer,
    pub(super) input: InputState,
    pub(super) layout: PaletteLayout,
    pub(super) animator: PaletteAnimator,
    pub(super) results: Vec<SearchResult>,
    pub(super) rows: Vec<PaletteRowView>,
    pub(super) selected_idx: usize,
    pub(super) scroll_offset: usize,
    pub(super) hovered_vis_idx: Option<usize>,
    pub(super) dock_focused: Option<usize>,
    pub(super) dock_hovered: Option<usize>,
    pub(super) popover: Option<PopoverState>,
    pub(super) ai_view_state: AiChatViewState,
    pub(super) chat_hits: Vec<ChatHitTarget>,
    pub(super) visible: bool,
    pub(super) no_focus_cb: bool,
    pub(super) suppress_deactivate: bool,
    pub(super) dragging_input: bool,
    pub(super) has_editable_caret: bool,
    pub(super) status_notice: Option<String>,
    pub(super) ai_chat_drafts: HashMap<String, (String, Option<String>)>,
    pub(super) prev_fg_hwnd: Option<HWND>,
    pub(super) work_area: MonitorWorkArea,
    caret_visible: bool,
    anim_timer_on: bool,
    caret_timer_on: bool,
    last_ai_hide: Option<Instant>,
}

impl PaletteWindow {
    pub fn create(
        hinstance: HINSTANCE,
        host_hwnd: HWND,
        config: Arc<RwLock<AppConfig>>,
        plugins: Arc<PluginRegistry>,
        clipboard: Arc<ClipboardPlugin>,
        icons: Arc<IconEngine>,
        ai: Arc<AiRuntime>,
    ) -> Result<Box<Self>, String> {
        register_palette_class(hinstance)?;
        let renderer = PaletteRenderer::new(&config.read())?;
        let ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style, PALETTE_CLASS_NAME, w!("QuickPalette"), WS_POPUP,
                0, 0, 680, 60, None, None, Some(hinstance), None,
            )
        }
        .map_err(|e| format!("CreateWindowExW failed for PaletteWindow: {e}"))?;

        let mut boxed = Box::new(Self {
            hwnd,
            host_hwnd,
            config,
            plugins,
            clipboard,
            icons,
            ai,
            renderer,
            input: InputState::new(),
            layout: PaletteLayout::default(),
            animator: PaletteAnimator::default(),
            results: Vec::new(),
            rows: Vec::new(),
            selected_idx: 0,
            scroll_offset: 0,
            hovered_vis_idx: None,
            dock_focused: None,
            dock_hovered: None,
            popover: None,
            ai_view_state: AiChatViewState::new(),
            chat_hits: Vec::new(),
            visible: false,
            no_focus_cb: false,
            suppress_deactivate: false,
            dragging_input: false,
            has_editable_caret: false,
            status_notice: None,
            ai_chat_drafts: HashMap::new(),
            prev_fg_hwnd: None,
            work_area: work_area_for_window(None),
            caret_visible: true,
            anim_timer_on: false,
            caret_timer_on: false,
            last_ai_hide: None,
        });

        let ptr = (&mut *boxed as *mut PaletteWindow) as isize;
        unsafe {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
        }
        Ok(boxed)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn toggle(&mut self) {
        if self.visible {
            if self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai) {
                self.last_ai_hide = Some(Instant::now());
            }
            self.hide(false);
        } else {
            self.show_with_resume_check();
        }
    }

    pub fn show_root(&mut self) {
        self.last_ai_hide = None;
        self.input.reset_all();
        self.popover = None;
        self.dock_focused = None;
        self.status_notice = None;
        self.show_internal();
    }

    fn show_with_resume_check(&mut self) {
        let within_60s = self
            .last_ai_hide
            .is_some_and(|t| t.elapsed() <= Duration::from_secs(AI_AUTO_RESUME_SECS));
        let was_ai = self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai);

        if !(within_60s && was_ai) {
            if was_ai {
                self.stash_ai_draft_if_active();
            }
            self.input.reset_all();
            self.popover = None;
            self.dock_focused = None;
            self.status_notice = None;
        }
        self.show_internal();
    }

    fn show_internal(&mut self) {
        self.prev_fg_hwnd = capture_foreground_window().filter(|&h| h != self.hwnd);
        self.has_editable_caret = self
            .prev_fg_hwnd
            .is_some_and(has_active_editable_caret);
        self.work_area = work_area_for_window(self.prev_fg_hwnd);
        self.visible = true;
        self.caret_visible = true;
        self.hovered_vis_idx = None;
        self.dock_hovered = None;
        self.refresh_rows();
        self.recompute_layout_and_repaint(true);

        let show_cmd = if self.no_focus_cb { SW_SHOWNOACTIVATE } else { SW_SHOW };
        let swp_flags = SWP_NOMOVE
            | SWP_NOSIZE
            | if self.no_focus_cb { SWP_NOACTIVATE } else { Default::default() };
        unsafe {
            let _ = ShowWindow(self.hwnd, show_cmd);
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, swp_flags);
        }

        if self.no_focus_cb {
            if let Some(fg) = self.prev_fg_hwnd {
                restore_foreground_window(fg);
            }
        } else {
            force_foreground_window(self.hwnd);
            self.start_caret_timer();
        }
    }

    pub fn hide(&mut self, reset_immediately: bool) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.popover = None;
        self.dragging_input = false;
        self.stop_anim_timer();
        self.stop_caret_timer();
        self.exit_no_focus_cb_if_needed();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }

        if reset_immediately {
            self.last_ai_hide = None;
            self.input.reset_all();
            self.results.clear();
            self.rows.clear();
            self.chat_hits.clear();
            self.selected_idx = 0;
            self.scroll_offset = 0;
        }
    }

    pub fn reload_config(&mut self) {
        let cfg = self.config.read().clone();
        self.renderer.sync_fonts(&cfg);
        if self.visible {
            self.refresh_rows();
            self.recompute_layout_and_repaint(false);
        }
    }

    pub fn on_clipboard_update(&mut self) {
        if self.visible && (self.no_focus_cb || (self.input.active_chip.is_none() && self.input.is_empty())) {
            self.refresh_rows();
            self.recompute_layout_and_repaint(false);
        }
    }

    pub fn on_ai_updated(&mut self) {
        if self.visible && self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai) {
            self.recompute_layout_and_repaint(false);
        }
    }

    pub fn on_icon_ready(&mut self) {
        if self.visible {
            if self.input.active_chip.as_ref().is_none_or(|c| !c.is_ai()) {
                self.refresh_rows();
                self.recompute_layout_and_repaint(false);
            } else {
                self.repaint();
            }
        }
    }

    pub fn destroy(&mut self) {
        self.hide(true);
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }

    pub(super) fn on_chip_activated(&mut self, chip: ModeChip) {
        self.status_notice = None;
        if chip.is_no_focus_cb() {
            self.enter_no_focus_cb();
        } else {
            self.exit_no_focus_cb_if_needed();
        }
        if chip.is_ai() {
            self.ai_view_state.scroll_to_bottom();
        }
        self.on_input_changed();
    }

    pub(super) fn on_input_changed(&mut self) {
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.hovered_vis_idx = None;
        self.refresh_rows();
        self.reset_caret_blink();
        self.recompute_layout_and_repaint(false);
    }

    pub(super) fn viewport_capacity(&self) -> usize {
        self.config.read().max_results.clamp(3, 15) as usize
    }

    pub(super) fn step_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            return;
        }
        let len = self.rows.len() as isize;
        self.selected_idx = (self.selected_idx as isize + delta).rem_euclid(len) as usize;
        self.clamp_selection_and_scroll();
        self.sync_selection_anim_target();
        self.repaint();
    }

    pub(super) fn clamp_selection_and_scroll(&mut self) {
        if self.rows.is_empty() {
            self.selected_idx = 0;
            self.scroll_offset = 0;
            return;
        }
        self.selected_idx = self.selected_idx.min(self.rows.len() - 1);
        let cap = self.viewport_capacity();
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + cap {
            self.scroll_offset = self.selected_idx + 1 - cap;
        }
    }

    pub(super) fn should_show_ai_chat_view(&self) -> bool {
        self.input.active_chip.as_ref().is_some_and(ModeChip::is_ai)
            && (self.ai.active_session().is_some() || self.ai.is_generating())
    }

    pub(super) fn recompute_layout_and_repaint(&mut self, is_opening: bool) {
        let cfg = self.config.read().clone();
        let max_dip_w = ((self.work_area.width - 16) as f32 / self.work_area.scale).max(320.0);
        let max_dip_h = ((self.work_area.height - 32) as f32 / self.work_area.scale).max(240.0);
        let width_dip = (cfg.win_width as f32).min(max_dip_w);
        let pill_text = self.active_status_pill(&cfg);
        let input_h = self
            .renderer
            .measure_input_height(&self.input.text, (width_dip - 160.0).max(160.0));
        let vis_count = self.visible_rows_slice().len();

        let chat_viewport_h = if self.should_show_ai_chat_view() {
            let pct = (cfg.ai.max_height_percent.clamp(35, 80) as f32) / 100.0;
            (max_dip_h * pct - 90.0).clamp(220.0, 520.0)
        } else {
            0.0
        };

        self.layout = PaletteLayout::compute(
            &cfg,
            &self.input,
            width_dip,
            input_h,
            vis_count,
            chat_viewport_h,
            pill_text.is_some(),
            pill_text.as_deref(),
            self.popover.as_ref(),
        );

        let vis_sel = self.selected_idx.saturating_sub(self.scroll_offset);
        let sel_y = self.layout.row_rects.get(vis_sel).map(|r| r.y);
        if is_opening {
            self.animator.start_open(self.layout.height_dip, cfg.smooth_animations);
            if let Some(sy) = sel_y {
                self.animator.selection_y = sy;
                self.animator.target_selection_y = sy;
            }
        } else {
            self.animator.set_targets(self.layout.height_dip, sel_y, cfg.smooth_animations);
        }

        if self.animator.is_active() {
            self.start_anim_timer();
        }
        self.repaint();
    }

    pub(super) fn repaint(&mut self) {
        if !self.visible {
            return;
        }
        let cfg = self.config.read().clone();
        let theme = cfg.resolve_theme();
        let pill = self.active_status_pill(&cfg);
        let render_h = self.animator.height_dip.max(48.0);
        let px_w = (self.layout.width_dip * self.work_area.scale).ceil() as i32;
        let px_h = (render_h * self.work_area.scale).ceil() as i32;
        let rect = compute_palette_rect(
            &self.work_area,
            px_w,
            px_h,
            cfg.y_offset_percent,
            cfg.search_box_position == SearchBoxPosition::Bottom,
        );

        let ai_session = self
            .layout
            .chat_rect
            .and_then(|_| self.ai.active_session());
        let ai_banner = self.layout.chat_rect.and_then(|_| self.ai.status_banner());
        let ai_generating = self.ai.is_generating();

        let cap = cfg.max_results.clamp(3, 15) as usize;
        let vis_rows: &[PaletteRowView] = if self.rows.is_empty() {
            &[]
        } else {
            let start = self.scroll_offset.min(self.rows.len());
            let end = (start + cap).min(self.rows.len());
            &self.rows[start..end]
        };
        let vis_sel = self.selected_idx.saturating_sub(self.scroll_offset);
        let frame = RenderFrame {
            screen_left: rect.left,
            screen_top: rect.top,
            render_height_dip: render_h,
            dpi_scale: self.work_area.scale,
            alpha_mult: self.animator.alpha,
            layout: &self.layout,
            rows: vis_rows,
            icons: &self.icons,
            ai_session: ai_session.as_ref(),
            ai_status_banner: ai_banner.as_deref(),
            ai_generating,
            selected_idx: vis_sel,
            hovered_idx: self.hovered_vis_idx,
            dock_focused: self.dock_focused,
            dock_hovered: self.dock_hovered,
            selection_y_anim: self.animator.selection_y,
            scroll_offset: self.scroll_offset,
            total_rows: self.rows.len(),
            caret_visible: self.caret_visible && !self.no_focus_cb,
            input: &self.input,
            status_pill: pill.as_deref(),
            popover: self.popover.as_ref(),
        };
        if let Ok(hits) =
            self.renderer
                .render_and_present(self.hwnd, &cfg, &theme, &frame, &mut self.ai_view_state)
        {
            self.chat_hits = hits;
        }
    }

    fn enter_no_focus_cb(&mut self) {
        if self.no_focus_cb {
            return;
        }
        self.no_focus_cb = true;
        self.stop_caret_timer();
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 as isize));
        }
        HookManager::set_no_focus_cb_active(true);
        if let Some(fg) = self.prev_fg_hwnd {
            restore_foreground_window(fg);
        }
    }

    pub(super) fn exit_no_focus_cb_if_needed(&mut self) {
        if !self.no_focus_cb {
            return;
        }
        self.no_focus_cb = false;
        HookManager::set_no_focus_cb_active(false);
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE.0 as isize));
        }
    }

    fn visible_rows_slice(&self) -> &[PaletteRowView] {
        if self.rows.is_empty() {
            return &[];
        }
        let start = self.scroll_offset.min(self.rows.len());
        let end = (start + self.viewport_capacity()).min(self.rows.len());
        &self.rows[start..end]
    }

    fn sync_selection_anim_target(&mut self) {
        let vis_sel = self.selected_idx.saturating_sub(self.scroll_offset);
        let smooth = self.config.read().smooth_animations;
        let sel_y = self.layout.row_rects.get(vis_sel).map(|r| r.y);
        self.animator.set_targets(self.layout.height_dip, sel_y, smooth);
        if self.animator.is_active() {
            self.start_anim_timer();
        }
    }

    fn start_anim_timer(&mut self) {
        if !self.anim_timer_on {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None);
            }
            self.anim_timer_on = true;
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_timer_on {
            let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_ANIM) };
            self.anim_timer_on = false;
        }
    }

    fn start_caret_timer(&mut self) {
        if !self.caret_timer_on {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_CARET, 530, None);
            }
            self.caret_timer_on = true;
        }
    }

    fn stop_caret_timer(&mut self) {
        if self.caret_timer_on {
            let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_CARET) };
            self.caret_timer_on = false;
        }
    }

    pub(super) fn reset_caret_blink(&mut self) {
        self.caret_visible = true;
        if self.visible && !self.no_focus_cb {
            self.stop_caret_timer();
            self.start_caret_timer();
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_ANIM => {
                let (smooth, speed) = {
                    let c = self.config.read();
                    (c.smooth_animations, c.animation_speed)
                };
                let moving = self.animator.tick(smooth, speed);
                self.repaint();
                if !moving {
                    self.stop_anim_timer();
                }
            }
            TIMER_CARET => {
                self.caret_visible = !self.caret_visible;
                self.repaint();
            }
            _ => {}
        }
    }
}

fn register_palette_class(hinstance: HINSTANCE) -> Result<(), String> {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(palette_wnd_proc),
        hInstance: hinstance,
        lpszClassName: PALETTE_CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err("RegisterClassExW failed for QuickPaletteOverlayClass".to_string());
    }
    Ok(())
}

unsafe extern "system" fn palette_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut PaletteWindow;
    if !ptr.is_null() {
        let win = unsafe { &mut *ptr };
        let to_dip = |lp: LPARAM, scale: f32| -> (f32, f32) {
            (
                ((lp.0 & 0xFFFF) as i16 as f32) / scale,
                (((lp.0 >> 16) & 0xFFFF) as i16 as f32) / scale,
            )
        };

        match msg {
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) == 0
                    && win.visible
                    && !win.no_focus_cb
                    && !win.suppress_deactivate
                {
                    if win.input.active_chip.as_ref().is_some_and(ModeChip::is_ai) {
                        win.last_ai_hide = Some(Instant::now());
                    }
                    win.hide(false);
                }
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                win.handle_key_down(wparam.0 as u32);
                return LRESULT(0);
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    win.handle_char(ch);
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let (x, y) = to_dip(lparam, win.work_area.scale);
                win.handle_mouse_move(x, y);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let (x, y) = to_dip(lparam, win.work_area.scale);
                win.handle_lbutton_down(x, y);
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                win.handle_lbutton_up();
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let (x, y) = to_dip(lparam, win.work_area.scale);
                win.handle_rbutton_up(x, y);
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                win.handle_mouse_wheel(((wparam.0 >> 16) & 0xFFFF) as i16);
                return LRESULT(0);
            }
            WM_TIMER => {
                win.on_timer(wparam.0);
                return LRESULT(0);
            }
            wm::NOFOCUS_KEY => {
                win.handle_no_focus_key(wparam.0 as u32, lparam.0 as usize);
                return LRESULT(0);
            }
            wm::NOFOCUS_DISMISS => {
                win.hide(true);
                return LRESULT(0);
            }
            wm::NOFOCUS_WHEEL => {
                win.handle_mouse_wheel((wparam.0 & 0xFFFF) as i16);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
