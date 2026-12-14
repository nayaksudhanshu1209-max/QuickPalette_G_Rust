use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};

use crate::ui::palette::layout::RectF;

/// Canonical list of all 28 built-in generic Direct2D vector icons.
pub const GENERIC_ICON_NAMES: &[&str] = &[
    "search",
    "apps",
    "folder",
    "file",
    "code",
    "terminal",
    "settings",
    "calculator",
    "globe",
    "clipboard",
    "sparkles",
    "power",
    "lock",
    "moon",
    "monitor",
    "volume",
    "wifi",
    "bluetooth",
    "battery",
    "palette",
    "shield",
    "refresh",
    "clock",
    "image",
    "play",
    "archive",
    "user",
    "bolt",
];

/// Maps a lowercase file extension (without leading dot) to one of the 28 generic icons.
pub fn icon_for_extension(ext: &str) -> &'static str {
    match ext.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
        // Source code & structured config
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "go" | "py" | "js"
        | "jsx" | "ts" | "tsx" | "html" | "htm" | "css" | "scss" | "xml" | "json" | "yaml"
        | "yml" | "toml" | "ini" | "sql" | "lua" | "zig" | "swift" | "dart" | "php" | "rb" => {
            "code"
        }
        // Shell scripts & executables
        "ps1" | "bat" | "cmd" | "sh" | "bash" | "zsh" | "vbs" => "terminal",
        "exe" | "msi" | "msix" | "appx" | "lnk" | "com" => "apps",
        "dll" | "sys" | "drv" | "cpl" | "msc" | "reg" => "settings",
        // Images & design
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" | "tif" | "tiff"
        | "avif" | "heic" | "psd" => "image",
        // Audio & video
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma" => "volume",
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "m4v" => "play",
        // Archives & disk images
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" | "iso" | "cab" | "img" => {
            "archive"
        }
        // Security / certificates
        "pem" | "crt" | "cer" | "pfx" | "p12" | "key" | "pub" => "lock",
        // Web shortcuts
        "url" | "webloc" => "globe",
        // Documents & fallback
        _ => "file",
    }
}

/// Normalizes plugin icon hints and aliases onto the 28 canonical generic vector icons.
pub fn normalize_generic_name(name: &str) -> &'static str {
    match name.trim().to_ascii_lowercase().as_str() {
        "search" => "search",
        "apps" | "grid" | "cpu" => "apps",
        "folder" | "dir" => "folder",
        "file" | "doc" | "text" | "info" => "file",
        "code" | "edit" => "code",
        "terminal" | "keyboard" | "mouse" | "gamepad" => "terminal",
        "settings" | "wrench" | "printer" | "usb" => "settings",
        "calculator" | "calc" => "calculator",
        "globe" | "network" | "web" => "globe",
        "clipboard" | "clip" => "clipboard",
        "sparkles" | "ai" | "bell" => "sparkles",
        "power" => "power",
        "lock" | "key" => "lock",
        "moon" | "sleep" => "moon",
        "monitor" | "display" | "window" => "monitor",
        "volume" | "sound" | "audio" => "volume",
        "wifi" | "wireless" => "wifi",
        "bluetooth" | "bt" => "bluetooth",
        "battery" => "battery",
        "palette" | "theme" => "palette",
        "shield" | "security" => "shield",
        "refresh" | "reload" | "update" => "refresh",
        "clock" | "time" => "clock",
        "image" | "camera" | "photo" => "image",
        "play" | "video" | "media" => "play",
        "archive" | "drive" | "zip" => "archive",
        "user" | "account" => "user",
        "bolt" | "rocket" | "flash" => "bolt",
        _ => "file",
    }
}

/// Draws a hardware-antialiased generic vector icon scaled cleanly into `rect` (DIPs).
pub fn draw_generic_icon(
    rt: &ID2D1DCRenderTarget,
    factory: &ID2D1Factory,
    brush: &ID2D1SolidColorBrush,
    name: &str,
    rect: RectF,
) {
    let c = ViewBoxCanvas::new(rt, factory, brush, rect);
    match normalize_generic_name(name) {
        "search" => draw_search(&c),
        "apps" => draw_apps(&c),
        "folder" => draw_folder(&c),
        "file" => draw_file(&c),
        "code" => draw_code(&c),
        "terminal" => draw_terminal(&c),
        "settings" => draw_settings(&c),
        "calculator" => draw_calculator(&c),
        "globe" => draw_globe(&c),
        "clipboard" => draw_clipboard(&c),
        "sparkles" => draw_sparkles(&c),
        "power" => draw_power(&c),
        "lock" => draw_lock(&c),
        "moon" => draw_moon(&c),
        "monitor" => draw_monitor(&c),
        "volume" => draw_volume(&c),
        "wifi" => draw_wifi(&c),
        "bluetooth" => draw_bluetooth(&c),
        "battery" => draw_battery(&c),
        "palette" => draw_palette(&c),
        "shield" => draw_shield(&c),
        "refresh" => draw_refresh(&c),
        "clock" => draw_clock(&c),
        "image" => draw_image(&c),
        "play" => draw_play(&c),
        "archive" => draw_archive(&c),
        "user" => draw_user(&c),
        "bolt" => draw_bolt(&c),
        _ => draw_file(&c),
    }
}

