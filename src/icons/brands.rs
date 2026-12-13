use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};

use crate::ui::palette::layout::RectF;

use super::vectors::ViewBoxCanvas;

/// Canonical list of all 20 built-in Direct2D brand vector icons.
pub const BRAND_ICON_NAMES: &[&str] = &[
    "vscode",
    "chrome",
    "edge",
    "firefox",
    "brave",
    "github",
    "discord",
    "spotify",
    "youtube",
    "steam",
    "notion",
    "obsidian",
    "telegram",
    "whatsapp",
    "vlc",
    "powershell",
    "windows_terminal",
    "explorer",
    "google",
    "reddit",
];

/// Infers a built-in brand icon from an application's display name and AUMID/executable path.
pub fn detect_brand_for_app(name: &str, aumid_or_path: &str) -> Option<&'static str> {
    let n = name.trim().to_ascii_lowercase();
    let p = aumid_or_path.trim().to_ascii_lowercase();
    let hay = |needle: &str| n.contains(needle) || p.contains(needle);

    if hay("visual studio code") || hay("vscode") || p.ends_with("\\code.exe") {
        Some("vscode")
    } else if hay("google chrome") || p.ends_with("\\chrome.exe") {
        Some("chrome")
    } else if hay("microsoft edge") || hay("msedge") {
        Some("edge")
    } else if hay("firefox") {
        Some("firefox")
    } else if hay("brave") {
        Some("brave")
    } else if hay("github") {
        Some("github")
    } else if hay("discord") {
        Some("discord")
    } else if hay("spotify") {
        Some("spotify")
    } else if hay("youtube") {
        Some("youtube")
    } else if hay("steam") {
        Some("steam")
    } else if hay("notion") {
        Some("notion")
    } else if hay("obsidian") {
        Some("obsidian")
    } else if hay("telegram") {
        Some("telegram")
    } else if hay("whatsapp") {
        Some("whatsapp")
    } else if hay("vlc") {
        Some("vlc")
    } else if hay("powershell") || hay("pwsh") {
        Some("powershell")
    } else if hay("windows terminal") || p.ends_with("\\wt.exe") {
        Some("windows_terminal")
    } else if n == "file explorer" || p.ends_with("\\explorer.exe") {
        Some("explorer")
    } else if hay("reddit") {
        Some("reddit")
    } else if hay("google") {
        Some("google")
    } else {
        None
    }
}

/// Infers a built-in brand icon from a URL, domain host, or bang trigger.
pub fn detect_brand_for_url(url_or_trigger: &str) -> Option<&'static str> {
    let s = url_or_trigger.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    match s.as_str() {
        "g" | "google" => return Some("google"),
        "yt" | "youtube" => return Some("youtube"),
        "gh" | "github" => return Some("github"),
        "r" | "reddit" => return Some("reddit"),
        "sp" | "spotify" => return Some("spotify"),
        "dc" | "discord" => return Some("discord"),
        "tg" | "telegram" => return Some("telegram"),
        "wa" | "whatsapp" => return Some("whatsapp"),
        _ => {}
    }

    if s.contains("github.com") {
        Some("github")
    } else if s.contains("youtube.com") || s.contains("youtu.be") {
        Some("youtube")
    } else if s.contains("google.com") || s.contains("google.co.") {
        Some("google")
    } else if s.contains("reddit.com") || s.contains("redd.it") {
        Some("reddit")
    } else if s.contains("discord.com") || s.contains("discord.gg") {
        Some("discord")
    } else if s.contains("spotify.com") {
        Some("spotify")
    } else if s.contains("steampowered.com") || s.contains("steamcommunity.com") {
        Some("steam")
    } else if s.contains("notion.so") || s.contains("notion.site") {
        Some("notion")
    } else if s.contains("obsidian.md") {
        Some("obsidian")
    } else if s.contains("t.me") || s.contains("telegram.org") {
        Some("telegram")
    } else if s.contains("whatsapp.com") || s.contains("wa.me") {
        Some("whatsapp")
    } else if s.contains("brave.com") {
        Some("brave")
    } else {
        None
    }
}

/// Draws a built-in brand vector icon into `rect`. Returns `false` if `name` is unrecognized.
pub fn draw_brand_icon(
    rt: &ID2D1DCRenderTarget,
    factory: &ID2D1Factory,
    brush: &ID2D1SolidColorBrush,
    name: &str,
    rect: RectF,
) -> bool {
    let c = ViewBoxCanvas::new(rt, factory, brush, rect);
    match name.trim().to_ascii_lowercase().as_str() {
        "vscode" => draw_vscode(&c),
        "chrome" => draw_chrome(&c),
        "edge" => draw_edge(&c),
        "firefox" => draw_firefox(&c),
        "brave" => draw_brave(&c),
        "github" => draw_github(&c),
        "discord" => draw_discord(&c),
        "spotify" => draw_spotify(&c),
        "youtube" => draw_youtube(&c),
        "steam" => draw_steam(&c),
        "notion" => draw_notion(&c),
        "obsidian" => draw_obsidian(&c),
        "telegram" => draw_telegram(&c),
        "whatsapp" => draw_whatsapp(&c),
        "vlc" => draw_vlc(&c),
        "powershell" => draw_powershell(&c),
        "windows_terminal" => draw_windows_terminal(&c),
        "explorer" => draw_explorer(&c),
        "google" => draw_google(&c),
        "reddit" => draw_reddit(&c),
        _ => return false,
    }
    true
}

