use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ROUNDED_RECT, ID2D1DCRenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory,
    IDWriteTextFormat, IDWriteTextLayout,
};
use windows::core::{IUnknown, Interface, PCWSTR, w};

use crate::config::Rgba;
use crate::ui::palette::layout::RectF;
use crate::win_utils::to_wide_null;

use super::parser::{InlineSpan, ListMarker, MdBlock, TableAlign};

const BLOCK_GAP: f32 = 8.0;
const CODE_HEADER_H: f32 = 26.0;
const CODE_PAD_X: f32 = 10.0;
const CODE_PAD_Y: f32 = 8.0;
const QUOTE_INDENT: f32 = 14.0;
const LIST_GUTTER: f32 = 18.0;
const TABLE_CELL_PAD_X: f32 = 8.0;
const TABLE_CELL_PAD_Y: f32 = 5.0;

/// Theme palette tokens consumed by `MarkdownRenderer`.
#[derive(Debug, Clone, Copy)]
pub struct MdThemeColors {
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub link: Rgba,
    pub code_text: Rgba,
    pub code_bg: Rgba,
    pub code_header_bg: Rgba,
    pub code_border: Rgba,
    pub inline_code_fg: Rgba,
    pub math_bg: Rgba,
    pub math_fg: Rgba,
    pub quote_bar: Rgba,
    pub table_header_bg: Rgba,
    pub table_row_alt_bg: Rgba,
    pub table_border: Rgba,
    pub hr_color: Rgba,
}

/// Interactive state passed into a render pass for hover & copy confirmation feedback.
#[derive(Debug, Clone, Copy, Default)]
pub struct MdDrawState {
    pub hovered_copy_id: Option<usize>,
    pub copied_code_id: Option<usize>,
    /// Visible vertical viewport range in layout coordinates (`[min_y, max_y]`) for culling.
    pub viewport_top: f32,
    pub viewport_bottom: f32,
}

/// Interactive hit-target collected during rendering for mouse click/hover handling.
#[derive(Debug, Clone)]
pub enum MdHitTarget {
    CopyCode {
        copy_id: usize,
        code: String,
        rect: RectF,
    },
    Link {
        url: String,
        rect: RectF,
    },
}

/// Result of a layout/render pass.
#[derive(Debug, Clone, Default)]
pub struct MdRenderOutput {
    pub total_height: f32,
    pub hit_targets: Vec<MdHitTarget>,
}

/// Cached DirectWrite text formats for Markdown & LaTeX rendering.
pub struct MarkdownRenderer {
    dwrite: IDWriteFactory,
    ui_font: String,
    mono_font: String,
    base_size: f32,
    fmt_body: IDWriteTextFormat,
    fmt_h1: IDWriteTextFormat,
    fmt_h2: IDWriteTextFormat,
    fmt_h3: IDWriteTextFormat,
    fmt_h4: IDWriteTextFormat,
    fmt_mono: IDWriteTextFormat,
    fmt_mono_small: IDWriteTextFormat,
    fmt_math: IDWriteTextFormat,
}

impl MarkdownRenderer {
    pub fn new(
        dwrite: IDWriteFactory,
        ui_font: &str,
        mono_font: &str,
        base_size: f32,
    ) -> Result<Self, String> {
        let sz = base_size.clamp(11.0, 22.0);
        let fmt_body = make_format(&dwrite, ui_font, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, sz)?;
        let fmt_h1 = make_format(&dwrite, ui_font, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL, sz + 5.0)?;
        let fmt_h2 = make_format(&dwrite, ui_font, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL, sz + 3.0)?;
        let fmt_h3 = make_format(&dwrite, ui_font, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, sz + 1.5)?;
        let fmt_h4 = make_format(&dwrite, ui_font, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, sz)?;
        let fmt_mono = make_format(&dwrite, mono_font, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, (sz - 1.0).max(10.5))?;
        let fmt_mono_small = make_format(&dwrite, mono_font, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, (sz - 2.5).max(9.5))?;
        let fmt_math = make_format(&dwrite, "Cambria Math", DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC, sz + 1.5)
            .or_else(|_| make_format(&dwrite, ui_font, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC, sz + 1.5))?;

        Ok(Self {
            dwrite,
            ui_font: ui_font.to_string(),
            mono_font: mono_font.to_string(),
            base_size: sz,
            fmt_body,
            fmt_h1,
            fmt_h2,
            fmt_h3,
            fmt_h4,
            fmt_mono,
            fmt_mono_small,
            fmt_math,
        })
    }