/// Lightweight 24x24 virtual viewBox wrapper over a Direct2D render target.
pub(super) struct ViewBoxCanvas<'a> {
    rt: &'a ID2D1DCRenderTarget,
    factory: &'a ID2D1Factory,
    brush: &'a ID2D1SolidColorBrush,
    ox: f32,
    oy: f32,
    scale: f32,
    stroke: f32,
}

impl<'a> ViewBoxCanvas<'a> {
    pub(super) fn new(
        rt: &'a ID2D1DCRenderTarget,
        factory: &'a ID2D1Factory,
        brush: &'a ID2D1SolidColorBrush,
        rect: RectF,
    ) -> Self {
        let side = rect.w.min(rect.h).max(8.0);
        let ox = rect.x + (rect.w - side) * 0.5;
        let oy = rect.y + (rect.h - side) * 0.5;
        let scale = side / 24.0;
        let stroke = (1.75 * scale).max(1.2);
        Self { rt, factory, brush, ox, oy, scale, stroke }
    }

    pub(super) fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let mut p0 = D2D1_ELLIPSE::default().point;
        p0.x = self.ox + x0 * self.scale;
        p0.y = self.oy + y0 * self.scale;
        let mut p1 = D2D1_ELLIPSE::default().point;
        p1.x = self.ox + x1 * self.scale;
        p1.y = self.oy + y1 * self.scale;
        unsafe {
            self.rt.DrawLine(p0, p1, self.brush, self.stroke, None);
        }
    }

    pub(super) fn stroke_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: self.ox + x * self.scale,
                top: self.oy + y * self.scale,
                right: self.ox + (x + w) * self.scale,
                bottom: self.oy + (y + h) * self.scale,
            },
            radiusX: r * self.scale,
            radiusY: r * self.scale,
        };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.brush, self.stroke, None) };
    }

    pub(super) fn fill_rr(&self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: self.ox + x * self.scale,
                top: self.oy + y * self.scale,
                right: self.ox + (x + w) * self.scale,
                bottom: self.oy + (y + h) * self.scale,
            },
            radiusX: r * self.scale,
            radiusY: r * self.scale,
        };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.brush) };
    }

    pub(super) fn stroke_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32) {
        let mut pt = D2D1_ELLIPSE::default().point;
        pt.x = self.ox + cx * self.scale;
        pt.y = self.oy + cy * self.scale;
        let el = D2D1_ELLIPSE {
            point: pt,
            radiusX: rx * self.scale,
            radiusY: ry * self.scale,
        };
        unsafe { self.rt.DrawEllipse(&el, self.brush, self.stroke, None) };
    }

    pub(super) fn fill_circle(&self, cx: f32, cy: f32, r: f32) {
        let mut pt = D2D1_ELLIPSE::default().point;
        pt.x = self.ox + cx * self.scale;
        pt.y = self.oy + cy * self.scale;
        let el = D2D1_ELLIPSE {
            point: pt,
            radiusX: r * self.scale,
            radiusY: r * self.scale,
        };
        unsafe { self.rt.FillEllipse(&el, self.brush) };
    }

    pub(super) fn polyline(&self, pts: &[(f32, f32)], closed: bool, filled: bool) {
        if pts.len() < 2 {
            return;
        }
        let Ok(path) = (unsafe { self.factory.CreatePathGeometry() }) else {
            return;
        };
        let Ok(sink) = (unsafe { path.Open() }) else {
            return;
        };
        let mut first = D2D1_ELLIPSE::default().point;
        first.x = self.ox + pts[0].0 * self.scale;
        first.y = self.oy + pts[0].1 * self.scale;
        unsafe {
            sink.BeginFigure(
                first,
                if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW },
            );
            for &(x, y) in &pts[1..] {
                let mut p = D2D1_ELLIPSE::default().point;
                p.x = self.ox + x * self.scale;
                p.y = self.oy + y * self.scale;
                sink.AddLine(p);
            }
            sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            if sink.Close().is_ok() {
                if filled {
                    self.rt.FillGeometry(&path, self.brush, None);
                } else {
                    self.rt.DrawGeometry(&path, self.brush, self.stroke, None);
                }
            }
        }
    }
}

