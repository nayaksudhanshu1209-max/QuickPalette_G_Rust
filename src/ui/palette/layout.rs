use std::path::PathBuf;
use std::time::Instant;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use crate::config::{AppConfig, ChatInputPosition, DockPosition, DockStyle, SearchBoxPosition};
use crate::plugins::types::IconHint;

use super::input::InputState;

/// Simple DIP rectangle shared between layout hit-testing and Direct2D rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }

    pub fn to_rounded(self, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: self.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        }
    }
}

/// View-model for a single visible row inside the palette list.
#[derive(Debug, Clone, Default)]
pub struct PaletteRowView {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub category: Option<String>,
    pub pinned: bool,
    pub icon: Option<IconHint>,
    pub thumb_path: Option<PathBuf>,
}

/// Single selectable action inside an opaque popover (Context Menu or `Ctrl+M` Model Switcher).
#[derive(Debug, Clone)]
pub struct PopoverEntry {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub active: bool,
    pub destructive: bool,
}

/// 100% solid opaque popover drawn over a dimmed palette scrim.
#[derive(Debug, Clone)]
pub struct PopoverState {
    pub kind: PopoverKind,
    pub title: String,
    pub items: Vec<PopoverEntry>,
    pub selected: usize,
    pub hovered: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverKind {
    ModelSwitcher,
    ContextMenu,
}

impl PopoverState {
    pub fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let len = self.items.len() as isize;
        let next = (self.selected as isize + delta).rem_euclid(len);
        self.selected = next as usize;
    }

    pub fn selected_entry(&self) -> Option<&PopoverEntry> {
        self.items.get(self.selected)
    }
}

/// Interactive region hit by a mouse coordinate inside the palette window (in DIPs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    None,
    InputText,
    ModeChip,
    StatusPill,
    DockItem(usize),
    Row(usize),
    ChatArea,
    PopoverItem(usize),
    PopoverScrim,
}

/// Computed DIP geometry for a single frame of the palette window.
#[derive(Debug, Clone, Default)]
pub struct PaletteLayout {
    pub width_dip: f32,
    pub height_dip: f32,
    pub bottom_anchor: bool,
    pub input_rect: RectF,
    pub chip_rect: Option<RectF>,
    pub status_pill_rect: Option<RectF>,
    pub quote_rect: Option<RectF>,
    pub images_rect: Option<RectF>,
    pub text_rect: RectF,
    pub dock_rect: Option<RectF>,
    pub dock_rects: Vec<RectF>,
    pub chat_rect: Option<RectF>,
    pub rows_rect: RectF,
    /// Visual row rects aligned 1-to-1 with `visible_rows` slice indices (`0` = #1 match).
    /// When `bottom_anchor == true`, index `0` sits directly above the search box.
    pub row_rects: Vec<RectF>,
    pub popover_rect: Option<RectF>,
    pub popover_item_rects: Vec<RectF>,
}

