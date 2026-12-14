use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_ROUNDED_RECT, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::core::{PCWSTR, w};

use crate::config::{ListMode, Rgba, SearchBucket, THEME_PRESETS};
use crate::icons::IconEngine;
use crate::icons::auto_cache::SobelPreset;
use crate::icons::vectors::draw_generic_icon;
use crate::plugins::types::IconHint;
use crate::ui::palette::layout::RectF;
use crate::win_utils::to_wide_null;

use super::state::{
    PROVIDER_PRESETS, SettingsState, SettingsTab, SettingsTextField, TestConnStatus,
};

macro_rules! d2d_pt {
    ($x:expr, $y:expr) => {{
        let mut p = D2D1_ELLIPSE::default().point;
        p.x = $x;
        p.y = $y;
        p
    }};
}

pub const SIDEBAR_W: f32 = 188.0;
pub const FOOTER_H: f32 = 52.0;
const CONTENT_PAD: f32 = 20.0;
const ROW_H: f32 = 36.0;

/// Theme color tokens used by `SettingsRenderer`.
#[derive(Debug, Clone, Copy)]
pub struct SettingsPalette {
    pub bg: Rgba,
    pub sidebar_bg: Rgba,
    pub surface: Rgba,
    pub input_bg: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub border: Rgba,
    pub danger: Rgba,
    pub success: Rgba,
}

impl SettingsPalette {
    pub fn dark(accent: Rgba) -> Self {
        Self {
            bg: Rgba { r: 24, g: 24, b: 28, a: 255 },
            sidebar_bg: Rgba { r: 19, g: 19, b: 23, a: 255 },
            surface: Rgba { r: 33, g: 34, b: 40, a: 255 },
            input_bg: Rgba { r: 17, g: 18, b: 22, a: 255 },
            text: Rgba { r: 236, g: 238, b: 244, a: 255 },
            muted: Rgba { r: 148, g: 154, b: 168, a: 255 },
            accent,
            border: Rgba { r: 54, g: 57, b: 68, a: 255 },
            danger: Rgba { r: 224, g: 82, b: 82, a: 255 },
            success: Rgba { r: 72, g: 196, b: 120, a: 255 },
        }
    }
}

/// Interactive hit-target emitted during a Settings render pass.
#[derive(Debug, Clone)]
pub enum SettingsHit {
    SelectTab(SettingsTab),
    FocusField(SettingsTextField),
    ToggleStartWithWindows,
    ToggleListMode,
    ToggleAutoFailover,
    ToggleCmdAdmin,
    CaptureHotkey,
    AdjustMaxResults(i32),
    AdjustBucketCap(SearchBucket, i32),
    DragBucketHandle(usize),
    BucketRowSlot(usize),
    AddFolder,
    RemoveFolder(usize),
    SelectTheme(String),
    AdjustOpacity(i32),
    ApplyProviderPreset(usize),
    SaveModelForm,
    ClearModelForm,
    SetActiveModel(String),
    EditModel(String),
    TestModel(String),
    DeleteModel(String),
    SaveBangForm,
    DeleteBang(usize),
    SaveCommandForm,
    DeleteCommand(String),
    SelectSobelPreset(SobelPreset),
    ImportAppIcon(String),
    ResetAppIcon(String),
    ClearIconCache,
    UnhideItem(String),
    ClearFrecency,
    ClearUrlHabits,
    ClearAiSessions,
    SaveAndApply,
    CloseWindow,
}

/// Single hit-testable rectangle paired with its `SettingsHit` action.
#[derive(Debug, Clone)]
pub struct HitEntry {
    pub rect: RectF,
    pub hit: SettingsHit,
}

/// Direct2D + DirectWrite renderer for the QuickPalette Settings window.
pub struct SettingsRenderer {
    d2d_factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    fmt_title: IDWriteTextFormat,
    fmt_section: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
}

impl SettingsRenderer {
    pub fn new(d2d_factory: ID2D1Factory, dwrite: IDWriteFactory) -> Result<Self, String> {
        let fmt_title = make_fmt(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_BOLD, 16.0)?;
        let fmt_section = make_fmt(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0)?;
        let fmt_body = make_fmt(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_NORMAL, 12.5)?;
        let fmt_small = make_fmt(&dwrite, "Segoe UI", DWRITE_FONT_WEIGHT_NORMAL, 11.0)?;
        Ok(Self {
            d2d_factory,
            dwrite,
            fmt_title,
            fmt_section,
            fmt_body,
            fmt_small,
        })
    }

