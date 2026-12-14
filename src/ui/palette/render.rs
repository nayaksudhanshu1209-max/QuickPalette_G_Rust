use std::mem::size_of;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{BOOL, PCWSTR, w};

use crate::ai::types::AiChatSession;
use crate::config::{AppConfig, BorderStyle, ResolvedTheme, Rgba};
use crate::icons::IconEngine;
use crate::ui::markdown::{AiChatView, AiChatViewState, ChatHitTarget, MdThemeColors};
use crate::win_utils::to_wide_null;

use super::input::InputState;
use super::layout::{PaletteLayout, PaletteRowView, PopoverState, RectF};

/// Immutable snapshot of geometry and UI state rendered in a single Direct2D frame.
pub struct RenderFrame<'a> {
    pub screen_left: i32,
    pub screen_top: i32,
    pub render_height_dip: f32,
    pub dpi_scale: f32,
    pub alpha_mult: f32,
    pub layout: &'a PaletteLayout,
    pub rows: &'a [PaletteRowView],
    pub icons: &'a IconEngine,
    pub ai_session: Option<&'a AiChatSession>,
    pub ai_status_banner: Option<&'a str>,
    pub ai_generating: bool,
    pub selected_idx: usize,
    pub hovered_idx: Option<usize>,
    pub dock_focused: Option<usize>,
    pub dock_hovered: Option<usize>,
    pub selection_y_anim: f32,
    pub scroll_offset: usize,
    pub total_rows: usize,
    pub caret_visible: bool,
    pub input: &'a InputState,
    pub status_pill: Option<&'a str>,
    pub popover: Option<&'a PopoverState>,
}

/// Hardware-antialiased Direct2D + DirectWrite renderer backed by a 32bpp premultiplied DIB
/// presented atomically via `UpdateLayeredWindow` (zero alpha corruption, `< 16 ms` wake-to-paint).
pub struct PaletteRenderer {
    pub(super) d2d_factory: ID2D1Factory,
    pub(super) dwrite: IDWriteFactory,
    pub(super) rt: ID2D1DCRenderTarget,
    ai_chat_view: AiChatView,
    mem_dc: HDC,
    dib_bmp: HBITMAP,
    old_obj: HGDIOBJ,
    surface_w: i32,
    surface_h: i32,
    font_family: String,
    pub(super) font_size: f32,
    pub(super) input_fmt: IDWriteTextFormat,
    pub(super) title_fmt: IDWriteTextFormat,
    pub(super) sub_fmt: IDWriteTextFormat,
    pub(super) badge_fmt: IDWriteTextFormat,
    pub(super) chip_fmt: IDWriteTextFormat,
}

impl PaletteRenderer {
    pub fn new(cfg: &AppConfig) -> Result<Self, String> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt = unsafe { d2d_factory.CreateDCRenderTarget(&props) }
            .map_err(|e| format!("CreateDCRenderTarget failed: {e}"))?;
        // Grayscale AA preserves per-pixel alpha integrity for `UpdateLayeredWindow` targets.
        unsafe { rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };

        let mem_dc = unsafe { CreateCompatibleDC(None) };
        if mem_dc.is_invalid() {
            return Err("CreateCompatibleDC failed".to_string());
        }

        let size = cfg.font_size as f32;
        let (input_fmt, title_fmt, sub_fmt, badge_fmt, chip_fmt) =
            build_text_formats(&dwrite, &cfg.font_family, size)?;
        let ai_chat_view = AiChatView::new(dwrite.clone(), &cfg.font_family, "Consolas", size)?;