impl PaletteLayout {
    /// Computes deterministic DIP geometry for `Top` or `Bottom` search box placement,
    /// multi-line input height, optional quote/image bars, Quick-Dock, AI chat viewport,
    /// result rows, and popover.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        cfg: &AppConfig,
        input: &InputState,
        width_dip: f32,
        input_text_h: f32,
        visible_row_count: usize,
        chat_viewport_h: f32,
        has_status_pill: bool,
        status_pill_text: Option<&str>,
        popover: Option<&PopoverState>,
    ) -> Self {
        let bottom_anchor = cfg.search_box_position == SearchBoxPosition::Bottom;
        let pad_x = 14.0f32;
        let inner_w = (width_dip - pad_x * 2.0).max(160.0);

        let quote_h = if input.quoted_reply.is_some() { 26.0 } else { 0.0 };
        let images_h = if !input.attached_images.is_empty() { 26.0 } else { 0.0 };
        let extra_chrome = quote_h + images_h;
        let input_box_h = (input_text_h.max(24.0) + 26.0 + extra_chrome).clamp(50.0, 180.0);

        let show_chat = chat_viewport_h > 1.0;
        let show_dock = !show_chat
            && cfg.quick_dock.enabled
            && !cfg.quick_dock.items.is_empty()
            && input.active_chip.is_none()
            && input.is_empty();
        let dock_h = if show_dock { 36.0 } else { 0.0 };

        let eff_rows = if show_chat { 0 } else { visible_row_count };
        let row_h = cfg.row_height as f32;
        let rows_pad_v = if eff_rows > 0 { 8.0 } else { 0.0 };
        let rows_h = if eff_rows > 0 {
            (eff_rows as f32) * row_h + rows_pad_v * 2.0
        } else {
            0.0
        };

        let mut total_h = if show_chat {
            input_box_h + chat_viewport_h
        } else {
            input_box_h + dock_h + rows_h
        };
        if let Some(pop) = popover {
            let min_pop_h = 68.0 + (pop.items.len().min(10) as f32) * 32.0;
            total_h = total_h.max(min_pop_h);
        }

        // Order vertical bands depending on AI chat mode or Top vs Bottom placement.
        let (rows_y, input_y, dock_y, chat_rect) = if show_chat {
            let (in_y, ch_y) = if cfg.ai.chat_input_position == ChatInputPosition::Bottom {
                (chat_viewport_h, 0.0)
            } else {
                (0.0, input_box_h)
            };
            (
                0.0,
                in_y,
                None,
                Some(RectF::new(0.0, ch_y, width_dip, chat_viewport_h)),
            )
        } else if bottom_anchor {
            let r_y = 0.0;
            if show_dock && cfg.quick_dock.position == DockPosition::Above {
                (r_y, rows_h + dock_h, Some(rows_h), None)
            } else if show_dock {
                (r_y, rows_h, Some(rows_h + input_box_h), None)
            } else {
                (r_y, rows_h, None, None)
            }
        } else if show_dock && cfg.quick_dock.position == DockPosition::Above {
            (dock_h + input_box_h, dock_h, Some(0.0), None)
        } else if show_dock {
            (input_box_h + dock_h, 0.0, Some(input_box_h), None)
        } else {
            (input_box_h, 0.0, None, None)
        };

        let input_rect = RectF::new(0.0, input_y, width_dip, input_box_h);
        let mut cursor_y = input_y + 10.0;

        let quote_rect = if quote_h > 0.0 {
            let rc = RectF::new(pad_x, cursor_y, inner_w, 22.0);
            cursor_y += quote_h;
            Some(rc)
        } else {
            None
        };

        let images_rect = if images_h > 0.0 {
            let rc = RectF::new(pad_x, cursor_y, inner_w, 22.0);
            cursor_y += images_h;
            Some(rc)
        } else {
            None
        };

        let text_area_h = (input_y + input_box_h - cursor_y - 10.0).max(22.0);
        let mut text_x = pad_x;

        let chip_rect = input.active_chip.as_ref().map(|chip| {
            let lbl = chip.display_label();
            let cw = ((lbl.chars().count() as f32) * 7.8 + 20.0).clamp(46.0, 140.0);
            let cy = cursor_y + ((text_area_h - 24.0) * 0.5).max(0.0);
            let rc = RectF::new(text_x, cy, cw, 24.0);
            text_x += cw + 10.0;
            rc
        });

        let status_pill_rect = if has_status_pill {
            let pill_len = status_pill_text.map_or(8, |s| s.chars().count());
            let pw = ((pill_len as f32) * 7.2 + 22.0).clamp(64.0, 210.0);
            let py = cursor_y + ((text_area_h - 24.0) * 0.5).max(0.0);
            Some(RectF::new(width_dip - pad_x - pw, py, pw, 24.0))
        } else {
            None
        };

        let right_edge = status_pill_rect.map_or(width_dip - pad_x, |r| r.x - 10.0);
        let text_rect = RectF::new(text_x, cursor_y, (right_edge - text_x).max(60.0), text_area_h);

        let (dock_rect, dock_rects) = if let Some(dy) = dock_y {
            let d_rc = RectF::new(0.0, dy, width_dip, dock_h);
            let rects = compute_dock_item_rects(cfg, pad_x, dy, inner_w, dock_h);
            (Some(d_rc), rects)
        } else {
            (None, Vec::new())
        };

        let rows_rect = RectF::new(0.0, rows_y, width_dip, rows_h);
        let mut row_rects = Vec::with_capacity(eff_rows);
        for i in 0..eff_rows {
            // In Bottom placement, flip visual row order so #1 sits directly above the search box.
            let visual_slot = if bottom_anchor {
                eff_rows - 1 - i
            } else {
                i
            };
            let ry = rows_y + rows_pad_v + (visual_slot as f32) * row_h;
            row_rects.push(RectF::new(
                8.0,
                ry + 1.0,
                (width_dip - 16.0).max(80.0),
                (row_h - 2.0).max(24.0),
            ));
        }

        let (popover_rect, popover_item_rects) = compute_popover_rects(popover, width_dip, total_h);

        Self {
            width_dip,
            height_dip: total_h,
            bottom_anchor,
            input_rect,
            chip_rect,
            status_pill_rect,
            quote_rect,
            images_rect,
            text_rect,
            dock_rect,
            dock_rects,
            chat_rect,
            rows_rect,
            row_rects,
            popover_rect,
            popover_item_rects,
        }
    }

    /// Hit-tests a DIP mouse position `(px, py)` against the active layout layers.
    pub fn hit_test(&self, px: f32, py: f32) -> HitTarget {
        if let Some(pop_rc) = self.popover_rect {
            for (idx, irc) in self.popover_item_rects.iter().enumerate() {
                if irc.contains(px, py) {
                    return HitTarget::PopoverItem(idx);
                }
            }
            if pop_rc.contains(px, py) {
                return HitTarget::None;
            }
            return HitTarget::PopoverScrim;
        }

        if let Some(rc) = self.status_pill_rect
            && rc.contains(px, py)
        {
            return HitTarget::StatusPill;
        }
        if let Some(rc) = self.chip_rect
            && rc.contains(px, py)
        {
            return HitTarget::ModeChip;
        }
        for (idx, rc) in self.dock_rects.iter().enumerate() {
            if rc.contains(px, py) {
                return HitTarget::DockItem(idx);
            }
        }
        if let Some(rc) = self.chat_rect
            && rc.contains(px, py)
        {
            return HitTarget::ChatArea;
        }
        for (idx, rc) in self.row_rects.iter().enumerate() {
            if rc.contains(px, py) {
                return HitTarget::Row(idx);
            }
        }
        if self.input_rect.contains(px, py) {
            return HitTarget::InputText;
        }
        HitTarget::None
    }
}