    /// Renders the entire Settings window frame and returns all interactive hit-targets.
    pub fn render(
        &self,
        rt: &ID2D1DCRenderTarget,
        width: f32,
        height: f32,
        state: &mut SettingsState,
        icons: &IconEngine,
        pal: &SettingsPalette,
        caret_visible: bool,
    ) -> Vec<HitEntry> {
        let mut hits = Vec::with_capacity(64);
        let Ok(b) = Brushes::create(rt, pal) else {
            return hits;
        };

        // 1. Background & sidebar rail.
        unsafe {
            rt.FillRectangle(
                &D2D_RECT_F { left: 0.0, top: 0.0, right: width, bottom: height },
                &b.bg,
            );
            rt.FillRectangle(
                &D2D_RECT_F { left: 0.0, top: 0.0, right: SIDEBAR_W, bottom: height - FOOTER_H },
                &b.sidebar_bg,
            );
            rt.DrawLine(
                d2d_pt!(SIDEBAR_W, 0.0),
                d2d_pt!(SIDEBAR_W, height - FOOTER_H),
                &b.border,
                1.0,
                None,
            );
        }

        // 2. Sidebar header & tabs.
        self.draw_text(rt, "QuickPalette", &self.fmt_title, 16.0, 14.0, SIDEBAR_W - 24.0, &b.text, false);
        self.draw_text(rt, "Settings", &self.fmt_small, 16.0, 34.0, SIDEBAR_W - 24.0, &b.muted, false);

        let mut ty = 62.0;
        for tab in SettingsTab::ALL {
            let r = RectF { x: 10.0, y: ty, w: SIDEBAR_W - 20.0, h: 34.0 };
            let active = state.active_tab == tab;
            if active {
                let box_rr = rr(r.x, r.y, r.w, r.h, 7.0);
                unsafe { rt.FillRoundedRectangle(&box_rr, &b.surface) };
                let bar = rr(r.x + 2.0, r.y + 7.0, 3.0, r.h - 14.0, 1.5);
                unsafe { rt.FillRoundedRectangle(&bar, &b.accent) };
            }
            let icon_r = RectF { x: r.x + 12.0, y: r.y + 9.0, w: 16.0, h: 16.0 };
            draw_generic_icon(
                rt,
                &self.d2d_factory,
                if active { &b.accent } else { &b.muted },
                tab.icon_name(),
                icon_r,
            );
            self.draw_text(
                rt,
                tab.label(),
                &self.fmt_body,
                r.x + 36.0,
                r.y + 8.0,
                r.w - 42.0,
                if active { &b.text } else { &b.muted },
                false,
            );
            hits.push(HitEntry { rect: r, hit: SettingsHit::SelectTab(tab) });
            ty += 38.0;
        }

        // 3. Scrollable content viewport.
        let view = RectF {
            x: SIDEBAR_W,
            y: 0.0,
            w: (width - SIDEBAR_W).max(200.0),
            h: (height - FOOTER_H).max(120.0),
        };
        let clip = view.to_d2d();
        unsafe { rt.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };

        let cx = view.x + CONTENT_PAD;
        let cw = (view.w - CONTENT_PAD * 2.0 - 8.0).max(160.0);
        let start_y = CONTENT_PAD - state.scroll_y;
        let mut cy = start_y;

        self.draw_text(rt, state.active_tab.label(), &self.fmt_title, cx, cy, cw, &b.text, false);
        cy += 30.0;

        match state.active_tab {
            SettingsTab::General => self.draw_general_tab(rt, cx, &mut cy, cw, state, &b, &mut hits),
            SettingsTab::SearchAndLimits => {
                self.draw_search_limits_tab(rt, cx, &mut cy, cw, state, &b, caret_visible, &mut hits);
            }
            SettingsTab::Appearance => {
                self.draw_appearance_tab(rt, cx, &mut cy, cw, state, &b, &mut hits);
            }
            SettingsTab::AiModels => {
                self.draw_ai_models_tab(rt, cx, &mut cy, cw, state, &b, caret_visible, &mut hits);
            }
            SettingsTab::BangsAndCommands => {
                self.draw_bangs_commands_tab(rt, cx, &mut cy, cw, state, &b, caret_visible, &mut hits);
            }
            SettingsTab::IconStudio => {
                self.draw_icon_studio_tab(rt, cx, &mut cy, cw, state, icons, pal, &b, caret_visible, &mut hits);
            }
            SettingsTab::HiddenAndData => {
                self.draw_hidden_data_tab(rt, cx, &mut cy, cw, state, &b, &mut hits);
            }
        }

        unsafe { rt.PopAxisAlignedClip() };

        let content_h = (cy - start_y) + CONTENT_PAD * 2.0;
        state.max_scroll_y = (content_h - view.h).max(0.0);
        state.scroll_y = state.scroll_y.clamp(0.0, state.max_scroll_y);

        // 4. Sticky bottom footer with toast & Save/Close buttons.
        self.draw_footer(rt, width, height, state, &b, &mut hits);

        hits
    }