// --- 28 Generic Vector Icon Implementations (24x24 viewBox) ---

fn draw_search(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(10.5, 10.5, 6.5, 6.5);
    c.line(15.5, 15.5, 20.5, 20.5);
}

fn draw_apps(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(3.5, 3.5, 7.0, 7.0, 1.8);
    c.stroke_rr(13.5, 3.5, 7.0, 7.0, 1.8);
    c.stroke_rr(3.5, 13.5, 7.0, 7.0, 1.8);
    c.stroke_rr(13.5, 13.5, 7.0, 7.0, 1.8);
}

fn draw_folder(c: &ViewBoxCanvas<'_>) {
    c.polyline(
        &[(3.0, 6.5), (9.5, 6.5), (11.5, 9.0), (21.0, 9.0), (21.0, 19.0), (3.0, 19.0)],
        true,
        false,
    );
}

fn draw_file(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(5.5, 3.0), (14.5, 3.0), (18.5, 7.0), (18.5, 21.0), (5.5, 21.0)], true, false);
    c.polyline(&[(14.5, 3.0), (14.5, 7.5), (18.5, 7.5)], false, false);
    c.line(8.5, 12.0, 15.5, 12.0);
    c.line(8.5, 16.0, 13.5, 16.0);
}

fn draw_code(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(8.0, 7.0), (3.5, 12.0), (8.0, 17.0)], false, false);
    c.polyline(&[(16.0, 7.0), (20.5, 12.0), (16.0, 17.0)], false, false);
    c.line(13.5, 5.5, 10.5, 18.5);
}

fn draw_terminal(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(2.5, 4.0, 19.0, 16.0, 2.5);
    c.polyline(&[(6.5, 9.0), (10.0, 12.0), (6.5, 15.0)], false, false);
    c.line(12.0, 15.5, 17.5, 15.5);
}

fn draw_settings(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 3.4, 3.4);
    c.stroke_ellipse(12.0, 12.0, 6.8, 6.8);
    for deg in [0.0f32, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0] {
        let rad = deg.to_radians();
        c.line(
            12.0 + rad.cos() * 6.8,
            12.0 + rad.sin() * 6.8,
            12.0 + rad.cos() * 9.5,
            12.0 + rad.sin() * 9.5,
        );
    }
}

fn draw_calculator(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(4.5, 2.5, 15.0, 19.0, 2.5);
    c.stroke_rr(7.5, 5.5, 9.0, 3.8, 1.0);
    for &(x, y) in &[(8.5, 13.0), (12.0, 13.0), (15.5, 13.0), (8.5, 17.0), (12.0, 17.0), (15.5, 17.0)] {
        c.fill_circle(x, y, 1.15);
    }
}

fn draw_globe(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.8, 8.8);
    c.stroke_ellipse(12.0, 12.0, 4.2, 8.8);
    c.line(3.5, 12.0, 20.5, 12.0);
}

fn draw_clipboard(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(5.0, 5.0, 14.0, 16.5, 2.2);
    c.stroke_rr(8.5, 2.5, 7.0, 4.0, 1.2);
    c.line(8.5, 11.5, 15.5, 11.5);
    c.line(8.5, 15.5, 13.5, 15.5);
}

fn draw_sparkles(c: &ViewBoxCanvas<'_>) {
    c.polyline(
        &[
            (11.0, 3.0), (13.2, 8.8), (19.0, 11.0), (13.2, 13.2),
            (11.0, 19.0), (8.8, 13.2), (3.0, 11.0), (8.8, 8.8),
        ],
        true,
        false,
    );
    c.line(18.5, 16.0, 18.5, 21.0);
    c.line(16.0, 18.5, 21.0, 18.5);
}

fn draw_power(c: &ViewBoxCanvas<'_>) {
    c.line(12.0, 3.0, 12.0, 11.5);
    let mut arc = Vec::with_capacity(13);
    for step in 0..=12 {
        let deg = -50.0f32 + (step as f32) * (280.0 / 12.0);
        let rad = deg.to_radians();
        arc.push((12.0 + rad.cos() * 7.5, 13.0 + rad.sin() * 7.5));
    }
    c.polyline(&arc, false, false);
}

fn draw_lock(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(5.0, 10.5, 14.0, 10.5, 2.2);
    c.polyline(&[(8.0, 10.5), (8.0, 7.0), (9.5, 4.5), (14.5, 4.5), (16.0, 7.0), (16.0, 10.5)], false, false);
    c.fill_circle(12.0, 15.5, 1.4);
}