fn compute_dock_item_rects(
    cfg: &AppConfig,
    pad_x: f32,
    dock_y: f32,
    inner_w: f32,
    dock_h: f32,
) -> Vec<RectF> {
    let items = &cfg.quick_dock.items;
    let mut rects = Vec::with_capacity(items.len());
    let mut x = pad_x;
    let gap = 8.0;
    let pill_h = 26.0;
    let y = dock_y + (dock_h - pill_h) * 0.5;
    let max_x = pad_x + inner_w;

    for item in items {
        let w = match cfg.quick_dock.style {
            DockStyle::IconOnly => 30.0,
            DockStyle::RoundedPills | DockStyle::GhostText => {
                ((item.label.chars().count() as f32) * 7.4 + 20.0).clamp(48.0, 140.0)
            }
        };
        if x + w > max_x && !rects.is_empty() {
            break;
        }
        rects.push(RectF::new(x, y, w.min(max_x - x), pill_h));
        x += w + gap;
    }
    rects
}

fn compute_popover_rects(
    popover: Option<&PopoverState>,
    width_dip: f32,
    height_dip: f32,
) -> (Option<RectF>, Vec<RectF>) {
    let Some(pop) = popover else {
        return (None, Vec::new());
    };
    let pw = (width_dip * 0.52).clamp(240.0, 360.0);
    let row_h = 32.0;
    let hdr_h = if pop.title.is_empty() { 8.0 } else { 30.0 };
    let max_h = (height_dip - 16.0).max(80.0);
    let ph = (hdr_h + (pop.items.len() as f32) * row_h + 10.0).min(max_h);
    let pr = RectF::new((width_dip - pw) * 0.5, (height_dip - ph) * 0.5, pw, ph);

    let mut item_rects = Vec::with_capacity(pop.items.len());
    for idx in 0..pop.items.len() {
        let iy = pr.y + hdr_h + (idx as f32) * row_h;
        if iy + row_h > pr.bottom() - 4.0 {
            break;
        }
        item_rects.push(RectF::new(pr.x + 6.0, iy, pr.w - 12.0, row_h - 2.0));
    }
    (Some(pr), item_rects)
}