    fn draw_general_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_toggle_row(
            rt, x, y, w, "Launch QuickPalette at Windows startup",
            state.draft.run_at_startup, SettingsHit::ToggleStartWithWindows, b, hits,
        );
        self.draw_toggle_row(
            rt, x, y, w, "Categorized root results (off = flat score list)",
            state.draft.list_mode == ListMode::Categorized, SettingsHit::ToggleListMode, b, hits,
        );

        // Global Hotkey capture row.
        let card = rr(x, *y, w, ROW_H + 8.0, 8.0);
        unsafe {
            rt.FillRoundedRectangle(&card, &b.surface);
            rt.DrawRoundedRectangle(&card, &b.border, 1.0, None);
        }
        self.draw_text(rt, "Global Activation Hotkey", &self.fmt_body, x + 12.0, *y + 13.0, w - 180.0, &b.text, false);
        let hk_label = if state.hotkey_capture.capturing {
            if state.hotkey_capture.preview.is_empty() {
                "Press keys…".to_string()
            } else {
                state.hotkey_capture.preview.clone()
            }
        } else {
            state.draft.hotkey.clone()
        };
        let btn = RectF { x: x + w - 156.0, y: *y + 8.0, w: 144.0, h: 28.0 };
        self.draw_button(rt, btn, &hk_label, state.hotkey_capture.capturing, false, b);
        hits.push(HitEntry { rect: btn, hit: SettingsHit::CaptureHotkey });
        *y += ROW_H + 18.0;