    pub fn base_font_size(&self) -> f32 {
        self.base_size
    }

    pub fn ui_font(&self) -> &str {
        &self.ui_font
    }

    /// Computes exact wrapped height for a parsed Markdown block list without painting.
    pub fn measure_height(&self, blocks: &[MdBlock], max_width: f32) -> f32 {
        let mut cursor_y = 0.0f32;
        self.measure_block_slice(blocks, max_width.max(40.0), &mut cursor_y);
        cursor_y
    }

    /// Renders `blocks` starting at `(origin_x, origin_y)` within `max_width`, returning
    /// total consumed height and clickable hit-targets (`Copy` buttons & links).
    pub fn render_blocks(
        &self,
        rt: &ID2D1DCRenderTarget,
        blocks: &[MdBlock],
        origin_x: f32,
        origin_y: f32,
        max_width: f32,
        colors: &MdThemeColors,
        state: &MdDrawState,
    ) -> MdRenderOutput {
        let Ok(brushes) = MdBrushes::create(rt, colors) else {
            return MdRenderOutput::default();
        };

        let mut y = origin_y;
        let mut hit_targets = Vec::new();
        self.draw_block_slice(
            rt,
            blocks,
            origin_x,
            &mut y,
            max_width.max(40.0),
            &brushes,
            state,
            &mut hit_targets,
        );

        MdRenderOutput {
            total_height: (y - origin_y).max(0.0),
            hit_targets,
        }
    }