/// Smooth exponential-decay animator for Fade-In, Height Rollout, and Selection Pill Glide.
/// Reports `is_active() == false` once settled so the window timer stops (`0%` idle CPU).
#[derive(Debug, Clone)]
pub struct PaletteAnimator {
    pub alpha: f32,
    pub target_alpha: f32,
    pub height_dip: f32,
    pub target_height_dip: f32,
    pub selection_y: f32,
    pub target_selection_y: f32,
    selection_initialized: bool,
    last_tick: Instant,
}

impl Default for PaletteAnimator {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            target_alpha: 1.0,
            height_dip: 56.0,
            target_height_dip: 56.0,
            selection_y: 0.0,
            target_selection_y: 0.0,
            selection_initialized: false,
            last_tick: Instant::now(),
        }
    }
}

impl PaletteAnimator {
    pub fn start_open(&mut self, target_h: f32, smooth: bool) {
        self.last_tick = Instant::now();
        self.target_alpha = 1.0;
        self.target_height_dip = target_h;
        self.selection_initialized = false;
        if smooth {
            self.alpha = 0.08;
            self.height_dip = (target_h * 0.86).max(48.0);
        } else {
            self.alpha = 1.0;
            self.height_dip = target_h;
        }
    }

    pub fn set_targets(&mut self, target_h: f32, target_sel_y: Option<f32>, smooth: bool) {
        self.target_height_dip = target_h;
        if !smooth {
            self.height_dip = target_h;
        }
        if let Some(sy) = target_sel_y {
            self.target_selection_y = sy;
            if !smooth || !self.selection_initialized {
                self.selection_y = sy;
                self.selection_initialized = true;
            }
        } else {
            self.selection_initialized = false;
        }
    }

    /// Advances active animations using frame-rate-independent exponential smoothing (`1..=10`).
    /// Returns `true` while further frames are needed, `false` once completely settled.
    pub fn tick(&mut self, smooth: bool, speed: u32) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;

        if !smooth {
            self.alpha = self.target_alpha;
            self.height_dip = self.target_height_dip;
            self.selection_y = self.target_selection_y;
            return false;
        }

        // Speed 1..=10 maps to decay lambda 8.0..=35.0 rad/s.
        let lambda = 5.0 + (speed.clamp(1, 10) as f32) * 3.0;
        let factor = 1.0 - (-lambda * dt).exp();

        let mut moving = false;
        moving |= step_toward(&mut self.alpha, self.target_alpha, factor, 0.004);
        moving |= step_toward(&mut self.height_dip, self.target_height_dip, factor, 0.45);
        if self.selection_initialized {
            moving |= step_toward(&mut self.selection_y, self.target_selection_y, factor * 1.15, 0.35);
        }
        moving
    }

    pub fn is_active(&self) -> bool {
        (self.alpha - self.target_alpha).abs() > 0.004
            || (self.height_dip - self.target_height_dip).abs() > 0.45
            || (self.selection_initialized && (self.selection_y - self.target_selection_y).abs() > 0.35)
    }
}

fn step_toward(cur: &mut f32, target: f32, factor: f32, eps: f32) -> bool {
    let diff = target - *cur;
    if diff.abs() <= eps {
        *cur = target;
        false
    } else {
        *cur += diff * factor.clamp(0.05, 1.0);
        true
    }
}
