pub mod latex;
pub mod parser;
pub mod renderer;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_ROUNDED_RECT, ID2D1DCRenderTarget, ID2D1SolidColorBrush,
};

macro_rules! d2d_pt {
    ($x:expr,$y:expr) => {{
        let mut p = D2D1_ELLIPSE::default().point;
        p.X = \$x;
        p.Y = \$y;
        p
    }};
}
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::core::{PCWSTR, w};

use crate::ai::types::{AiChatSession, AiRole, ChatMessage};
use crate::config::Rgba;
use crate::icons::IconEngine;
use crate::ui::palette::layout::RectF;
use crate::win_utils::to_wide_null;

pub use self::parser::{MdBlock, parse_markdown};
pub use self::renderer::{MarkdownRenderer, MdDrawState, MdHitTarget, MdThemeColors};

const CHAT_PAD_X: f32 = 14.0;
const CHAT_PAD_Y: f32 = 10.0;
const TURN_GAP: f32 = 14.0;
const BUBBLE_PAD_X: f32 = 12.0;
const BUBBLE_PAD_Y: f32 = 9.0;
const ACTION_BAR_H: f32 = 22.0;
const THUMB_SIZE: f32 = 52.0;

impl MdThemeColors {
    /// Derives cohesive Markdown & LaTeX theme tokens from the active QuickPalette base colors.
    pub fn from_base_colors(
        bg: Rgba,
        surface: Rgba,
        text: Rgba,
        muted: Rgba,
        accent: Rgba,
        border: Rgba,
    ) -> Self {
        let is_dark = (u16::from(bg.r) + u16::from(bg.g) + u16::from(bg.b)) < 384;
        let code_bg = if is_dark {
            darken(surface, 0.22)
        } else {
            darken(surface, 0.05)
        };
        let code_header_bg = if is_dark {
            lighten(code_bg, 0.07)
        } else {
            darken(code_bg, 0.05)
        };
        let math_bg = blend(surface, accent, 0.14);
        let table_header_bg = blend(surface, accent, 0.16);
        let table_row_alt_bg = if is_dark {
            lighten(bg, 0.04)
        } else {
            darken(bg, 0.03)
        };
        Self {
            text,
            muted,
            accent,
            link: lighten(accent, if is_dark { 0.18 } else { 0.0 }),
            code_text: text,
            code_bg,
            code_header_bg,
            code_border: border,
            inline_code_fg: lighten(accent, if is_dark { 0.25 } else { 0.0 }),
            math_bg,
            math_fg: text,
            quote_bar: accent,
            table_header_bg,
            table_row_alt_bg,
            table_border: border,
            hr_color: border,
        }
    }
}

/// Interactive hit-target emitted by `AiChatView` during rendering.
#[derive(Debug, Clone)]
pub enum ChatHitTarget {
    Markdown(MdHitTarget),
    CopyMessage {
        message_id: String,
        content: String,
        rect: RectF,
    },
    QuoteMessage {
        message_id: String,
        snippet: String,
        rect: RectF,
    },
    RetryLast {
        rect: RectF,
    },
    ToggleReasoning {
        message_id: String,
        rect: RectF,
    },
    RemovePendingImage {
        index: usize,
        rect: RectF,
    },
    ClearQuote {
        rect: RectF,
    },
}

impl ChatHitTarget {
    pub fn rect(&self) -> RectF {
        match self {
            Self::Markdown(MdHitTarget::CopyCode { rect, .. })
            | Self::Markdown(MdHitTarget::Link { rect, .. })
            | Self::CopyMessage { rect, .. }
            | Self::QuoteMessage { rect, .. }
            | Self::RetryLast { rect }
            | Self::ToggleReasoning { rect, .. }
            | Self::RemovePendingImage { rect, .. }
            | Self::ClearQuote { rect } => *rect,
        }
    }
}

