use windows::Win32::Graphics::Direct2D::{D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_TEXT_RANGE, IDWriteTextLayout,
};

use crate::config::{
    AppConfig, CaretStyle, DockStyle, IconMode, IconTint, ListMode, ResolvedTheme, Rgba,
    SelectionStyle,
};

use super::input::InputState;
use super::layout::{PopoverState, RectF};
use super::render::{PaletteRenderer, RenderFrame};

impl PaletteRenderer {
    /// Renders the search bar chrome: optional Quote Reply bar, attached image chips,
    /// active Mode Chip, right-aligned Status Pill, input text, selection, ghost text, and caret.
    pub(super) fn draw_input_bar(
        &self,
        cfg: &AppConfig,
        theme: &ResolvedTheme,
        f: &RenderFrame<'_>,
    ) {
        self.draw_quote_bar(theme, f);
        self.draw_attached_images_bar(theme, f);

        if let (Some(chip), Some(rc)) = (&f.input.active_chip, f.layout.chip_rect) {
            self.fill_rr(rc, 7.0, theme.chip_bg);
            self.stroke_rr(rc, 7.0, theme.chip_border, 1.0);
            let pad = RectF::new(rc.x + 9.0, rc.y, (rc.w - 14.0).max(12.0), rc.h);
            self.draw_text(&chip.display_label(), &self.chip_fmt, pad, theme.accent);
        }

        if let (Some(pill), Some(prc)) = (f.status_pill, f.layout.status_pill_rect) {
            self.fill_rr(prc, 12.0, theme.chip_bg);
            self.stroke_rr(prc, 12.0, theme.chip_border.with_alpha(95), 0.75);
            let pad = RectF::new(prc.x + 10.0, prc.y, (prc.w - 16.0).max(12.0), prc.h);
            self.draw_text(pill, &self.chip_fmt, pad, theme.accent);
        }

        let tr = f.layout.text_rect;
        if f.input.text.is_empty() {
            self.draw_text(placeholder_for(f.input), &self.input_fmt, tr, theme.text_muted);
            if f.caret_visible {
                let h = (tr.h - 4.0).clamp(16.0, 26.0);
                self.draw_caret(cfg.caret_style, theme, tr.x, tr.y + 2.0, h, false);
            }
            return;
        }

        let display = if f.input.ghost_suffix.is_empty() {
            f.input.text.clone()
        } else {
            format!("{}{}", f.input.text, f.input.ghost_suffix)
        };
        let Ok(layout) = self.build_input_layout(&display, tr.w, tr.h + 8.0) else {
            return;
        };

        self.draw_input_selection(&layout, theme, f.input, tr);
        let focus_space = self.style_ghost_and_focus_char(&layout, cfg, theme, f.input, tr);

        if let Some(txt) = self.brush(theme.text_primary) {
            let mut origin = D2D1_ELLIPSE::default().point;
            origin.x = tr.x;
            origin.y = tr.y;
            unsafe {
                self.rt.DrawTextLayout(
                    origin,
                    &layout,
                    &txt,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }

        if let Some(sr) = focus_space {
            let underline = RectF::new(sr.x, sr.y + sr.h - 2.5, sr.w.max(7.0), 2.5);
            self.fill_rr(underline, 1.0, theme.accent);
        } else if f.caret_visible {
            let caret_u16 = f.input.caret_utf16_offset() as u32;
            let (mut cx, mut cy, mut hm) = (0.0f32, 0.0f32, DWRITE_HIT_TEST_METRICS::default());
            if unsafe { layout.HitTestTextPosition(caret_u16, false, &mut cx, &mut cy, &mut hm) }
                .is_ok()
            {
                let ch = (hm.height.max(self.font_size * 1.2) - 2.0).max(14.0);
                self.draw_caret(
                    cfg.caret_style,
                    theme,
                    tr.x + cx,
                    tr.y + cy + 1.0,
                    ch,
                    f.input.focus_char_utf16().is_some(),
                );
            }
        }
    }

    fn draw_quote_bar(&self, theme: &ResolvedTheme, f: &RenderFrame<'_>) {
        let (Some(quote), Some(qrc)) = (&f.input.quoted_reply, f.layout.quote_rect) else {
            return;
        };
        self.fill_rr(qrc, 6.0, theme.chip_bg);
        self.fill_rr(RectF::new(qrc.x + 1.0, qrc.y + 3.0, 2.5, qrc.h - 6.0), 1.2, theme.accent);
        let single_line: String = quote.split_whitespace().collect::<Vec<_>>().join(" ");
        let label = format!("Replying to: {single_line}");
        let inner = RectF::new(qrc.x + 10.0, qrc.y, (qrc.w - 46.0).max(20.0), qrc.h);
        self.draw_text(&label, &self.sub_fmt, inner, theme.text_secondary);
        let hint_rc = RectF::new(qrc.right() - 34.0, qrc.y, 28.0, qrc.h);
        self.draw_text("Esc", &self.badge_fmt, hint_rc, theme.text_muted);
    }

    fn draw_attached_images_bar(&self, theme: &ResolvedTheme, f: &RenderFrame<'_>) {
        let Some(irc) = f.layout.images_rect else {
            return;
        };
        if f.input.attached_images.is_empty() {
            return;
        }
        let mut x = irc.x;
        let max_x = irc.right();
        for path in &f.input.attached_images {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image");
            let short = if name.chars().count() > 18 {
                format!("{}…", name.chars().take(17).collect::<String>())
            } else {
                name.to_string()
            };
            let chip_w = ((short.chars().count() as f32) * 6.8 + 18.0).clamp(52.0, 150.0);
            if x + chip_w > max_x {
                break;
            }
            let chip_rc = RectF::new(x, irc.y, chip_w, irc.h);
            self.fill_rr(chip_rc, 6.0, theme.hover_bg);
            self.stroke_rr(chip_rc, 6.0, theme.chip_border.with_alpha(95), 0.75);
            let txt_rc = RectF::new(chip_rc.x + 7.0, chip_rc.y, (chip_rc.w - 14.0).max(12.0), chip_rc.h);
            self.draw_text(&short, &self.sub_fmt, txt_rc, theme.accent);
            x += chip_w + 6.0;
        }
    }

    fn draw_input_selection(
        &self,
        layout: &IDWriteTextLayout,
        theme: &ResolvedTheme,
        input: &InputState,
        tr: RectF,
    ) {
        if !input.has_selection() {
            return;
        }
        let (s16, e16) = input.selection_utf16_range();
        let len = (e16 - s16) as u32;
        let mut count = 0u32;
        let _ = unsafe { layout.HitTestTextRange(s16 as u32, len, tr.x, tr.y, None, &mut count) };
        if count == 0 {
            return;
        }
        let mut rects = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
        if unsafe {
            layout.HitTestTextRange(s16 as u32, len, tr.x, tr.y, Some(&mut rects), &mut count)
        }
        .is_ok()
        {
            let col = theme.accent.with_alpha(90);
            for m in &rects[..(count as usize)] {
                self.fill_rr(RectF::new(m.left, m.top, m.width.max(2.0), m.height), 3.0, col);
            }
        }
    }

    fn style_ghost_and_focus_char(
        &self,
        layout: &IDWriteTextLayout,
        cfg: &AppConfig,
        theme: &ResolvedTheme,
        input: &InputState,
        tr: RectF,
    ) -> Option<RectF> {
        let main_u16 = input.text.encode_utf16().count() as u32;
        let ghost_u16 = input.ghost_suffix.encode_utf16().count() as u32;
        if ghost_u16 > 0
            && let Some(muted) = self.brush(theme.text_muted)
        {
            let range = DWRITE_TEXT_RANGE {
                startPosition: main_u16,
                length: ghost_u16,
            };
            let _ = unsafe { layout.SetDrawingEffect(&muted, range) };
        }

        if cfg.caret_style == CaretStyle::FocusChar
            && let Some((pos, len, is_space)) = input.focus_char_utf16()
        {
            if !is_space {
                let range = DWRITE_TEXT_RANGE {
                    startPosition: pos,
                    length: len,
                };
                let _ = unsafe { layout.SetFontSize(self.font_size * 1.24, range) };
                let _ = unsafe { layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, range) };
                if let Some(acc) = self.brush(theme.accent) {
                    let _ = unsafe { layout.SetDrawingEffect(&acc, range) };
                }
            } else {
                let (mut x, mut y, mut hm) =
                    (0.0f32, 0.0f32, DWRITE_HIT_TEST_METRICS::default());
                if unsafe { layout.HitTestTextPosition(pos, false, &mut x, &mut y, &mut hm) }
                    .is_ok()
                {
                    return Some(RectF::new(
                        tr.x + hm.left,
                        tr.y + hm.top,
                        hm.width.max(7.0),
                        hm.height,
                    ));
                }
            }
        }
        None
    }

    fn draw_caret(
        &self,
        style: CaretStyle,
        theme: &ResolvedTheme,
        x: f32,
        y: f32,
        h: f32,
        has_focus_char: bool,
    ) {
        match style {
            CaretStyle::Thin => self.fill_rr(RectF::new(x, y, 1.5, h), 0.5, theme.accent),
            CaretStyle::Medium => self.fill_rr(RectF::new(x, y, 2.8, h), 1.2, theme.accent),
            CaretStyle::Underline => {
                self.fill_rr(RectF::new(x, y + h - 2.2, 9.0, 2.2), 1.0, theme.accent)
            }
            CaretStyle::Block => {
                self.fill_rr(RectF::new(x, y, 8.5, h), 2.0, theme.accent.with_alpha(120))
            }
            CaretStyle::FocusChar if !has_focus_char => {
                self.fill_rr(RectF::new(x, y, 1.8, h), 0.5, theme.accent)
            }
            CaretStyle::FocusChar => {}
        }
    }

    /// Renders the Quick-Dock pinned action strip (`RoundedPills`, `GhostText`, or `IconOnly`).
    pub(super) fn draw_quick_dock(
        &self,
        cfg: &AppConfig,
        theme: &ResolvedTheme,
        f: &RenderFrame<'_>,
    ) {
        let Some(dock_rc) = f.layout.dock_rect else {
            return;
        };
        let sep_y = if dock_rc.y <= f.layout.input_rect.y {
            dock_rc.bottom()
        } else {
            dock_rc.y
        };
        self.draw_line(14.0, sep_y, f.layout.width_dip - 14.0, sep_y, theme.divider, 1.0);

        for (idx, (item, rc)) in cfg
            .quick_dock
            .items
            .iter()
            .zip(f.layout.dock_rects.iter())
            .enumerate()
        {
            let focused = f.dock_focused == Some(idx);
            let hovered = f.dock_hovered == Some(idx);

            match cfg.quick_dock.style {
                DockStyle::RoundedPills => {
                    let fill = if focused {
                        theme.chip_bg
                    } else if hovered {
                        theme.hover_bg
                    } else {
                        theme.divider
                    };
                    self.fill_rr(*rc, 8.0, fill);
                    if focused {
                        self.stroke_rr(*rc, 8.0, theme.selection_border, 1.0);
                    }
                }
                DockStyle::GhostText | DockStyle::IconOnly => {
                    if focused {
                        self.fill_rr(*rc, 6.0, theme.chip_bg);
                    } else if hovered {
                        self.fill_rr(*rc, 6.0, theme.hover_bg);
                    }
                }
            }

            let text_col = if focused {
                theme.accent
            } else {
                theme.text_secondary
            };
            let label = if cfg.quick_dock.style == DockStyle::IconOnly {
                item.label
                    .chars()
                    .next()
                    .map_or_else(String::new, |c| c.to_ascii_uppercase().to_string())
            } else {
                item.label.clone()
            };
            let pad = RectF::new(rc.x + 8.0, rc.y, (rc.w - 14.0).max(10.0), rc.h);
            self.draw_text(&label, &self.chip_fmt, pad, text_col);
        }
    }

    /// Renders visible result rows, icons/thumbnails, gliding selection pill, badge, and scrollbar.
    pub(super) fn draw_rows(
        &self,
        cfg: &AppConfig,
        theme: &ResolvedTheme,
        f: &RenderFrame<'_>,
    ) {
        let div_y = if f.layout.bottom_anchor {
            f.layout.rows_rect.bottom()
        } else {
            f.layout.rows_rect.y
        };
        self.draw_line(14.0, div_y, f.layout.width_dip - 14.0, div_y, theme.divider, 1.0);

        if let Some(sel_rc) = f.layout.row_rects.get(f.selected_idx) {
            let anim_rc = RectF::new(sel_rc.x, f.selection_y_anim, sel_rc.w, sel_rc.h);
            self.draw_selection_bg(cfg.selection_style, theme, anim_rc);
        }

        let show_icon = cfg.icons.mode != IconMode::Hidden;
        let icon_sz = (cfg.icons.size as f32).clamp(14.0, 22.0);

        for (i, (row, rc)) in f.rows.iter().zip(f.layout.row_rects.iter()).enumerate() {
            if f.hovered_idx == Some(i) && f.selected_idx != i {
                self.fill_rr(*rc, 8.0, theme.hover_bg);
            }

            let text_x = if show_icon {
                let icon_rc = RectF::new(
                    rc.x + 10.0,
                    rc.y + (rc.h - icon_sz) * 0.5,
                    icon_sz,
                    icon_sz,
                );
                let icon_tint =
                    if row.pinned || i == f.selected_idx || cfg.icons.tint == IconTint::Accent {
                        theme.accent
                    } else {
                        theme.text_secondary
                    };

                let drew_thumb = row
                    .thumb_path
                    .as_deref()
                    .is_some_and(|p| f.icons.draw_image_thumbnail(&self.rt, p, icon_rc, 1.0));

                if !drew_thumb {
                    if let (Some(hint), Some(brush)) = (&row.icon, self.brush(icon_tint)) {
                        f.icons.draw_icon(
                            &self.rt,
                            &self.d2d_factory,
                            &brush,
                            hint,
                            &row.title,
                            &row.subtitle,
                            icon_tint,
                            icon_rc,
                        );
                    } else {
                        let dot_sz = if row.pinned { 9.0 } else { 7.5 };
                        let dot_rc = RectF::new(
                            rc.x + 12.0,
                            rc.y + (rc.h - dot_sz) * 0.5,
                            dot_sz,
                            dot_sz,
                        );
                        self.fill_rr(dot_rc, dot_sz * 0.5, icon_tint);
                    }
                }
                rc.x + 10.0 + icon_sz + 10.0
            } else {
                rc.x + 12.0
            };

            let badge_text = if !row.badge.is_empty() {
                row.badge.as_str()
            } else if cfg.list_mode == ListMode::Categorized {
                row.category.as_deref().unwrap_or("")
            } else {
                ""
            };

            let badge_w = if badge_text.is_empty() { 0.0 } else { 98.0 };
            let text_w = (rc.right() - text_x - badge_w - 14.0).max(60.0);

            if row.subtitle.is_empty() {
                let tr = RectF::new(text_x, rc.y, text_w, rc.h);
                self.draw_text(&row.title, &self.title_fmt, tr, theme.text_primary);
            } else {
                let title_rc = RectF::new(text_x, rc.y + 4.0, text_w, rc.h * 0.52);
                let sub_rc = RectF::new(text_x, rc.y + rc.h * 0.50, text_w, rc.h * 0.44);
                self.draw_text(&row.title, &self.title_fmt, title_rc, theme.text_primary);
                self.draw_text(&row.subtitle, &self.sub_fmt, sub_rc, theme.text_secondary);
            }

            if !badge_text.is_empty() {
                let brc = RectF::new(rc.right() - badge_w - 10.0, rc.y, badge_w, rc.h);
                self.draw_text(badge_text, &self.badge_fmt, brc, theme.text_muted);
            }
        }

        let vis = f.rows.len();
        if f.total_rows > vis && vis > 0 {
            let track_h = (f.layout.rows_rect.h - 12.0).max(20.0);
            let thumb_h = (track_h * (vis as f32 / f.total_rows as f32)).clamp(24.0, track_h);
            let max_off = (f.total_rows - vis).max(1) as f32;
            let frac = (f.scroll_offset as f32 / max_off).clamp(0.0, 1.0);
            let thumb_y = f.layout.rows_rect.y + 6.0 + (track_h - thumb_h) * frac;
            self.fill_rr(
                RectF::new(f.layout.width_dip - 7.0, thumb_y, 3.5, thumb_h),
                1.75,
                theme.text_muted.with_alpha(125),
            );
        }
    }

    fn draw_selection_bg(&self, style: SelectionStyle, theme: &ResolvedTheme, rc: RectF) {
        match style {
            SelectionStyle::Pill => self.fill_rr(rc, 8.0, theme.selection_bg),
            SelectionStyle::Tint => self.fill_rr(rc, 6.0, theme.accent.with_alpha(58)),
            SelectionStyle::Outline => {
                self.fill_rr(rc, 8.0, theme.selection_bg.with_alpha(24));
                self.stroke_rr(rc, 8.0, theme.selection_border, 1.25);
            }
            SelectionStyle::Stripe => {
                self.fill_rr(rc, 6.0, theme.hover_bg);
                let bar = RectF::new(rc.x + 2.0, rc.y + 7.0, 3.2, (rc.h - 14.0).max(8.0));
                self.fill_rr(bar, 1.6, theme.accent);
            }
            SelectionStyle::Glow => {
                self.fill_rr(rc, 9.0, theme.accent.with_alpha(48));
                self.stroke_rr(rc, 9.0, theme.accent.with_alpha(150), 1.5);
            }
        }
    }

    /// Renders a 100% solid opaque Context Menu or `Ctrl+M` Model Switcher over a dimmed scrim.
    pub(super) fn draw_opaque_popover(
        &self,
        theme: &ResolvedTheme,
        f: &RenderFrame<'_>,
        pop: &PopoverState,
        radius: f32,
    ) {
        let full = RectF::new(0.5, 0.5, f.layout.width_dip - 1.0, f.render_height_dip - 1.0);
        self.fill_rr(full, radius, theme.scrim);

        let Some(pr) = f.layout.popover_rect else {
            return;
        };
        self.fill_rr(pr, 10.0, theme.bg_solid);
        self.stroke_rr(pr, 10.0, theme.selection_border, 1.0);

        if !pop.title.is_empty() {
            let hdr = RectF::new(pr.x + 12.0, pr.y + 4.0, (pr.w - 24.0).max(40.0), 24.0);
            self.draw_text(&pop.title, &self.sub_fmt, hdr, theme.text_muted);
            self.draw_line(pr.x + 10.0, pr.y + 28.0, pr.right() - 10.0, pr.y + 28.0, theme.divider, 1.0);
        }

        for (idx, (item, irc)) in pop
            .items
            .iter()
            .zip(f.layout.popover_item_rects.iter())
            .enumerate()
        {
            if idx == pop.selected {
                self.fill_rr(*irc, 6.0, theme.selection_bg);
            } else if pop.hovered == Some(idx) {
                self.fill_rr(*irc, 6.0, theme.hover_bg);
            }

            if item.active {
                let dot = RectF::new(irc.x + 6.0, irc.y + (irc.h - 6.0) * 0.5, 6.0, 6.0);
                self.fill_rr(dot, 3.0, theme.accent);
            }

            let col = if item.destructive {
                Rgba::rgb(0xF8, 0x71, 0x71)
            } else if item.active {
                theme.accent
            } else {
                theme.text_primary
            };
            let lbl_x = irc.x + if item.active { 18.0 } else { 10.0 };
            let detail_w = if item.detail.is_empty() { 0.0 } else { 78.0 };
            let lbl_w = (irc.right() - lbl_x - detail_w - 8.0).max(40.0);
            self.draw_text(&item.label, &self.title_fmt, RectF::new(lbl_x, irc.y, lbl_w, irc.h), col);

            if !item.detail.is_empty() {
                let drc = RectF::new(irc.right() - detail_w - 6.0, irc.y, detail_w, irc.h);
                self.draw_text(&item.detail, &self.badge_fmt, drc, theme.text_muted);
            }
        }
    }
}

fn placeholder_for(input: &InputState) -> &'static str {
    match &input.active_chip {
        Some(c) if c.is_ai() => "Ask anything… (Ctrl+M model, Ctrl+N new, Ctrl+O image)",
        Some(c) if c.is_no_focus_cb() => "Clipboard history — ↑↓ Enter paste, Ctrl+P pin, Del remove",
        Some(c) if c.is_rename() => "Type new filename and press Enter…",
        Some(c) => match c.canonical_trigger() {
            "app" => "Filter installed apps…",
            "f" => "Search indexed files or type a path…",
            "set" => "Search Windows Settings…",
            "pwr" => "Select Windows Power Plan…",
            "cmd" => "Run a system quick action…",
            _ => "Type search query…",
        },
        None => "Type to search apps, files, settings, math, or '?' for AI…",
    }
}