// --- 20 Brand Vector Implementations (24x24 viewBox) ---

fn draw_vscode(c: &ViewBoxCanvas<'_>) {
    // Ribbon X-fold + right spine bar
    c.polyline(&[(4.0, 8.0), (16.5, 19.5), (20.0, 17.5), (20.0, 6.5), (16.5, 4.5), (4.0, 16.0)], false, false);
    c.line(4.0, 8.0, 4.0, 16.0);
    c.line(16.5, 4.5, 16.5, 19.5);
}

fn draw_chrome(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.8, 8.8);
    c.stroke_ellipse(12.0, 12.0, 3.5, 3.5);
    c.line(12.0, 8.5, 19.8, 8.5);
    c.line(9.0, 13.8, 5.2, 7.2);
    c.line(15.0, 13.8, 11.2, 20.6);
}

fn draw_edge(c: &ViewBoxCanvas<'_>) {
    // Stylized wave-e crest
    c.stroke_ellipse(12.0, 12.0, 8.6, 8.6);
    c.polyline(
        &[(5.5, 12.5), (10.0, 9.5), (16.5, 9.5), (18.5, 12.0), (16.0, 14.5), (10.5, 14.5), (12.0, 18.2), (17.5, 18.0)],
        false,
        false,
    );
}

fn draw_firefox(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.2, 12.8, 8.2, 8.2);
    c.stroke_ellipse(12.5, 12.8, 3.6, 3.6);
    // Fox ear / flame crest at top-left
    c.polyline(&[(6.5, 7.5), (8.2, 3.2), (11.5, 6.2), (15.5, 5.5), (18.2, 8.8)], false, false);
}

fn draw_brave(c: &ViewBoxCanvas<'_>) {
    // Geometric lion shield crest
    c.polyline(
        &[(12.0, 3.0), (19.0, 6.2), (17.5, 15.8), (12.0, 21.0), (6.5, 15.8), (5.0, 6.2)],
        true,
        false,
    );
    c.polyline(&[(8.5, 9.5), (12.0, 11.5), (15.5, 9.5)], false, false);
    c.polyline(&[(9.5, 14.2), (12.0, 16.5), (14.5, 14.2)], false, false);
}

fn draw_github(c: &ViewBoxCanvas<'_>) {
    // Octocat silhouette outline
    c.polyline(
        &[
            (9.0, 19.5), (9.0, 16.5), (6.2, 15.5), (5.0, 12.5), (5.5, 8.8), (6.8, 5.0),
            (9.5, 6.8), (14.5, 6.8), (17.2, 5.0), (18.5, 8.8), (19.0, 12.5), (17.8, 15.5),
            (15.0, 16.5), (15.0, 19.5),
        ],
        false,
        false,
    );
    c.polyline(&[(4.5, 17.0), (6.5, 17.5), (7.8, 19.0), (9.0, 18.8)], false, false);
}

fn draw_discord(c: &ViewBoxCanvas<'_>) {
    // Controller/mascot visor contour + eyes
    c.polyline(
        &[
            (6.5, 6.0), (9.5, 5.2), (10.2, 6.5), (13.8, 6.5), (14.5, 5.2), (17.5, 6.0),
            (20.2, 14.8), (17.2, 18.2), (14.8, 17.2), (14.0, 16.0), (10.0, 16.0),
            (9.2, 17.2), (6.8, 18.2), (3.8, 14.8),
        ],
        true,
        false,
    );
    c.fill_circle(9.2, 12.0, 1.45);
    c.fill_circle(14.8, 12.0, 1.45);
}

fn draw_spotify(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.8, 8.8);
    c.polyline(&[(6.8, 9.5), (10.5, 8.6), (14.5, 9.0), (17.5, 10.4)], false, false);
    c.polyline(&[(7.6, 12.6), (11.0, 12.0), (14.2, 12.4), (16.6, 13.5)], false, false);
    c.polyline(&[(8.5, 15.6), (11.5, 15.2), (14.2, 15.6), (15.8, 16.4)], false, false);
}

fn draw_youtube(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(2.5, 5.2, 19.0, 13.6, 3.8);
    c.polyline(&[(10.0, 8.8), (16.0, 12.0), (10.0, 15.2)], true, true);
}

fn draw_steam(c: &ViewBoxCanvas<'_>) {
    c.stroke_ellipse(12.0, 12.0, 8.8, 8.8);
    c.stroke_ellipse(15.2, 9.2, 2.8, 2.8);
    c.stroke_ellipse(9.2, 15.5, 2.2, 2.2);
    c.line(13.2, 11.2, 10.8, 13.8);
    c.line(3.6, 13.4, 7.2, 15.0);
}