/// Scroll, collapse, and AST cache state for the `?` Quick Answer conversation viewport.
#[derive(Debug, Default)]
pub struct AiChatViewState {
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub auto_follow: bool,
    pub hovered_copy_code_id: Option<usize>,
    pub copied_code_id: Option<usize>,
    pub copied_message_id: Option<String>,
    pub expanded_reasoning: HashSet<String>,
    ast_cache: HashMap<String, (usize, Vec<MdBlock>)>,
}

impl AiChatViewState {
    pub fn new() -> Self {
        Self {
            auto_follow: true,
            ..Self::default()
        }
    }

    /// Scrolls vertically by `delta_y` DIPs (positive scrolls down) and disables auto-follow
    /// when the user scrolls upward away from the streaming tail.
    pub fn scroll_by(&mut self, delta_y: f32) {
        self.scroll_y = (self.scroll_y + delta_y).clamp(0.0, self.max_scroll_y);
        self.auto_follow = self.max_scroll_y <= 1.0 || self.scroll_y >= self.max_scroll_y - 12.0;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_y = self.max_scroll_y;
        self.auto_follow = true;
    }

    pub fn toggle_reasoning(&mut self, message_id: &str) {
        if !self.expanded_reasoning.remove(message_id) {
            self.expanded_reasoning.insert(message_id.to_string());
        }
    }

    pub fn reset_for_session(&mut self) {
        self.scroll_y = 0.0;
        self.max_scroll_y = 0.0;
        self.auto_follow = true;
        self.hovered_copy_code_id = None;
        self.copied_code_id = None;
        self.copied_message_id = None;
        self.ast_cache.clear();
    }

    fn blocks_for(&mut self, msg: &ChatMessage) -> &[MdBlock] {
        let len = msg.content.len();
        let needs_parse = self
            .ast_cache
            .get(&msg.id)
            .is_none_or(|(cached_len, _)| *cached_len != len);
        if needs_parse {
            let parsed = parse_markdown(&msg.content);
            self.ast_cache.insert(msg.id.clone(), (len, parsed));
        }
        &self.ast_cache[&msg.id].1
    }
}

/// Scrollable multi-turn Direct2D conversation renderer for `?` Quick Answer mode.
pub struct AiChatView {
    dwrite: IDWriteFactory,
    md: MarkdownRenderer,
    fmt_meta: IDWriteTextFormat,
    fmt_user: IDWriteTextFormat,
    fmt_empty: IDWriteTextFormat,
}

impl AiChatView {
    pub fn new(
        dwrite: IDWriteFactory,
        ui_font: &str,
        mono_font: &str,
        base_size: f32,
    ) -> Result<Self, String> {
        let md = MarkdownRenderer::new(dwrite.clone(), ui_font, mono_font, base_size)?;
        let fmt_meta = make_fmt(&dwrite, ui_font, DWRITE_FONT_WEIGHT_SEMI_BOLD, (base_size - 2.5).max(10.0))?;
        let fmt_user = make_fmt(&dwrite, ui_font, DWRITE_FONT_WEIGHT_NORMAL, base_size)?;
        let fmt_empty = make_fmt(&dwrite, ui_font, DWRITE_FONT_WEIGHT_NORMAL, base_size + 0.5)?;
        Ok(Self {
            dwrite,
            md,
            fmt_meta,
            fmt_user,
            fmt_empty,
        })
    }