fn draw_moon(c: &ViewBoxCanvas<'_>) {
    c.polyline(
        &[
            (15.5, 4.0), (11.5, 5.2), (9.2, 8.8), (9.5, 13.5), (12.8, 16.8),
            (17.5, 17.5), (14.0, 20.0), (8.8, 19.8), (5.0, 16.0), (4.8, 10.2), (8.0, 5.5),
        ],
        true,
        false,
    );
}

fn draw_monitor(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(3.0, 4.0, 18.0, 12.5, 2.0);
    c.line(12.0, 16.5, 12.0, 20.0);
    c.line(8.0, 20.0, 16.0, 20.0);
}

fn draw_volume(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(3.5, 9.5), (7.5, 9.5), (12.5, 5.5), (12.5, 18.5), (7.5, 14.5), (3.5, 14.5)], true, false);
    c.polyline(&[(15.5, 9.0), (17.2, 12.0), (15.5, 15.0)], false, false);
    c.polyline(&[(18.5, 6.8), (20.8, 12.0), (18.5, 17.2)], false, false);
}

fn draw_wifi(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(3.5, 9.5), (8.0, 6.5), (12.0, 5.5), (16.0, 6.5), (20.5, 9.5)], false, false);
    c.polyline(&[(6.5, 13.2), (9.5, 11.2), (12.0, 10.6), (14.5, 11.2), (17.5, 13.2)], false, false);
    c.fill_circle(12.0, 17.8, 1.6);
}

fn draw_bluetooth(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(7.0, 7.5), (17.0, 16.5), (12.0, 20.5), (12.0, 3.5), (17.0, 7.5), (7.0, 16.5)], false, false);
}

fn draw_battery(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(2.5, 7.0, 16.5, 10.0, 2.0);
    c.fill_rr(19.5, 10.0, 2.2, 4.0, 0.8);
    c.fill_rr(5.2, 9.5, 9.0, 5.0, 1.0);
}

fn draw_palette(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.8, 8.5);
    for &(x, y) in &[(8.5, 9.5), (12.0, 7.5), (15.8, 9.5), (8.8, 14.2)] {
        c.fill_circle(x, y, 1.25);
    }
    c.stroke_ellipse(15.2, 14.8, 1.8, 1.8);
}

fn draw_shield(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(12.0, 3.0), (19.5, 6.0), (19.0, 13.2), (12.0, 21.0), (5.0, 13.2), (4.5, 6.0)], true, false);
    c.polyline(&[(8.8, 12.2), (11.2, 14.6), (15.8, 9.6)], false, false);
}

fn draw_refresh(c: &ViewBoxCanvas<'_>) {
    let mut arc = Vec::with_capacity(11);
    for step in 0..=10 {
        let deg = -35.0f32 + (step as f32) * (275.0 / 10.0);
        let rad = deg.to_radians();
        arc.push((12.0 + rad.cos() * 7.8, 12.0 + rad.sin() * 7.8));
    }
    c.polyline(&arc, false, false);
    c.polyline(&[(18.5, 4.0), (19.2, 8.5), (14.8, 8.2)], false, false);
}

fn draw_clock(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.6, 8.6);
    c.polyline(&[(12.0, 7.0), (12.0, 12.0), (16.0, 14.2)], false, false);
}

fn draw_image(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(3.0, 4.0, 18.0, 16.0, 2.2);
    c.fill_circle(8.2, 9.0, 1.6);
    c.polyline(&[(4.0, 17.5), (9.5, 12.5), (13.2, 15.8), (16.2, 12.8), (20.2, 17.5)], false, false);
}

fn draw_play(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.8, 8.8);
    c.polyline(&[(9.8, 8.2), (16.8, 12.0), (9.8, 15.8)], true, true);
}

fn draw_archive(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(3.0, 4.0, 18.0, 4.5, 1.2);
    c.stroke_rr(4.5, 8.5, 15.0, 11.5, 1.5);
    c.line(9.5, 13.0, 14.5, 13.0);
}

fn draw_user(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 8.0, 3.8, 3.8);
    c.polyline(&[(4.5, 20.0), (6.0, 16.2), (9.0, 14.5), (15.0, 14.5), (18.0, 16.2), (19.5, 20.0)], false, false);
}

fn draw_bolt(c: &ViewBoxCanvas<'_>) {
    c.polyline(&[(13.5, 2.5), (5.5, 13.2), (11.5, 13.2), (10.5, 21.5), (18.5, 10.8), (12.5, 10.8)], true, false);
}