        Ok(Self {
            d2d_factory,
            dwrite,
            rt,
            ai_chat_view,
            mem_dc,
            dib_bmp: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            surface_w: 0,
            surface_h: 0,
            font_family: cfg.font_family.clone(),
            font_size: size,
            input_fmt,
            title_fmt,
            sub_fmt,
            badge_fmt,
            chip_fmt,
        })
    }

    pub fn sync_fonts(&mut self, cfg: &AppConfig) {
        let size = cfg.font_size as f32;
        if self.font_family == cfg.font_family && (self.font_size - size).abs() < 0.01 {
            return;
        }
        if let Ok((i, t, s, b, c)) = build_text_formats(&self.dwrite, &cfg.font_family, size) {
            self.input_fmt = i;
            self.title_fmt = t;
            self.sub_fmt = s;
            self.badge_fmt = b;
            self.chip_fmt = c;
            self.font_family = cfg.font_family.clone();
            self.font_size = size;
            if let Ok(chat) = AiChatView::new(self.dwrite.clone(), &cfg.font_family, "Consolas", size) {
                self.ai_chat_view = chat;
            }
        }
    }

    /// Measures wrapped multi-line input height (clamped to 1..=4 lines) in DIPs.
    pub fn measure_input_height(&self, text: &str, max_width: f32) -> f32 {
        let line_h = (self.font_size * 1.42).max(20.0);
        if text.is_empty() || max_width <= 8.0 {
            return line_h;
        }
        let Ok(layout) = self.build_input_layout(text, max_width, line_h * 4.5) else {
            return line_h;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if unsafe { layout.GetMetrics(&mut metrics) }.is_err() {
            return line_h;
        }
        let lines = metrics.lineCount.clamp(1, 4) as f32;
        metrics.height.clamp(line_h, line_h * lines).min(line_h * 4.0)
    }

    /// Maps a DIP point `(rel_x, rel_y)` relative to `layout.text_rect` to a UTF-16 offset.
    pub fn hit_test_input(&self, text: &str, rel_x: f32, rel_y: f32, max_width: f32) -> usize {
        if text.is_empty() || max_width <= 4.0 {
            return 0;
        }
        let Ok(layout) = self.build_input_layout(text, max_width, self.font_size * 6.0) else {
            return text.encode_utf16().count();
        };
        let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        if unsafe { layout.HitTestPoint(rel_x, rel_y, &mut trailing, &mut inside, &mut metrics) }
            .is_err()
        {
            return 0;
        }
        let pos = metrics.textPosition as usize;
        if trailing.as_bool() {
            pos + (metrics.length as usize).max(1)
        } else {
            pos
        }
    }

    /// Renders `frame` into the premultiplied 32bpp DIB and commits via `UpdateLayeredWindow`.
    pub fn render_and_present(
        &mut self,
        hwnd: HWND,
        cfg: &AppConfig,
        theme: &ResolvedTheme,
        frame: &RenderFrame<'_>,
        ai_view_state: &mut AiChatViewState,
    ) -> Result<Vec<ChatHitTarget>, String> {
        let px_w = ((frame.layout.width_dip * frame.dpi_scale).ceil() as i32).max(1);
        let px_h = ((frame.render_height_dip * frame.dpi_scale).ceil() as i32).max(1);
        self.ensure_surface(px_w, px_h)?;

        let bind_rc = RECT {
            left: 0,
            top: 0,
            right: px_w,
            bottom: px_h,
        };
        let dpi = 96.0 * frame.dpi_scale;
        unsafe {
            self.rt
                .BindDC(self.mem_dc, &bind_rc)
                .map_err(|e| format!("BindDC failed: {e}"))?;
            self.rt.SetDpi(dpi, dpi);
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }

        let chat_hits = self.draw_scene(cfg, theme, frame, ai_view_state);
        unsafe { self.rt.EndDraw(None, None) }
            .map_err(|e| format!("Direct2D EndDraw failed: {e}"))?;

        let pt_dst = POINT {
            x: frame.screen_left,
            y: frame.screen_top,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let sz = SIZE { cx: px_w, cy: px_h };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (frame.alpha_mult.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pt_dst),
                Some(&sz),
                Some(self.mem_dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .map_err(|e| format!("UpdateLayeredWindow failed: {e}"))?;

        Ok(chat_hits)
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> Result<(), String> {
        if self.surface_w == w && self.surface_h == h && !self.dib_bmp.is_invalid() {
            return Ok(());
        }
        self.release_dib();

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down 32bpp BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let hbmp = unsafe {
            CreateDIBSection(Some(self.mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        }
        .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
        self.old_obj = unsafe { SelectObject(self.mem_dc, hbmp.into()) };
        self.dib_bmp = hbmp;
        self.surface_w = w;
        self.surface_h = h;
        Ok(())
    }

    fn release_dib(&mut self) {
        if !self.dib_bmp.is_invalid() {
            unsafe {
                if !self.old_obj.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_obj);
                    self.old_obj = HGDIOBJ::default();
                }
                let _ = DeleteObject(self.dib_bmp.into());
            }
            self.dib_bmp = HBITMAP::default();
            self.surface_w = 0;
            self.surface_h = 0;
        }
    }

    pub(super) fn brush(&self, color: Rgba) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&color.to_d2d(), None) }.ok()
    }

    pub(super) fn fill_rr(&self, rc: RectF, radius: f32, color: Rgba) {
        if let Some(b) = self.brush(color) {
            unsafe { self.rt.FillRoundedRectangle(&rc.to_rounded(radius), &b) };
        }
    }

    pub(super) fn stroke_rr(&self, rc: RectF, radius: f32, color: Rgba, width: f32) {
        if let Some(b) = self.brush(color) {
            unsafe { self.rt.DrawRoundedRectangle(&rc.to_rounded(radius), &b, width, None) };
        }
    }

    pub(super) fn draw_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, color: Rgba, width: f32) {
        if let Some(b) = self.brush(color) {
            let mut p0 = D2D1_ELLIPSE::default().point;
            p0.x = x0;
            p0.y = y0;
            let mut p1 = D2D1_ELLIPSE::default().point;
            p1.x = x1;
            p1.y = y1;
            unsafe {
                self.rt.DrawLine(p0, p1, &b, width, None);
            }
        }
    }

    pub(super) fn draw_text(&self, text: &str, fmt: &IDWriteTextFormat, rc: RectF, color: Rgba) {
        let Some(brush) = self.brush(color) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.rt.DrawText(
                &wide,
                fmt,
                &rc.to_d2d(),
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub(super) fn build_input_layout(
        &self,
        text: &str,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout, ()> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.dwrite
                .CreateTextLayout(&wide, &self.input_fmt, max_w.max(1.0), max_h.max(1.0))
        }
        .map_err(|_| ())
    }

    fn draw_scene(
        &self,
        cfg: &AppConfig,
        theme: &ResolvedTheme,
        f: &RenderFrame<'_>,
        ai_view_state: &mut AiChatViewState,
    ) -> Vec<ChatHitTarget> {
        let radius = cfg.corner_radius as f32;
        let w = f.layout.width_dip;
        let h = f.render_height_dip;
        let outer = RectF::new(0.5, 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0));

        self.fill_rr(outer, radius, theme.bg);
        if !theme.is_light {
            let inset = (radius * 0.75).max(8.0);
            self.draw_line(inset, 1.0, (w - inset).max(inset), 1.0, theme.specular_hairline, 1.0);
        }
        if cfg.border_style != BorderStyle::None {
            let stroke = if cfg.border_style == BorderStyle::Accent { 1.5 } else { 1.0 };
            self.stroke_rr(outer, radius, theme.border, stroke);
        }

        self.draw_input_bar(cfg, theme, f);
        if f.layout.dock_rect.is_some() {
            self.draw_quick_dock(cfg, theme, f);
        }

        let mut chat_hits = Vec::new();
        if let Some(chat_rc) = f.layout.chat_rect {
            let div_y = if chat_rc.y <= f.layout.input_rect.y {
                chat_rc.bottom()
            } else {
                chat_rc.y
            };
            self.draw_line(14.0, div_y, w - 14.0, div_y, theme.divider, 1.0);
            let md_colors = MdThemeColors::from_base_colors(
                theme.bg_solid,
                theme.surface_elevated,
                theme.text_primary,
                theme.text_muted,
                theme.accent,
                theme.border,
            );
            chat_hits = self.ai_chat_view.render_conversation(
                &self.rt,
                chat_rc,
                f.ai_session,
                f.ai_status_banner,
                f.ai_generating,
                &md_colors,
                f.icons,
                ai_view_state,
            );
        } else if !f.rows.is_empty() && f.layout.rows_rect.h > 4.0 {
            self.draw_rows(cfg, theme, f);
        }

        if let Some(pop) = f.popover {
            self.draw_opaque_popover(theme, f, pop, radius);
        }
        chat_hits
    }
}