    fn measure_block_slice(&self, blocks: &[MdBlock], width: f32, y: &mut f32) {
        for (idx, block) in blocks.iter().enumerate() {
            if idx > 0 {
                *y += BLOCK_GAP;
            }
            match block {
                MdBlock::Heading { level, spans } => {
                    let fmt = self.heading_format(*level);
                    *y += self.measure_spans_height(spans, fmt, width);
                }
                MdBlock::Paragraph { spans } => {
                    *y += self.measure_spans_height(spans, &self.fmt_body, width);
                }
                MdBlock::CodeBlock { code, .. } => {
                    let inner_w = (width - CODE_PAD_X * 2.0).max(24.0);
                    let code_h = self.measure_plain_height(code, &self.fmt_mono, inner_w);
                    *y += CODE_HEADER_H + CODE_PAD_Y * 2.0 + code_h.max(16.0);
                }
                MdBlock::MathBlock { rendered } => {
                    let inner_w = (width - 24.0).max(24.0);
                    let mh = self.measure_plain_height(rendered, &self.fmt_math, inner_w);
                    *y += mh.max(20.0) + 14.0;
                }
                MdBlock::BlockQuote { blocks: inner } => {
                    let start = *y;
                    self.measure_block_slice(inner, (width - QUOTE_INDENT).max(32.0), y);
                    if *y <= start {
                        *y = start + self.base_size;
                    }
                }
                MdBlock::List { items } => {
                    for (li, item) in items.iter().enumerate() {
                        if li > 0 {
                            *y += 4.0;
                        }
                        let ind = f32::from(item.indent) * 14.0;
                        let item_w = (width - ind - LIST_GUTTER).max(24.0);
                        *y += self.measure_spans_height(&item.spans, &self.fmt_body, item_w);
                    }
                }
                MdBlock::Table { headers, rows, .. } => {
                    *y += self.measure_table_height(headers, rows, width);
                }
                MdBlock::HorizontalRule => {
                    *y += 9.0;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_block_slice(
        &self,
        rt: &ID2D1DCRenderTarget,
        blocks: &[MdBlock],
        x: f32,
        y: &mut f32,
        width: f32,
        brushes: &MdBrushes,
        state: &MdDrawState,
        hits: &mut Vec<MdHitTarget>,
    ) {
        let cull = state.viewport_bottom > state.viewport_top;

        for (idx, block) in blocks.iter().enumerate() {
            if idx > 0 {
                *y += BLOCK_GAP;
            }
            match block {
                MdBlock::Heading { level, spans } => {
                    let fmt = self.heading_format(*level);
                    let h = self.draw_styled_spans(
                        rt, spans, fmt, x, *y, width, brushes, state, cull, hits,
                    );
                    *y += h;
                }
                MdBlock::Paragraph { spans } => {
                    let h = self.draw_styled_spans(
                        rt,
                        spans,
                        &self.fmt_body,
                        x,
                        *y,
                        width,
                        brushes,
                        state,
                        cull,
                        hits,
                    );
                    *y += h;
                }
                MdBlock::CodeBlock {
                    copy_id,
                    language,
                    code,
                    ..
                } => {
                    let inner_w = (width - CODE_PAD_X * 2.0).max(24.0);
                    let code_layout = self.build_plain_layout(code, &self.fmt_mono, inner_w);
                    let code_h = code_layout.as_ref().map(layout_height).unwrap_or(16.0).max(16.0);
                    let total_h = CODE_HEADER_H + CODE_PAD_Y * 2.0 + code_h;

                    let visible = !cull || (*y + total_h >= state.viewport_top && *y <= state.viewport_bottom);
                    if visible {
                        self.paint_code_block(
                            rt,
                            x,
                            *y,
                            width,
                            total_h,
                            *copy_id,
                            language,
                            code,
                            code_layout.as_ref(),
                            brushes,
                            state,
                            hits,
                        );
                    }
                    *y += total_h;
                }
                MdBlock::MathBlock { rendered } => {
                    let inner_w = (width - 24.0).max(24.0);
                    let layout = self.build_plain_layout(rendered, &self.fmt_math, inner_w);
                    if let Some(ref l) = layout {
                        let _ = unsafe { l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
                    }
                    let mh = layout.as_ref().map(layout_height).unwrap_or(20.0).max(20.0);
                    let box_h = mh + 14.0;

                    let visible = !cull || (*y + box_h >= state.viewport_top && *y <= state.viewport_bottom);
                    if visible {
                        let rr = make_rounded_rect(x, *y, width, box_h, 6.0);
                        unsafe {
                            rt.FillRoundedRectangle(&rr, &brushes.math_bg);
                            rt.DrawRoundedRectangle(&rr, &brushes.code_border, 1.0, None);
                            if let Some(ref l) = layout {
                                rt.DrawTextLayout(
                                    D2D_POINT_2F { x: x + 12.0, y: *y + 7.0 },
                                    l,
                                    &brushes.math_fg,
                                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                                );
                            }
                        }
                    }
                    *y += box_h;
                }
                MdBlock::BlockQuote { blocks: inner } => {
                    let start_y = *y;
                    self.draw_block_slice(
                        rt,
                        inner,
                        x + QUOTE_INDENT,
                        y,
                        (width - QUOTE_INDENT).max(32.0),
                        brushes,
                        state,
                        hits,
                    );
                    let bar_h = (*y - start_y).max(self.base_size);
                    if !cull || (start_y + bar_h >= state.viewport_top && start_y <= state.viewport_bottom) {
                        let bar = make_rounded_rect(x + 2.0, start_y + 1.0, 3.0, (bar_h - 2.0).max(4.0), 1.5);
                        unsafe { rt.FillRoundedRectangle(&bar, &brushes.quote_bar) };
                    }
                }
                MdBlock::List { items } => {
                    for (li, item) in items.iter().enumerate() {
                        if li > 0 {
                            *y += 4.0;
                        }
                        let ind = f32::from(item.indent) * 14.0;
                        let item_x = x + ind;
                        let item_w = (width - ind - LIST_GUTTER).max(24.0);
                        let marker_txt = match item.marker {
                            ListMarker::Bullet => "•".to_string(),
                            ListMarker::Ordered(n) => format!("{n}."),
                            ListMarker::Task { checked: true } => "☑".to_string(),
                            ListMarker::Task { checked: false } => "☐".to_string(),
                        };

                        let item_h = self.draw_styled_spans(
                            rt,
                            &item.spans,
                            &self.fmt_body,
                            item_x + LIST_GUTTER,
                            *y,
                            item_w,
                            brushes,
                            state,
                            cull,
                            hits,
                        );

                        if !cull || (*y + item_h >= state.viewport_top && *y <= state.viewport_bottom)
                            && let Some(ml) = self.build_plain_layout(&marker_txt, &self.fmt_body, LIST_GUTTER)
                        {
                            unsafe {
                                rt.DrawTextLayout(
                                    D2D_POINT_2F { x: item_x + 2.0, y: *y },
                                    &ml,
                                    &brushes.accent,
                                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                                );
                            }
                        }
                        *y += item_h;
                    }
                }
                MdBlock::Table {
                    alignments,
                    headers,
                    rows,
                } => {
                    let th = self.draw_table(
                        rt, x, *y, width, alignments, headers, rows, brushes, state, cull, hits,
                    );
                    *y += th;
                }
                MdBlock::HorizontalRule => {
                    let visible = !cull || (*y + 9.0 >= state.viewport_top && *y <= state.viewport_bottom);
                    if visible {
                        let mid_y = *y + 4.5;
                        unsafe {
                            rt.DrawLine(
                                D2D_POINT_2F { x, y: mid_y },
                                D2D_POINT_2F { x: x + width, y: mid_y },
                                &brushes.hr_color,
                                1.0,
                                None,
                            );
                        }
                    }
                    *y += 9.0;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_code_block(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: f32,
        width: f32,
        total_h: f32,
        copy_id: usize,
        language: &str,
        code: &str,
        code_layout: Option<&IDWriteTextLayout>,
        brushes: &MdBrushes,
        state: &MdDrawState,
        hits: &mut Vec<MdHitTarget>,
    ) {
        let card = make_rounded_rect(x, y, width, total_h, 7.0);
        let hdr = D2D_RECT_F {
            left: x + 1.0,
            top: y + 1.0,
            right: x + width - 1.0,
            bottom: y + CODE_HEADER_H,
        };
        unsafe {
            rt.FillRoundedRectangle(&card, &brushes.code_bg);
            rt.FillRectangle(&hdr, &brushes.code_header_bg);
            rt.DrawLine(
                D2D_POINT_2F { x, y: y + CODE_HEADER_H },
                D2D_POINT_2F { x: x + width, y: y + CODE_HEADER_H },
                &brushes.code_border,
                1.0,
                None,
            );
            rt.DrawRoundedRectangle(&card, &brushes.code_border, 1.0, None);
        }

        // Language label on the left of the header bar.
        let lang_label = if language.is_empty() { "code" } else { language };
        if let Some(ll) = self.build_plain_layout(lang_label, &self.fmt_mono_small, width * 0.5) {
            unsafe {
                rt.DrawTextLayout(
                    D2D_POINT_2F { x: x + CODE_PAD_X, y: y + 6.0 },
                    &ll,
                    &brushes.muted,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }

        // Clickable `Copy` / `Copied ✓` pill on the right of the header bar.
        let is_copied = state.copied_code_id == Some(copy_id);
        let is_hovered = state.hovered_copy_id == Some(copy_id);
        let btn_w = if is_copied { 64.0 } else { 46.0 };
        let btn_h = 18.0;
        let btn_rect = RectF {
            x: x + width - btn_w - 6.0,
            y: y + (CODE_HEADER_H - btn_h) * 0.5,
            w: btn_w,
            h: btn_h,
        };
        let btn_rr = make_rounded_rect(btn_rect.x, btn_rect.y, btn_rect.w, btn_rect.h, 4.0);
        unsafe {
            if is_hovered || is_copied {
                rt.FillRoundedRectangle(&btn_rr, &brushes.math_bg);
            }
            rt.DrawRoundedRectangle(
                &btn_rr,
                if is_hovered || is_copied { &brushes.accent } else { &brushes.code_border },
                1.0,
                None,
            );
        }
        let btn_label = if is_copied { "Copied ✓" } else { "Copy" };
        if let Some(bl) = self.build_plain_layout(btn_label, &self.fmt_mono_small, btn_rect.w) {
            let _ = unsafe { bl.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
            unsafe {
                rt.DrawTextLayout(
                    D2D_POINT_2F { x: btn_rect.x, y: btn_rect.y + 2.0 },
                    &bl,
                    if is_copied || is_hovered { &brushes.accent } else { &brushes.text },
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
        hits.push(MdHitTarget::CopyCode {
            copy_id,
            code: code.to_string(),
            rect: btn_rect,
        });

        // Code body text.
        if let Some(cl) = code_layout {
            unsafe {
                rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: x + CODE_PAD_X,
                        y: y + CODE_HEADER_H + CODE_PAD_Y,
                    },
                    cl,
                    &brushes.code_text,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_table(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: f32,
        width: f32,
        alignments: &[TableAlign],
        headers: &[Vec<InlineSpan>],
        rows: &[Vec<Vec<InlineSpan>>],
        brushes: &MdBrushes,
        state: &MdDrawState,
        cull: bool,
        hits: &mut Vec<MdHitTarget>,
    ) -> f32 {
        let cols = headers.len().max(1);
        let col_w = (width / cols as f32).max(32.0);
        let cell_inner_w = (col_w - TABLE_CELL_PAD_X * 2.0).max(16.0);

        let mut cur_y = y;
        let hdr_h = self.measure_table_row_height(headers, cell_inner_w);
        let hdr_visible = !cull || (cur_y + hdr_h >= state.viewport_top && cur_y <= state.viewport_bottom);
        if hdr_visible {
            let bg = D2D_RECT_F {
                left: x,
                top: cur_y,
                right: x + width,
                bottom: cur_y + hdr_h,
            };
            unsafe { rt.FillRectangle(&bg, &brushes.table_header_bg) };
            for (c, cell) in headers.iter().enumerate() {
                let cx = x + (c as f32) * col_w + TABLE_CELL_PAD_X;
                let align = alignments.get(c).copied().unwrap_or(TableAlign::Left);
                self.draw_table_cell(rt, cell, true, align, cx, cur_y + TABLE_CELL_PAD_Y, cell_inner_w, brushes, hits);
            }
        }
        cur_y += hdr_h;

        for (r_idx, row) in rows.iter().enumerate() {
            let row_h = self.measure_table_row_height(row, cell_inner_w);
            let row_visible = !cull || (cur_y + row_h >= state.viewport_top && cur_y <= state.viewport_bottom);
            if row_visible {
                if r_idx % 2 == 1 {
                    let bg = D2D_RECT_F {
                        left: x,
                        top: cur_y,
                        right: x + width,
                        bottom: cur_y + row_h,
                    };
                    unsafe { rt.FillRectangle(&bg, &brushes.table_row_alt_bg) };
                }
                unsafe {
                    rt.DrawLine(
                        D2D_POINT_2F { x, y: cur_y },
                        D2D_POINT_2F { x: x + width, y: cur_y },
                        &brushes.table_border,
                        1.0,
                        None,
                    );
                }
                for (c, cell) in row.iter().enumerate() {
                    let cx = x + (c as f32) * col_w + TABLE_CELL_PAD_X;
                    let align = alignments.get(c).copied().unwrap_or(TableAlign::Left);
                    self.draw_table_cell(rt, cell, false, align, cx, cur_y + TABLE_CELL_PAD_Y, cell_inner_w, brushes, hits);
                }
            }
            cur_y += row_h;
        }

        let total_h = (cur_y - y).max(20.0);
        if !cull || (y + total_h >= state.viewport_top && y <= state.viewport_bottom) {
            let outer = make_rounded_rect(x, y, width, total_h, 5.0);
            unsafe { rt.DrawRoundedRectangle(&outer, &brushes.table_border, 1.0, None) };
            for c in 1..cols {
                let lx = x + (c as f32) * col_w;
                unsafe {
                    rt.DrawLine(
                        D2D_POINT_2F { x: lx, y },
                        D2D_POINT_2F { x: lx, y: y + total_h },
                        &brushes.table_border,
                        1.0,
                        None,
                    );
                }
            }
        }
        total_h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_table_cell(
        &self,
        rt: &ID2D1DCRenderTarget,
        spans: &[InlineSpan],
        is_header: bool,
        align: TableAlign,
        x: f32,
        y: f32,
        width: f32,
        brushes: &MdBrushes,
        hits: &mut Vec<MdHitTarget>,
    ) {
        let Some((layout, links)) = self.build_styled_layout(spans, &self.fmt_body, width, Some(brushes), is_header) else {
            return;
        };
        let d_align = match align {
            TableAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TableAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            TableAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        let _ = unsafe { layout.SetTextAlignment(d_align) };
        unsafe {
            rt.DrawTextLayout(
                D2D_POINT_2F { x, y },
                &layout,
                &brushes.text,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
        if !links.is_empty() {
            let h = layout_height(&layout);
            for url in links {
                hits.push(MdHitTarget::Link {
                    url,
                    rect: RectF { x, y, w: width, h },
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_styled_spans(
        &self,
        rt: &ID2D1DCRenderTarget,
        spans: &[InlineSpan],
        fmt: &IDWriteTextFormat,
        x: f32,
        y: f32,
        width: f32,
        brushes: &MdBrushes,
        state: &MdDrawState,
        cull: bool,
        hits: &mut Vec<MdHitTarget>,
    ) -> f32 {
        let Some((layout, links)) = self.build_styled_layout(spans, fmt, width, Some(brushes), false) else {
            return self.base_size;
        };
        let h = layout_height(&layout).max(self.base_size);
        let visible = !cull || (y + h >= state.viewport_top && y <= state.viewport_bottom);
        if visible {
            unsafe {
                rt.DrawTextLayout(
                    D2D_POINT_2F { x, y },
                    &layout,
                    &brushes.text,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
            for url in links {
                hits.push(MdHitTarget::Link {
                    url,
                    rect: RectF { x, y, w: width, h },
                });
            }
        }
        h
    }

    fn measure_spans_height(&self, spans: &[InlineSpan], fmt: &IDWriteTextFormat, width: f32) -> f32 {
        self.build_styled_layout(spans, fmt, width, None, false)
            .map(|(l, _)| layout_height(&l))
            .unwrap_or(self.base_size)
            .max(self.base_size)
    }

    fn measure_plain_height(&self, text: &str, fmt: &IDWriteTextFormat, width: f32) -> f32 {
        self.build_plain_layout(text, fmt, width)
            .map(|l| layout_height(&l))
            .unwrap_or(self.base_size)
    }

    fn measure_table_height(&self, headers: &[Vec<InlineSpan>], rows: &[Vec<Vec<InlineSpan>>], width: f32) -> f32 {
        let cols = headers.len().max(1);
        let cell_w = ((width / cols as f32) - TABLE_CELL_PAD_X * 2.0).max(16.0);
        let mut h = self.measure_table_row_height(headers, cell_w);
        for row in rows {
            h += self.measure_table_row_height(row, cell_w);
        }
        h
    }

    fn measure_table_row_height(&self, cells: &[Vec<InlineSpan>], cell_inner_w: f32) -> f32 {
        let mut max_h = self.base_size;
        for cell in cells {
            max_h = max_h.max(self.measure_spans_height(cell, &self.fmt_body, cell_inner_w));
        }
        max_h + TABLE_CELL_PAD_Y * 2.0
    }

    fn build_plain_layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_width: f32,
    ) -> Option<IDWriteTextLayout> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe { self.dwrite.CreateTextLayout(&wide, fmt, max_width.max(8.0), 100_000.0) }.ok()
    }

    /// Builds a DirectWrite layout with exact UTF-16 `DWRITE_TEXT_RANGE` offsets for bold,
    /// italic, strikethrough, inline code font/color, inline math, and underlined links.
    fn build_styled_layout(
        &self,
        spans: &[InlineSpan],
        fmt: &IDWriteTextFormat,
        max_width: f32,
        brushes: Option<&MdBrushes>,
        force_bold: bool,
    ) -> Option<(IDWriteTextLayout, Vec<String>)> {
        let mut wide: Vec<u16> = Vec::new();
        let mut ranges: Vec<(DWRITE_TEXT_RANGE, &InlineSpan)> = Vec::with_capacity(spans.len());
        let mut links = Vec::new();

        for span in spans {
            let start = wide.len() as u32;
            wide.extend(span.text.encode_utf16());
            let len = (wide.len() as u32).saturating_sub(start);
            if len > 0 {
                ranges.push((DWRITE_TEXT_RANGE { startPosition: start, length: len }, span));
            }
            if let Some(url) = &span.link_url {
                links.push(url.clone());
            }
        }

        let layout =
            unsafe { self.dwrite.CreateTextLayout(&wide, fmt, max_width.max(8.0), 100_000.0) }
                .ok()?;
        let mono_w = to_wide_null(&self.mono_font);

        for (range, span) in ranges {
            unsafe {
                if force_bold || span.bold {
                    let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range);
                }
                if span.italic || span.math {
                    let _ = layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, range);
                }
                if span.strikethrough {
                    let _ = layout.SetStrikethrough(true, range);
                }
                if span.code {
                    let _ = layout.SetFontFamilyName(PCWSTR(mono_w.as_ptr()), range);
                    if let Some(b) = brushes
                        && let Ok(unk) = b.inline_code_fg.cast::<IUnknown>()
                    {
                        let _ = layout.SetDrawingEffect(&unk, range);
                    }
                } else if span.math {
                    if let Some(b) = brushes
                        && let Ok(unk) = b.math_fg.cast::<IUnknown>()
                    {
                        let _ = layout.SetDrawingEffect(&unk, range);
                    }
                } else if span.link_url.is_some() {
                    let _ = layout.SetUnderline(true, range);
                    if let Some(b) = brushes
                        && let Ok(unk) = b.link.cast::<IUnknown>()
                    {
                        let _ = layout.SetDrawingEffect(&unk, range);
                    }
                }
            }
        }

        Some((layout, links))
    }

    fn heading_format(&self, level: u8) -> &IDWriteTextFormat {
        match level {
            1 => &self.fmt_h1,
            2 => &self.fmt_h2,
            3 => &self.fmt_h3,
            _ => &self.fmt_h4,
        }
    }
}

struct MdBrushes {
    text: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    link: ID2D1SolidColorBrush,
    code_text: ID2D1SolidColorBrush,
    code_bg: ID2D1SolidColorBrush,
    code_header_bg: ID2D1SolidColorBrush,
    code_border: ID2D1SolidColorBrush,
    inline_code_fg: ID2D1SolidColorBrush,
    math_bg: ID2D1SolidColorBrush,
    math_fg: ID2D1SolidColorBrush,
    quote_bar: ID2D1SolidColorBrush,
    table_header_bg: ID2D1SolidColorBrush,
    table_row_alt_bg: ID2D1SolidColorBrush,
    table_border: ID2D1SolidColorBrush,
    hr_color: ID2D1SolidColorBrush,
}

impl MdBrushes {
    fn create(rt: &ID2D1DCRenderTarget, c: &MdThemeColors) -> Result<Self, String> {
        let mk = |rgba: Rgba| -> Result<ID2D1SolidColorBrush, String> {
            let color = D2D1_COLOR_F {
                r: f32::from(rgba.r) / 255.0,
                g: f32::from(rgba.g) / 255.0,
                b: f32::from(rgba.b) / 255.0,
                a: f32::from(rgba.a) / 255.0,
            };
            unsafe { rt.CreateSolidColorBrush(&color, None) }
                .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))
        };
        Ok(Self {
            text: mk(c.text)?,
            muted: mk(c.muted)?,
            accent: mk(c.accent)?,
            link: mk(c.link)?,
            code_text: mk(c.code_text)?,
            code_bg: mk(c.code_bg)?,
            code_header_bg: mk(c.code_header_bg)?,
            code_border: mk(c.code_border)?,
            inline_code_fg: mk(c.inline_code_fg)?,
            math_bg: mk(c.math_bg)?,
            math_fg: mk(c.math_fg)?,
            quote_bar: mk(c.quote_bar)?,
            table_header_bg: mk(c.table_header_bg)?,
            table_row_alt_bg: mk(c.table_row_alt_bg)?,
            table_border: mk(c.table_border)?,
            hr_color: mk(c.hr_color)?,
        })
    }
}

fn make_format(
    dwrite: &IDWriteFactory,
    family: &str,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    style: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_STYLE,
    size: f32,
) -> Result<IDWriteTextFormat, String> {
    let fam_w = to_wide_null(family);
    let fmt = unsafe {
        dwrite.CreateTextFormat(
            PCWSTR(fam_w.as_ptr()),
            None,
            weight,
            style,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )
    }
    .map_err(|e| format!("CreateTextFormat({family}) failed: {e}"))?;
    let _ = unsafe { fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP) };
    Ok(fmt)
}

fn layout_height(layout: &IDWriteTextLayout) -> f32 {
    let mut m = DWRITE_TEXT_METRICS::default();
    if unsafe { layout.GetMetrics(&mut m) }.is_ok() {
        m.height.max(1.0)
    } else {
        16.0
    }
}

fn make_rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        radiusX: r,
        radiusY: r,
    }
}