fn draw_notion(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(3.5, 3.5, 17.0, 17.0, 2.5);
    c.polyline(&[(8.0, 16.8), (8.0, 7.2), (16.0, 16.8), (16.0, 7.2)], false, false);
}

fn draw_obsidian(c: &ViewBoxCanvas<'_>) {
    // Faceted crystal polygon
    c.polyline(
        &[(12.5, 2.5), (18.5, 8.0), (16.8, 19.5), (11.0, 21.5), (5.5, 15.5), (7.5, 7.0)],
        true,
        false,
    );
    c.polyline(&[(12.5, 2.5), (11.2, 12.0), (16.8, 19.5)], false, false);
    c.line(11.2, 12.0, 5.5, 15.5);
    c.line(11.2, 12.0, 18.5, 8.0);
}

fn draw_telegram(c: &ViewBoxCanvas<'_>) {
    // Paper plane
    c.polyline(&[(3.0, 11.8), (20.8, 4.5), (17.5, 19.8), (11.8, 15.0)], true, false);
    c.line(20.8, 4.5, 9.6, 13.6);
    c.line(9.6, 13.6, 11.8, 15.0);
}

fn draw_whatsapp(c: &ViewBoxCanvas<'_>) {
    // Speech bubble circle + tail + handset curve
    c.stroke_ellipse(12.2, 11.5, 8.2, 8.2);
    c.polyline(&[(5.5, 16.5), (4.0, 20.5), (8.2, 19.0)], false, false);
    c.polyline(&[(8.8, 8.5), (10.2, 11.5), (12.8, 13.8), (15.5, 14.5)], false, false);
}

fn draw_vlc(c: &ViewBoxCanvas<'_>) {
    // Traffic cone + base + horizontal stripes
    c.polyline(&[(10.2, 3.5), (13.8, 3.5), (17.5, 17.5), (6.5, 17.5)], true, false);
    c.stroke_rr(3.5, 17.5, 17.0, 3.2, 1.2);
    c.line(8.8, 9.0, 15.2, 9.0);
    c.line(7.6, 13.5, 16.4, 13.5);
}

fn draw_powershell(c: &ViewBoxCanvas<'_>) {
    // Slanted parallelogram shell frame + `>_` prompt
    c.polyline(&[(4.5, 4.5), (21.5, 4.5), (19.5, 19.5), (2.5, 19.5)], true, false);
    c.polyline(&[(7.5, 8.8), (11.5, 12.0), (7.0, 15.2)], false, false);
    c.line(12.2, 15.5, 16.8, 15.5);
}

fn draw_windows_terminal(c: &ViewBoxCanvas<'_>) {
    c.stroke_rr(2.5, 3.8, 19.0, 16.4, 2.2);
    c.line(2.5, 8.0, 21.5, 8.0);
    c.fill_circle(5.5, 5.9, 0.9);
    c.fill_circle(8.8, 5.9, 0.9);
    c.polyline(&[(6.5, 11.2), (9.8, 13.8), (6.5, 16.4)], false, false);
    c.line(11.8, 16.4, 17.2, 16.4);
}

fn draw_explorer(c: &ViewBoxCanvas<'_>) {
    c.polyline(
        &[(2.8, 6.2), (9.2, 6.2), (11.2, 8.6), (21.2, 8.6), (21.2, 18.8), (2.8, 18.8)],
        true,
        false,
    );
    c.stroke_rr(8.2, 13.8, 7.6, 5.0, 1.2);
}

fn draw_google(c: &ViewBoxCanvas<'_>) {
    // Geometric G arc + crossbar
    let mut arc = Vec::with_capacity(14);
    for step in 0..=13 {
        let deg = 35.0f32 + (step as f32) * (290.0 / 13.0);
        let rad = deg.to_radians();
        arc.push((12.0 + rad.cos() * 8.2, 12.0 + rad.sin() * 8.2));
    }
    c.polyline(&arc, false, false);
    c.line(12.0, 12.2, 20.2, 12.2);
}

fn draw_reddit(c: &ViewBoxCanvas<'_>) {
    // Snoo head + ears + antenna + eyes
    c.stroke_ellipse(12.0, 14.2, 7.4, 5.4);
    c.stroke_ellipse(4.8, 12.8, 1.5, 1.5);
    c.stroke_ellipse(19.2, 12.8, 1.5, 1.5);
    c.polyline(&[(12.0, 8.8), (13.6, 4.5), (17.2, 5.5)], false, false);
    c.fill_circle(18.0, 5.8, 1.2);
    c.fill_circle(9.2, 13.6, 1.2);
    c.fill_circle(14.8, 13.6, 1.2);
    c.polyline(&[(9.2, 16.8), (12.0, 17.8), (14.8, 16.8)], false, false);
}