        self.draw_stepper_row(
            rt, x, y, w, "Max root suggestions shown (3–15)",
            &state.draft.max_results.to_string(),
            SettingsHit::AdjustMaxResults(-1), SettingsHit::AdjustMaxResults(1), b, hits,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_search_limits_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        b: &Brushes,
        caret: bool,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_text(
            rt,
            "Root Category Precedence & Caps (drag ≡ to reorder; 0 disables bucket)",
            &self.fmt_section,
            x,
            *y,
            w,
            &b.muted,
            false,
        );
        *y += 24.0;

        for (idx, &bucket) in state.draft.suggestion_limits.order.iter().enumerate() {
            let row_r = RectF { x, y: *y, w, h: ROW_H };
            let dragging = state.bucket_drag.dragging_index == Some(idx);
            let card = rr(row_r.x, row_r.y, row_r.w, row_r.h, 7.0);
            unsafe {
                rt.FillRoundedRectangle(&card, &b.surface);
                rt.DrawRoundedRectangle(&card, if dragging { &b.accent } else { &b.border }, 1.0, None);
            }
            hits.push(HitEntry { rect: row_r, hit: SettingsHit::BucketRowSlot(idx) });

            let handle_r = RectF { x: x + 6.0, y: *y + 4.0, w: 28.0, h: 28.0 };
            self.draw_text(rt, "≡", &self.fmt_section, handle_r.x, handle_r.y + 4.0, handle_r.w, &b.muted, true);
            hits.push(HitEntry { rect: handle_r, hit: SettingsHit::DragBucketHandle(idx) });

            let cap = state.draft.suggestion_limits.cap_for(bucket);
            let label = format!(
                "{}. {}  ({})",
                idx + 1,
                bucket.display_name(),
                if cap == 0 { "Disabled".into() } else { format!("cap {cap}") }
            );
            self.draw_text(rt, &label, &self.fmt_body, x + 38.0, *y + 9.0, w - 160.0, &b.text, false);

            self.draw_inline_stepper(
                rt, x + w - 98.0, *y + 5.0, &cap.to_string(),
                SettingsHit::AdjustBucketCap(bucket, -1), SettingsHit::AdjustBucketCap(bucket, 1), b, hits,
            );
            *y += ROW_H + 6.0;
        }

        *y += 12.0;
        self.draw_text(rt, "Indexed Folders", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        let inp_r = RectF { x, y: *y, w: w - 82.0, h: 30.0 };
        self.draw_input(rt, inp_r, SettingsTextField::FolderInput, "%USERPROFILE%\\Projects", false, state, b, caret, hits);
        let add_r = RectF { x: x + w - 74.0, y: *y, w: 74.0, h: 30.0 };
        self.draw_button(rt, add_r, "Add", true, false, b);
        hits.push(HitEntry { rect: add_r, hit: SettingsHit::AddFolder });
        *y += 38.0;

        for (i, folder) in state.draft.indexed_folders.iter().enumerate() {
            let row = rr(x, *y, w, 30.0, 6.0);
            unsafe { rt.FillRoundedRectangle(&row, &b.surface) };
            self.draw_text(rt, folder, &self.fmt_small, x + 10.0, *y + 7.0, w - 76.0, &b.text, false);
            let rm_r = RectF { x: x + w - 58.0, y: *y + 4.0, w: 52.0, h: 22.0 };
            self.draw_button(rt, rm_r, "Remove", false, true, b);
            hits.push(HitEntry { rect: rm_r, hit: SettingsHit::RemoveFolder(i) });
            *y += 34.0;
        }
    }

    fn draw_appearance_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_text(rt, "Theme Preset", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 24.0;

        let mut px = x;
        for preset in THEME_PRESETS {
            let active = state.draft.theme_preset.eq_ignore_ascii_case(preset.id);
            let btn = RectF { x: px, y: *y, w: 122.0, h: 30.0 };
            self.draw_button(rt, btn, preset.name, active, false, b);
            hits.push(HitEntry { rect: btn, hit: SettingsHit::SelectTheme(preset.id.to_string()) });
            px += 128.0;
            if px + 122.0 > x + w {
                px = x;
                *y += 36.0;
            }
        }
        *y += 44.0;

        let pct = ((f32::from(state.draft.opacity) / 255.0) * 100.0).round() as i32;
        self.draw_stepper_row(
            rt, x, y, w, "Window Opacity (%)",
            &format!("{pct}%"),
            SettingsHit::AdjustOpacity(-5), SettingsHit::AdjustOpacity(5), b, hits,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ai_models_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        b: &Brushes,
        caret: bool,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_toggle_row(
            rt, x, y, w, "Automatic cross-provider failover on rate-limit/errors",
            state.draft.ai.auto_fallback, SettingsHit::ToggleAutoFailover, b, hits,
        );

        self.draw_text(rt, "Configured BYOM Profiles", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        for profile in &state.draft.ai_models {
            let active = state.draft.ai.active_model_id == profile.id;
            let card_h = 56.0;
            let card = rr(x, *y, w, card_h, 7.0);
            unsafe {
                rt.FillRoundedRectangle(&card, &b.surface);
                rt.DrawRoundedRectangle(&card, if active { &b.accent } else { &b.border }, 1.0, None);
            }
            let title = format!("{}  ({})", profile.label, profile.model_request_name);
            self.draw_text(rt, &title, &self.fmt_body, x + 10.0, *y + 8.0, w - 250.0, &b.text, false);

            let sub = match state.test_statuses.get(&profile.id) {
                Some(TestConnStatus::Running) => "Testing connection…".to_string(),
                Some(TestConnStatus::Success { detail }) => format!("✓ {detail}"),
                Some(TestConnStatus::Failed { detail }) => format!("✗ {detail}"),
                None => profile.server_endpoint.clone(),
            };
            self.draw_text(rt, &sub, &self.fmt_small, x + 10.0, *y + 30.0, w - 250.0, &b.muted, false);

            let mut bx = x + w - 234.0;
            for (lbl, accent, danger, hit) in [
                (if active { "Active" } else { "Use" }, active, false, SettingsHit::SetActiveModel(profile.id.clone())),
                ("Test", false, false, SettingsHit::TestModel(profile.id.clone())),
                ("Edit", false, false, SettingsHit::EditModel(profile.id.clone())),
                ("Del", false, true, SettingsHit::DeleteModel(profile.id.clone())),
            ] {
                let r = RectF { x: bx, y: *y + 15.0, w: 54.0, h: 26.0 };
                self.draw_button(rt, r, lbl, accent, danger, b);
                hits.push(HitEntry { rect: r, hit });
                bx += 58.0;
            }
            *y += card_h + 8.0;
        }

        // Quick provider presets + Add/Edit form.
        *y += 6.0;
        self.draw_text(rt, "Add / Edit BYOM Model (Quick Presets)", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        let mut px = x;
        for (i, preset) in PROVIDER_PRESETS.iter().enumerate() {
            let r = RectF { x: px, y: *y, w: 94.0, h: 24.0 };
            self.draw_button(rt, r, preset.label, false, false, b);
            hits.push(HitEntry { rect: r, hit: SettingsHit::ApplyProviderPreset(i) });
            px += 100.0;
            if px + 94.0 > x + w {
                px = x;
                *y += 28.0;
            }
        }
        *y += 34.0;

        let half = (w - 10.0) * 0.5;
        self.draw_input(rt, RectF { x, y: *y, w: half, h: 30.0 }, SettingsTextField::ModelLabel, "Display Label (e.g. OpenAI)", false, state, b, caret, hits);
        self.draw_input(rt, RectF { x: x + half + 10.0, y: *y, w: half, h: 30.0 }, SettingsTextField::ModelName, "Model ID (e.g. gpt-4o-mini)", false, state, b, caret, hits);
        *y += 36.0;
        self.draw_input(rt, RectF { x, y: *y, w, h: 30.0 }, SettingsTextField::ModelEndpoint, "https://api.openai.com/v1/chat/completions", false, state, b, caret, hits);
        *y += 36.0;
        let key_ph = if state.model_form.has_existing_key {
            "API Key stored via DPAPI (leave blank to keep)"
        } else {
            "API Key (encrypted via Windows DPAPI)"
        };
        self.draw_input(rt, RectF { x, y: *y, w: w - 120.0, h: 30.0 }, SettingsTextField::ModelApiKey, key_ph, true, state, b, caret, hits);
        self.draw_input(rt, RectF { x: x + w - 110.0, y: *y, w: 110.0, h: 30.0 }, SettingsTextField::ModelMaxTokens, "Context size", false, state, b, caret, hits);
        *y += 38.0;

        let save_r = RectF { x, y: *y, w: 112.0, h: 28.0 };
        self.draw_button(rt, save_r, "Save Profile", true, false, b);
        hits.push(HitEntry { rect: save_r, hit: SettingsHit::SaveModelForm });
        let clr_r = RectF { x: x + 120.0, y: *y, w: 72.0, h: 28.0 };
        self.draw_button(rt, clr_r, "Clear", false, false, b);
        hits.push(HitEntry { rect: clr_r, hit: SettingsHit::ClearModelForm });
        *y += 38.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bangs_commands_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        b: &Brushes,
        caret: bool,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_text(rt, "Custom Web Bangs (!trigger + Space)", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        self.draw_input(rt, RectF { x, y: *y, w: 80.0, h: 28.0 }, SettingsTextField::BangTrigger, "yt", false, state, b, caret, hits);
        self.draw_input(rt, RectF { x: x + 86.0, y: *y, w: 130.0, h: 28.0 }, SettingsTextField::BangName, "YouTube", false, state, b, caret, hits);
        self.draw_input(rt, RectF { x: x + 222.0, y: *y, w: (w - 300.0).max(80.0), h: 28.0 }, SettingsTextField::BangUrlTemplate, "https://.../?q={query}", false, state, b, caret, hits);
        let add_b = RectF { x: x + w - 70.0, y: *y, w: 70.0, h: 28.0 };
        self.draw_button(rt, add_b, "Add", true, false, b);
        hits.push(HitEntry { rect: add_b, hit: SettingsHit::SaveBangForm });
        *y += 34.0;

        for (i, bang) in state.draft.bangs.iter().enumerate() {
            let row = rr(x, *y, w, 28.0, 5.0);
            unsafe { rt.FillRoundedRectangle(&row, &b.surface) };
            let txt = format!("!{}  —  {}  ({})", bang.trigger, bang.name, bang.url_template);
            self.draw_text(rt, &txt, &self.fmt_small, x + 8.0, *y + 6.0, w - 66.0, &b.text, false);
            let del = RectF { x: x + w - 52.0, y: *y + 3.0, w: 46.0, h: 22.0 };
            self.draw_button(rt, del, "Del", false, true, b);
            hits.push(HitEntry { rect: del, hit: SettingsHit::DeleteBang(i) });
            *y += 32.0;
        }

        *y += 12.0;
        self.draw_text(rt, "Custom Commands (cmd + Space)", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        let half = (w - 86.0) * 0.5;
        self.draw_input(rt, RectF { x, y: *y, w: half, h: 28.0 }, SettingsTextField::CmdName, "Command Name", false, state, b, caret, hits);
        self.draw_input(rt, RectF { x: x + half + 6.0, y: *y, w: half, h: 28.0 }, SettingsTextField::CmdTarget, "Target exe / URI", false, state, b, caret, hits);
        let add_c = RectF { x: x + w - 70.0, y: *y, w: 70.0, h: 28.0 };
        self.draw_button(rt, add_c, "Add", true, false, b);
        hits.push(HitEntry { rect: add_c, hit: SettingsHit::SaveCommandForm });
        *y += 34.0;

        for (name, target) in &state.draft.commands {
            let row = rr(x, *y, w, 28.0, 5.0);
            unsafe { rt.FillRoundedRectangle(&row, &b.surface) };
            let txt = format!("{name}  —  {target}");
            self.draw_text(rt, &txt, &self.fmt_small, x + 8.0, *y + 6.0, w - 66.0, &b.text, false);
            let del = RectF { x: x + w - 52.0, y: *y + 3.0, w: 46.0, h: 22.0 };
            self.draw_button(rt, del, "Del", false, true, b);
            hits.push(HitEntry { rect: del, hit: SettingsHit::DeleteCommand(name.clone()) });
            *y += 32.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_icon_studio_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        icons: &IconEngine,
        pal: &SettingsPalette,
        b: &Brushes,
        caret: bool,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_text(rt, "Sobel Line-Art Extraction Preset", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        let mut px = x;
        for preset in SobelPreset::ALL {
            let active = state.icon_studio.selected_preset == preset;
            let r = RectF { x: px, y: *y, w: 106.0, h: 28.0 };
            self.draw_button(rt, r, preset.label(), active, false, b);
            hits.push(HitEntry { rect: r, hit: SettingsHit::SelectSobelPreset(preset) });
            px += 112.0;
            if px + 106.0 > x + w {
                px = x;
                *y += 34.0;
            }
        }
        *y += 40.0;

        self.draw_input(rt, RectF { x, y: *y, w: w - 126.0, h: 30.0 }, SettingsTextField::IconSearch, "Filter installed apps…", false, state, b, caret, hits);
        let clr = RectF { x: x + w - 118.0, y: *y, w: 118.0, h: 30.0 };
        self.draw_button(rt, clr, "Clear Cache", false, false, b);
        hits.push(HitEntry { rect: clr, hit: SettingsHit::ClearIconCache });
        *y += 38.0;

        for app in state.filtered_icon_apps().into_iter().take(40) {
            let row = rr(x, *y, w, 36.0, 6.0);
            unsafe { rt.FillRoundedRectangle(&row, &b.surface) };
            let icon_r = RectF { x: x + 8.0, y: *y + 7.0, w: 22.0, h: 22.0 };
            let hint = IconHint::App { id: app.id.clone(), target_path: app.target_path.clone() };
            icons.draw_icon(rt, &self.d2d_factory, &b.accent, &hint, &app.name, "", pal.accent, icon_r);

            self.draw_text(rt, &app.name, &self.fmt_body, x + 38.0, *y + 9.0, w - 190.0, &b.text, false);
            let imp = RectF { x: x + w - 138.0, y: *y + 6.0, w: 66.0, h: 24.0 };
            self.draw_button(rt, imp, "Import…", false, false, b);
            hits.push(HitEntry { rect: imp, hit: SettingsHit::ImportAppIcon(app.id.clone()) });

            if icons.has_custom_override(&app.id) {
                let rst = RectF { x: x + w - 66.0, y: *y + 6.0, w: 60.0, h: 24.0 };
                self.draw_button(rt, rst, "Reset", false, true, b);
                hits.push(HitEntry { rect: rst, hit: SettingsHit::ResetAppIcon(app.id.clone()) });
            }
            *y += 40.0;
        }
    }

    fn draw_hidden_data_tab(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        state: &SettingsState,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        self.draw_text(rt, "Local Data Maintenance", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 24.0;

        let mut bx = x;
        for (lbl, hit) in [
            ("Clear Frecency", SettingsHit::ClearFrecency),
            ("Clear URL Habits", SettingsHit::ClearUrlHabits),
            ("Clear AI Chats", SettingsHit::ClearAiSessions),
        ] {
            let r = RectF { x: bx, y: *y, w: 132.0, h: 30.0 };
            self.draw_button(rt, r, lbl, false, true, b);
            hits.push(HitEntry { rect: r, hit });
            bx += 140.0;
        }
        *y += 44.0;

        self.draw_text(rt, "Hidden Items (click Restore to unhide)", &self.fmt_section, x, *y, w, &b.muted, false);
        *y += 22.0;

        if state.draft.hidden_ids.is_empty() {
            self.draw_text(rt, "No hidden items.", &self.fmt_small, x, *y, w, &b.muted, false);
            *y += 24.0;
        } else {
            for id in &state.draft.hidden_ids {
                let row = rr(x, *y, w, 28.0, 5.0);
                unsafe { rt.FillRoundedRectangle(&row, &b.surface) };
                self.draw_text(rt, id, &self.fmt_small, x + 8.0, *y + 6.0, w - 84.0, &b.text, false);
                let r = RectF { x: x + w - 70.0, y: *y + 3.0, w: 64.0, h: 22.0 };
                self.draw_button(rt, r, "Restore", false, false, b);
                hits.push(HitEntry { rect: r, hit: SettingsHit::UnhideItem(id.clone()) });
                *y += 32.0;
            }
        }
    }

    fn draw_footer(
        &self,
        rt: &ID2D1DCRenderTarget,
        width: f32,
        height: f32,
        state: &SettingsState,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        let fy = height - FOOTER_H;
        unsafe {
            rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: fy, right: width, bottom: height }, &b.sidebar_bg);
            rt.DrawLine(d2d_pt!(0.0, fy), d2d_pt!(width, fy), &b.border, 1.0, None);
        }
        if let Some((msg, is_err)) = &state.toast {
            self.draw_text(
                rt, msg, &self.fmt_small, 16.0, fy + 18.0, width - 260.0,
                if *is_err { &b.danger } else { &b.success }, false,
            );
        } else if state.dirty {
            self.draw_text(rt, "Unsaved changes", &self.fmt_small, 16.0, fy + 18.0, 180.0, &b.muted, false);
        }

        let close_r = RectF { x: width - 216.0, y: fy + 11.0, w: 86.0, h: 30.0 };
        self.draw_button(rt, close_r, "Close", false, false, b);
        hits.push(HitEntry { rect: close_r, hit: SettingsHit::CloseWindow });

        let save_r = RectF { x: width - 122.0, y: fy + 11.0, w: 106.0, h: 30.0 };
        self.draw_button(rt, save_r, "Save & Apply", true, false, b);
        hits.push(HitEntry { rect: save_r, hit: SettingsHit::SaveAndApply });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_toggle_row(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        label: &str,
        checked: bool,
        hit: SettingsHit,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        let card = rr(x, *y, w, ROW_H, 7.0);
        unsafe {
            rt.FillRoundedRectangle(&card, &b.surface);
            rt.DrawRoundedRectangle(&card, &b.border, 1.0, None);
        }
        self.draw_text(rt, label, &self.fmt_body, x + 12.0, *y + 9.0, w - 70.0, &b.text, false);

        let sw = RectF { x: x + w - 48.0, y: *y + 8.0, w: 36.0, h: 20.0 };
        let track = rr(sw.x, sw.y, sw.w, sw.h, 10.0);
        unsafe { rt.FillRoundedRectangle(&track, if checked { &b.accent } else { &b.border }) };
        let knob = D2D1_ELLIPSE {
            point: d2d_pt!(if checked { sw.x + 26.0 } else { sw.x + 10.0 }, sw.y + 10.0),
            radiusX: 7.0,
            radiusY: 7.0,
        };
        unsafe { rt.FillEllipse(&knob, &b.text) };
        hits.push(HitEntry { rect: sw, hit });
        *y += ROW_H + 8.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_stepper_row(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: &mut f32,
        w: f32,
        label: &str,
        val: &str,
        dec: SettingsHit,
        inc: SettingsHit,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        let card = rr(x, *y, w, ROW_H, 7.0);
        unsafe {
            rt.FillRoundedRectangle(&card, &b.surface);
            rt.DrawRoundedRectangle(&card, &b.border, 1.0, None);
        }
        self.draw_text(rt, label, &self.fmt_body, x + 12.0, *y + 9.0, w - 130.0, &b.text, false);
        self.draw_inline_stepper(rt, x + w - 106.0, *y + 5.0, val, dec, inc, b, hits);
        *y += ROW_H + 8.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inline_stepper(
        &self,
        rt: &ID2D1DCRenderTarget,
        x: f32,
        y: f32,
        val: &str,
        dec: SettingsHit,
        inc: SettingsHit,
        b: &Brushes,
        hits: &mut Vec<HitEntry>,
    ) {
        let minus = RectF { x, y, w: 26.0, h: 26.0 };
        self.draw_button(rt, minus, "−", false, false, b);
        hits.push(HitEntry { rect: minus, hit: dec });
        self.draw_text(rt, val, &self.fmt_body, x + 28.0, y + 4.0, 38.0, &b.text, true);
        let plus = RectF { x: x + 68.0, y, w: 26.0, h: 26.0 };
        self.draw_button(rt, plus, "+", false, false, b);
        hits.push(HitEntry { rect: plus, hit: inc });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_input(
        &self,
        rt: &ID2D1DCRenderTarget,
        rect: RectF,
        field: SettingsTextField,
        placeholder: &str,
        masked: bool,
        state: &SettingsState,
        b: &Brushes,
        caret: bool,
        hits: &mut Vec<HitEntry>,
    ) {
        let focused = state.focused_field == Some(field);
        let box_rr = rr(rect.x, rect.y, rect.w, rect.h, 6.0);
        unsafe {
            rt.FillRoundedRectangle(&box_rr, &b.input_bg);
            rt.DrawRoundedRectangle(&box_rr, if focused { &b.accent } else { &b.border }, 1.0, None);
        }
        let raw = state.field_text(field);
        let display = if raw.is_empty() {
            placeholder.to_string()
        } else if masked {
            "•".repeat(raw.chars().count().min(32))
        } else {
            raw.to_string()
        };
        let suffix = if focused && caret && !raw.is_empty() { "|" } else { "" };
        let shown = format!("{display}{suffix}");
        self.draw_text(
            rt, &shown, &self.fmt_small, rect.x + 8.0, rect.y + 7.0, (rect.w - 16.0).max(16.0),
            if raw.is_empty() { &b.muted } else { &b.text }, false,
        );
        hits.push(HitEntry { rect, hit: SettingsHit::FocusField(field) });
    }

    fn draw_button(
        &self,
        rt: &ID2D1DCRenderTarget,
        rect: RectF,
        label: &str,
        primary: bool,
        danger: bool,
        b: &Brushes,
    ) {
        let box_rr = rr(rect.x, rect.y, rect.w, rect.h, 6.0);
        unsafe {
            rt.FillRoundedRectangle(&box_rr, if primary { &b.accent } else { &b.surface });
            rt.DrawRoundedRectangle(
                &box_rr,
                if danger { &b.danger } else if primary { &b.accent } else { &b.border },
                1.0,
                None,
            );
        }
        self.draw_text(
            rt, label, &self.fmt_small, rect.x + 4.0, rect.y + (rect.h - 15.0) * 0.5,
            (rect.w - 8.0).max(8.0), if danger { &b.danger } else { &b.text }, true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &self,
        rt: &ID2D1DCRenderTarget,
        text: &str,
        fmt: &IDWriteTextFormat,
        x: f32,
        y: f32,
        w: f32,
        brush: &ID2D1SolidColorBrush,
        centered: bool,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let Ok(layout) = (unsafe { self.dwrite.CreateTextLayout(&wide, fmt, w.max(8.0), 40.0) }) else {
            return;
        };
        let _ = unsafe {
            layout.SetTextAlignment(if centered {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            })
        };
        unsafe { rt.DrawTextLayout(d2d_pt!(x, y), &layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
    }
}

struct Brushes {
    bg: ID2D1SolidColorBrush,
    sidebar_bg: ID2D1SolidColorBrush,
    surface: ID2D1SolidColorBrush,
    input_bg: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    danger: ID2D1SolidColorBrush,
    success: ID2D1SolidColorBrush,
}

impl Brushes {
    fn create(rt: &ID2D1DCRenderTarget, p: &SettingsPalette) -> Result<Self, String> {
        let mk = |c: Rgba| -> Result<ID2D1SolidColorBrush, String> {
            let color = D2D1_COLOR_F {
                r: f32::from(c.r) / 255.0,
                g: f32::from(c.g) / 255.0,
                b: f32::from(c.b) / 255.0,
                a: f32::from(c.a) / 255.0,
            };
            unsafe { rt.CreateSolidColorBrush(&color, None) }.map_err(|e| format!("brush: {e}"))
        };
        Ok(Self {
            bg: mk(p.bg)?,
            sidebar_bg: mk(p.sidebar_bg)?,
            surface: mk(p.surface)?,
            input_bg: mk(p.input_bg)?,
            text: mk(p.text)?,
            muted: mk(p.muted)?,
            accent: mk(p.accent)?,
            border: mk(p.border)?,
            danger: mk(p.danger)?,
            success: mk(p.success)?,
        })
    }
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
            PCWSTR(fam_w.as_ptr()), None, weight, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"),
        )
    }
    .map_err(|e| format!("CreateTextFormat: {e}"))?;
    let _ = unsafe { fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP) };
    Ok(fmt)
}

fn rr(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h },
        radiusX: r,
        radiusY: r,
    }
}