    /// Renders the scrollable conversation history inside `viewport`, updating `state.max_scroll_y`
    /// and returning all clickable hit-targets in window DIP coordinates.
    #[allow(clippy::too_many_arguments)]
    pub fn render_conversation(
        &self,
        rt: &ID2D1DCRenderTarget,
        viewport: RectF,
        session: Option<&AiChatSession>,
        status_banner: Option<&str>,
        is_generating: bool,
        colors: &MdThemeColors,
        icons: &IconEngine,
        state: &mut AiChatViewState,
    ) -> Vec<ChatHitTarget> {
        let mut hits = Vec::new();
        if viewport.w < 40.0 || viewport.h < 24.0 {
            return hits;
        }

        let Ok(brushes) = ChatBrushes::create(rt, colors) else {
            return hits;
        };

        let Some(sess) = session.filter(|s| !s.messages.is_empty()) else {
            self.draw_empty_state(rt, viewport, status_banner, &brushes);
            state.scroll_y = 0.0;
            state.max_scroll_y = 0.0;
            return hits;
        };

        let content_x = viewport.x + CHAT_PAD_X;
        let content_w = (viewport.w - CHAT_PAD_X * 2.0 - 8.0).max(40.0);

        // Clip all scrolled turns cleanly to `viewport`.
        let clip_rect = viewport.to_d2d();
        unsafe { rt.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };

        let start_y = viewport.y + CHAT_PAD_Y - state.scroll_y;
        let mut cursor_y = start_y;
        let last_idx = sess.messages.len().saturating_sub(1);

        for (idx, msg) in sess.messages.iter().enumerate() {
            if idx > 0 {
                cursor_y += TURN_GAP;
            }
            match msg.role {
                AiRole::User => {
                    cursor_y += self.draw_user_bubble(
                        rt,
                        msg,
                        content_x,
                        cursor_y,
                        content_w,
                        viewport,
                        &brushes,
                        icons,
                    );
                }
                AiRole::Assistant => {
                    let is_last = idx == last_idx;
                    cursor_y += self.draw_assistant_turn(
                        rt,
                        msg,
                        is_last,
                        is_generating && is_last,
                        content_x,
                        cursor_y,
                        content_w,
                        viewport,
                        colors,
                        &brushes,
                        state,
                        &mut hits,
                    );
                }
                AiRole::System => {}
            }
        }

        if let Some(banner) = status_banner.filter(|b| !b.trim().is_empty()) {
            cursor_y += 8.0;
            if cursor_y <= viewport.y + viewport.h && cursor_y + 20.0 >= viewport.y {
                self.draw_text(rt, banner, &self.fmt_meta, content_x, cursor_y, content_w, &brushes.muted, false);
            }
            cursor_y += 18.0;
        }

        unsafe { rt.PopAxisAlignedClip() };

        // Update scroll bounds and auto-follow streaming tail.
        let total_content_h = (cursor_y - start_y) + CHAT_PAD_Y * 2.0;
        state.max_scroll_y = (total_content_h - viewport.h).max(0.0);
        if state.auto_follow {
            state.scroll_y = state.max_scroll_y;
        } else {
            state.scroll_y = state.scroll_y.clamp(0.0, state.max_scroll_y);
        }

        // Draw subtle scrollbar thumb when content overflows.
        if state.max_scroll_y > 1.0 {
            draw_scrollbar(rt, viewport, state.scroll_y, total_content_h, &brushes.border);
        }

        hits
    }