impl Drop for PaletteRenderer {
    fn drop(&mut self) {
        self.release_dib();
        if !self.mem_dc.is_invalid() {
            let _ = unsafe { DeleteDC(self.mem_dc) };
            self.mem_dc = HDC::default();
        }
    }
}

fn build_text_formats(
    dwrite: &IDWriteFactory,
    family: &str,
    size: f32,
) -> Result<
    (
        IDWriteTextFormat,
        IDWriteTextFormat,
        IDWriteTextFormat,
        IDWriteTextFormat,
        IDWriteTextFormat,
    ),
    String,
> {
    let make = |sz: f32, weight, wrap, align, palign| -> Result<IDWriteTextFormat, String> {
        let fam_w = to_wide_null(family);
        let fmt = unsafe {
            dwrite.CreateTextFormat(
                PCWSTR(fam_w.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                sz,
                w!("en-us"),
            )
        }
        .map_err(|e| format!("CreateTextFormat failed: {e}"))?;
        unsafe {
            let _ = fmt.SetWordWrapping(wrap);
            let _ = fmt.SetTextAlignment(align);
            let _ = fmt.SetParagraphAlignment(palign);
        }
        Ok(fmt)
    };
    Ok((
        make(
            size + 1.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_WORD_WRAPPING_WRAP,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        )?,
        make(
            size,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?,
        make(
            (size - 2.5).max(10.5),
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?,
        make(
            (size - 3.0).max(10.0),
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?,
        make(
            (size - 2.0).max(11.0),
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?,
    ))
}