    /// Renders optional composer overlays above/below the `?` input box: quoted-reply bar
    /// and staged vision image attachment chips with clickable `×` remove buttons.
    #[allow(clippy::too_many_arguments)]
    pub fn render_composer_overlays(
        &self,
        rt: &ID2D1DCRenderTarget,
        area: RectF,
        quoted_reply: Option<&str>,
        pending_images: &[PathBuf],
        colors: &MdThemeColors,
        icons: &IconEngine,
    ) -> (f32, Vec<ChatHitTarget>) {
        let mut hits = Vec::new();
        let Ok(brushes) = ChatBrushes::create(rt, colors) else {
            return (0.0, hits);
        };

        let mut y = area.y;
        if let Some(quote) = quoted_reply.map(str::trim).filter(|q| !q.is_empty()) {
            let bar_h = 26.0;
            let bar = rr(area.x, y, area.w, bar_h, 6.0);
            let accent_bar = rr(area.x + 2.0, y + 4.0, 3.0, bar_h - 8.0, 1.5);
            unsafe {
                rt.FillRoundedRectangle(&bar, &brushes.bubble_bg);
                rt.FillRoundedRectangle(&accent_bar, &brushes.accent);
            }
            let preview = format!("Replying to: {}", truncate_single_line(quote, 76));
            self.draw_text(rt, &preview, &self.fmt_meta, area.x + 12.0, y + 6.0, area.w - 38.0, &brushes.muted, false);

            let close_rect = RectF {
                x: area.x + area.w - 22.0,
                y: y + 4.0,
                w: 18.0,
                h: 18.0,
            };
            self.draw_text(rt, "×", &self.fmt_meta, close_rect.x, close_rect.y + 1.0, close_rect.w, &brushes.muted, true);
            hits.push(ChatHitTarget::ClearQuote { rect: close_rect });
            y += bar_h + 6.0;
        }

        if !pending_images.is_empty() {
            let mut cx = area.x;
            for (idx, path) in pending_images.iter().enumerate() {
                if cx + THUMB_SIZE > area.x + area.w {
                    break;
                }
                let card = RectF { x: cx, y, w: THUMB_SIZE, h: THUMB_SIZE };
                let card_rr = rr(card.x, card.y, card.w, card.h, 6.0);
                unsafe {
                    rt.FillRoundedRectangle(&card_rr, &brushes.bubble_bg);
                    rt.DrawRoundedRectangle(&card_rr, &brushes.border, 1.0, None);
                }
                let inner = RectF {
                    x: card.x + 3.0,
                    y: card.y + 3.0,
                    w: card.w - 6.0,
                    h: card.h - 6.0,
                };
                icons.draw_image_thumbnail(rt, path, inner, 1.0);

                let rm = RectF { x: card.x + card.w - 16.0, y: card.y + 2.0, w: 14.0, h: 14.0 };
                let rm_rr = rr(rm.x, rm.y, rm.w, rm.h, 7.0);
                unsafe { rt.FillRoundedRectangle(&rm_rr, &brushes.pill_bg) };
                self.draw_text(rt, "×", &self.fmt_meta, rm.x, rm.y - 1.0, rm.w, &brushes.text, true);
                hits.push(ChatHitTarget::RemovePendingImage { index: idx, rect: rm });
                cx += THUMB_SIZE + 8.0;
            }
            y += THUMB_SIZE + 6.0;
        }

        ((y - area.y).max(0.0), hits)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_user_bubble(
        &self,
        rt: &ID2D1DCRenderTarget,
        msg: &ChatMessage,
        x: f32,
        y: f32,
        max_w: f32,
        viewport: RectF,
        brushes: &ChatBrushes,
        icons: &IconEngine,
    ) -> f32 {
        let bubble_max_w = (max_w * 0.84).max(120.0);
        let text_max_w = (bubble_max_w - BUBBLE_PAD_X * 2.0).max(40.0);

        let (text_w, text_h) = if msg.content.trim().is_empty() {
            (0.0, 0.0)
        } else {
            self.measure_text(&msg.content, &self.fmt_user, text_max_w)
        };
        let thumbs_h = if msg.image_paths.is_empty() { 0.0 } else { THUMB_SIZE + 6.0 };
        let thumbs_w = (msg.image_paths.len() as f32) * (THUMB_SIZE + 6.0);

        let inner_w = text_w.max(thumbs_w).min(text_max_w).max(48.0);
        let bubble_w = (inner_w + BUBBLE_PAD_X * 2.0).min(bubble_max_w);
        let bubble_h = BUBBLE_PAD_Y * 2.0 + thumbs_h + text_h.max(16.0);
        let bubble_x = x + (max_w - bubble_w);

        let visible = y + bubble_h >= viewport.y && y <= viewport.y + viewport.h;
        if visible {
            let box_rr = rr(bubble_x, y, bubble_w, bubble_h, 10.0);
            unsafe {
                rt.FillRoundedRectangle(&box_rr, &brushes.bubble_bg);
                rt.DrawRoundedRectangle(&box_rr, &brushes.border, 1.0, None);
            }

            let mut cur_y = y + BUBBLE_PAD_Y;
            if !msg.image_paths.is_empty() {
                let mut tx = bubble_x + BUBBLE_PAD_X;
                for path in &msg.image_paths {
                    if tx + THUMB_SIZE > bubble_x + bubble_w - BUBBLE_PAD_X + 2.0 {
                        break;
                    }
                    icons.draw_image_thumbnail(
                        rt,
                        path,
                        RectF { x: tx, y: cur_y, w: THUMB_SIZE, h: THUMB_SIZE },
                        1.0,
                    );
                    tx += THUMB_SIZE + 6.0;
                }
                cur_y += thumbs_h;
            }
            if !msg.content.trim().is_empty() {
                self.draw_text(
                    rt,
                    &msg.content,
                    &self.fmt_user,
                    bubble_x + BUBBLE_PAD_X,
                    cur_y,
                    inner_w,
                    &brushes.text,
                    false,
                );
            }
        }
        bubble_h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_assistant_turn(
        &self,
        rt: &ID2D1DCRenderTarget,
        msg: &ChatMessage,
        is_last: bool,
        streaming_now: bool,
        x: f32,
        y: f32,
        width: f32,
        viewport: RectF,
        colors: &MdThemeColors,
        brushes: &ChatBrushes,
        state: &mut AiChatViewState,
        hits: &mut Vec<ChatHitTarget>,
    ) -> f32 {
        let mut cur_y = y;

        // 1. Model label header line.
        let model_tag = msg.model_label.as_deref().unwrap_or("Assistant");
        let header = if streaming_now {
            format!("{model_tag}  •  generating…")
        } else {
            model_tag.to_string()
        };
        if cur_y + 18.0 >= viewport.y && cur_y <= viewport.y + viewport.h {
            self.draw_text(rt, &header, &self.fmt_meta, x, cur_y, width, &brushes.accent, false);
        }
        cur_y += 18.0;

        // 2. Optional collapsible reasoning block for reasoning models (`reasoning_content`).
        if !msg.reasoning.trim().is_empty() {
            let expanded = state.expanded_reasoning.contains(&msg.id);
            let toggle_rect = RectF { x, y: cur_y, w: 128.0, h: 20.0 };
            if cur_y + 20.0 >= viewport.y && cur_y <= viewport.y + viewport.h {
                let label = if expanded { "▾ Hide reasoning" } else { "▸ Show reasoning" };
                self.draw_text(rt, label, &self.fmt_meta, x, cur_y + 2.0, 140.0, &brushes.muted, false);
                hits.push(ChatHitTarget::ToggleReasoning {
                    message_id: msg.id.clone(),
                    rect: toggle_rect,
                });
            }
            cur_y += 22.0;
            if expanded {
                let (_, rh) = self.measure_text(&msg.reasoning, &self.fmt_meta, width - 14.0);
                if cur_y + rh >= viewport.y && cur_y <= viewport.y + viewport.h {
                    let bar = rr(x + 2.0, cur_y, 2.5, rh.max(12.0), 1.2);
                    unsafe { rt.FillRoundedRectangle(&bar, &brushes.border) };
                    self.draw_text(
                        rt,
                        &msg.reasoning,
                        &self.fmt_meta,
                        x + 12.0,
                        cur_y,
                        width - 14.0,
                        &brushes.muted,
                        false,
                    );
                }
                cur_y += rh + 8.0;
            }
        }

        // 3. Rendered Markdown + LaTeX response body (or waiting placeholder).
        if msg.content.trim().is_empty() {
            if streaming_now && cur_y + 18.0 >= viewport.y && cur_y <= viewport.y + viewport.h {
                self.draw_text(rt, "Thinking…", &self.fmt_meta, x, cur_y, width, &brushes.muted, false);
            }
            cur_y += 18.0;
        } else {
            let draw_state = MdDrawState {
                hovered_copy_id: state.hovered_copy_code_id,
                copied_code_id: state.copied_code_id,
                viewport_top: viewport.y,
                viewport_bottom: viewport.y + viewport.h,
            };
            let blocks = state.blocks_for(msg);
            let out = self.md.render_blocks(rt, blocks, x, cur_y, width, colors, &draw_state);
            cur_y += out.total_height;
            for h in out.hit_targets {
                hits.push(ChatHitTarget::Markdown(h));
            }
        }

        // 4. Compact action bar (`Copy`, `Quote`, and `Retry` on the latest turn).
        if !streaming_now && !msg.content.trim().is_empty() {
            cur_y += 6.0;
            if cur_y + ACTION_BAR_H >= viewport.y && cur_y <= viewport.y + viewport.h {
                let mut px = x;
                let copied = state.copied_message_id.as_deref() == Some(msg.id.as_str());
                let copy_label = if copied { "Copied ✓" } else { "Copy" };
                let copy_r = self.draw_pill(rt, px, cur_y, if copied { 62.0 } else { 46.0 }, copy_label, copied, brushes);
                hits.push(ChatHitTarget::CopyMessage {
                    message_id: msg.id.clone(),
                    content: msg.content.clone(),
                    rect: copy_r,
                });
                px += copy_r.w + 6.0;

                let quote_r = self.draw_pill(rt, px, cur_y, 50.0, "Quote", false, brushes);
                hits.push(ChatHitTarget::QuoteMessage {
                    message_id: msg.id.clone(),
                    snippet: truncate_single_line(&msg.content, 160),
                    rect: quote_r,
                });
                px += quote_r.w + 6.0;

                if is_last {
                    let retry_r = self.draw_pill(rt, px, cur_y, 50.0, "Retry", false, brushes);
                    hits.push(ChatHitTarget::RetryLast { rect: retry_r });
                }
            }
            cur_y += ACTION_BAR_H;
        }

        (cur_y - y).max(20.0)
    }

    fn draw_pill(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        highlighted: bool,
        brushes: &ChatBrushes,
    ) -> RectF {
        let rect = RectF { x, y, w, h: 19.0 };
        let box_rr = rr(rect.x, rect.y, rect.w, rect.h, 5.0);
        unsafe {
            rt.FillRoundedRectangle(&box_rr, &brushes.pill_bg);
            rt.DrawRoundedRectangle(
                &box_rr,
                if highlighted { &brushes.accent } else { &brushes.border },
                1.0,
                None,
            );
        }
        self.draw_text(
            rt,
            label,
            &self.fmt_meta,
            rect.x,
            rect.y + 2.0,
            rect.w,
            if highlighted { &brushes.accent } else { &brushes.muted },
            true,
        );
        rect
    }

    fn draw_empty_state(
        &self,
        rt: &ID2D1DCRenderTarget,
        viewport: RectF,
        status_banner: Option<&str>,
        brushes: &ChatBrushes,
    ) {
        let msg = status_banner.unwrap_or(
            "Ask anything, paste an image (Ctrl+V), or press Ctrl+N for a fresh chat.",
        );
        let cy = viewport.y + (viewport.h * 0.42).max(20.0);
        self.draw_text(
            rt,
            msg,
            &self.fmt_empty,
            viewport.x + 24.0,
            cy,
            (viewport.w - 48.0).max(40.0),
            &brushes.muted,
            true,
        );
    }

    fn measure_text(&self, text: &str, fmt: &IDWriteTextFormat, max_w: f32) -> (f32, f32) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let Ok(layout) = (unsafe { self.dwrite.CreateTextLayout(&wide, fmt, max_w.max(16.0), 100_000.0) }) else {
            return (max_w, 18.0);
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut m) }.is_ok() {
            (m.widthIncludingTrailingWhitespace.max(1.0), m.height.max(16.0))
        } else {
            (max_w, 18.0)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &self,
        rt: &ID2D1DCRenderTarget,
        text: &str,
        fmt: &IDWriteTextFormat,
        x: f32,
        y: f32,
        max_w: f32,
        brush: &ID2D1SolidColorBrush,
        centered: bool,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let Ok(layout) = (unsafe { self.dwrite.CreateTextLayout(&wide, fmt, max_w.max(8.0), 100_000.0) }) else {
            return;
        };
        if centered {
            let _ = unsafe { layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
        }
        unsafe {
            rt.DrawTextLayout(d2d_pt!(x, y), &layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }
}

struct ChatBrushes {
    text: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    bubble_bg: ID2D1SolidColorBrush,
    pill_bg: ID2D1SolidColorBrush,
}

impl ChatBrushes {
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
            border: mk(c.code_border)?,
            bubble_bg: mk(c.math_bg)?,
            pill_bg: mk(c.code_header_bg)?,
        })
    }
}

fn draw_scrollbar(
    rt: &ID2D1DCRenderTarget,
    viewport: RectF,
    scroll_y: f32,
    total_h: f32,
    brush: &ID2D1SolidColorBrush,
) {
    let track_h = (viewport.h - 12.0).max(20.0);
    let thumb_h = ((viewport.h / total_h.max(1.0)) * track_h).clamp(24.0, track_h);
    let max_scroll = (total_h - viewport.h).max(1.0);
    let ratio = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let thumb_y = viewport.y + 6.0 + ratio * (track_h - thumb_h);
    let thumb = rr(viewport.x + viewport.w - 6.0, thumb_y, 3.5, thumb_h, 1.75);
    unsafe { rt.FillRoundedRectangle(&thumb, brush) };
}

fn make_fmt(
    dwrite: &IDWriteFactory,
    family: &str,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    size: f32,
) -> Result<IDWriteTextFormat, String> {
    let fam_w = to_wide_null(family);
    let fmt = unsafe {
        dwrite.CreateTextFormat(
            PCWSTR(fam_w.as_ptr()),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )
    }
    .map_err(|e| format!("CreateTextFormat failed: {e}"))?;
    let _ = unsafe { fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP) };
    Ok(fmt)
}

fn rr(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
        radiusX: r,
        radiusY: r,
    }
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let single: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        format!("{}…", single.chars().take(max_chars.saturating_sub(1)).collect::<String>())
    }
}

fn darken(c: Rgba, amt: f32) -> Rgba {
    let f = (1.0 - amt).clamp(0.0, 1.0);
    Rgba {
        r: (f32::from(c.r) * f).round() as u8,
        g: (f32::from(c.g) * f).round() as u8,
        b: (f32::from(c.b) * f).round() as u8,
        a: c.a,
    }
}

fn lighten(c: Rgba, amt: f32) -> Rgba {
    let f = amt.clamp(0.0, 1.0);
    Rgba {
        r: (f32::from(c.r) + (255.0 - f32::from(c.r)) * f).round() as u8,
        g: (f32::from(c.g) + (255.0 - f32::from(c.g)) * f).round() as u8,
        b: (f32::from(c.b) + (255.0 - f32::from(c.b)) * f).round() as u8,
        a: c.a,
    }
}

fn blend(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let k = t.clamp(0.0, 1.0);
    let inv = 1.0 - k;
    Rgba {
        r: (f32::from(a.r) * inv + f32::from(b.r) * k).round() as u8,
        g: (f32::from(a.g) * inv + f32::from(b.g) * k).round() as u8,
        b: (f32::from(a.b) * inv + f32::from(b.b) * k).round() as u8,
        a: a.a,
    }
}
