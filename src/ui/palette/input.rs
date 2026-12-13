use std::path::PathBuf;

use crate::config::BangEntry;

/// Hard character limit for the multi-line palette editor.
pub const MAX_INPUT_CHARS: usize = 4_096;
/// Maximum simultaneous image attachments allowed in `?` AI mode.
pub const MAX_ATTACHED_IMAGES: usize = 5;

/// Active mode chip displayed at the leading edge of the search input bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeChip {
    Apps,
    Files,
    Settings,
    Power,
    Commands,
    Ask,
    Clipboard,
    Rename { target: PathBuf },
    Bang { trigger: String, name: String },
}

impl ModeChip {
    pub fn display_label(&self) -> String {
        match self {
            Self::Apps => "Apps".to_string(),
            Self::Files => "Files".to_string(),
            Self::Settings => "Settings".to_string(),
            Self::Power => "Power Plan".to_string(),
            Self::Commands => "Commands".to_string(),
            Self::Ask => "Ask".to_string(),
            Self::Clipboard => "Clipboard".to_string(),
            Self::Rename { .. } => "Rename".to_string(),
            Self::Bang { name, .. } => name.clone(),
        }
    }

    pub fn canonical_trigger(&self) -> &str {
        match self {
            Self::Apps => "app",
            Self::Files => "f",
            Self::Settings => "set",
            Self::Power => "pwr",
            Self::Commands => "cmd",
            Self::Ask => "?",
            Self::Clipboard => "cb",
            Self::Rename { .. } => "rename",
            Self::Bang { trigger, .. } => trigger.as_str(),
        }
    }

    pub fn is_no_focus_cb(&self) -> bool { matches!(self, Self::Clipboard) }
    pub fn is_ai(&self) -> bool { matches!(self, Self::Ask) }
    pub fn is_rename(&self) -> bool { matches!(self, Self::Rename { .. }) }

    /// Resolves a `<trigger>` token typed before Space into a Mode Chip.
    pub fn from_trigger(token: &str, bangs: &[BangEntry]) -> Option<Self> {
        let lower = token.trim().to_ascii_lowercase();
        match lower.as_str() {
            "" => None,
            "app" | "a" => Some(Self::Apps),
            "f" | "file" => Some(Self::Files),
            "set" | "settings" => Some(Self::Settings),
            "pwr" | "power" => Some(Self::Power),
            "cmd" | "sys" => Some(Self::Commands),
            "?" | "ask" | "ai" => Some(Self::Ask),
            "cb" | "clip" | "clipboard" => Some(Self::Clipboard),
            _ => bangs
                .iter()
                .find(|b| b.trigger.eq_ignore_ascii_case(&lower))
                .map(|b| Self::Bang { trigger: b.trigger.clone(), name: b.name.clone() }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackspaceOutcome {
    None,
    TextChanged,
    ClearedQuote,
    RemovedImage,
    ClearedChip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscLayerOutcome {
    ClearedSelection,
    ClearedQuote,
    ClearedImages,
    CancelledRename,
    HidePalette,
}

/// Complete text, selection, mode chip, quote, image, and ghost-text state for the palette input.
#[derive(Debug, Clone, Default)]
pub struct InputState {
    pub text: String,
    /// Caret byte offset into `text` (always on a valid UTF-8 char boundary).
    pub caret: usize,
    /// Selection anchor byte offset (`anchor == caret` means no selection).
    pub anchor: usize,
    pub active_chip: Option<ModeChip>,
    pub quoted_reply: Option<String>,
    pub attached_images: Vec<PathBuf>,
    pub ghost_suffix: String,
}

impl InputState {
    pub fn new() -> Self { Self::default() }
    pub fn is_empty(&self) -> bool { self.text.is_empty() }
    pub fn char_count(&self) -> usize { self.text.chars().count() }
    pub fn has_selection(&self) -> bool { self.caret != self.anchor }
    pub fn clear_selection(&mut self) { self.anchor = self.caret; }
    pub fn select_all(&mut self) { self.anchor = 0; self.caret = self.text.len(); }
    pub fn caret_is_at_end(&self) -> bool { self.caret == self.text.len() && !self.has_selection() }
    pub fn caret_utf16_offset(&self) -> usize { utf8_to_utf16_offset(&self.text, self.caret) }

    pub fn selection_range(&self) -> (usize, usize) {
        if self.caret <= self.anchor { (self.caret, self.anchor) } else { (self.anchor, self.caret) }
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (s, e) = self.selection_range();
        (s < e).then(|| &self.text[s..e])
    }

    pub fn set_text(&mut self, value: &str) {
        self.text = value.chars().take(MAX_INPUT_CHARS).collect();
        self.caret = self.text.len();
        self.anchor = self.caret;
        self.ghost_suffix.clear();
    }

    pub fn clear_text_only(&mut self) {
        self.text.clear();
        self.caret = 0;
        self.anchor = 0;
        self.ghost_suffix.clear();
    }

    pub fn reset_all(&mut self) {
        self.clear_text_only();
        self.active_chip = None;
        self.quoted_reply = None;
        self.attached_images.clear();
    }

    pub fn attach_image(&mut self, path: PathBuf) -> bool {
        if self.attached_images.len() >= MAX_ATTACHED_IMAGES
            || self.attached_images.iter().any(|p| p == &path)
        {
            return false;
        }
        self.attached_images.push(path);
        true
    }

    pub fn insert_char(&mut self, ch: char, allow_newline: bool) -> bool {
        if ch == '\r' || (ch == '\n' && !allow_newline) || (ch.is_control() && ch != '\n') {
            return false;
        }
        let mut buf = [0u8; 4];
        self.insert_str(ch.encode_utf8(&mut buf), allow_newline)
    }

    pub fn insert_str(&mut self, raw: &str, allow_newline: bool) -> bool {
        let normalized = normalize_inserted_text(raw, allow_newline);
        if normalized.is_empty() {
            return false;
        }
        self.delete_selection_inner();
        let remaining = MAX_INPUT_CHARS.saturating_sub(self.char_count());
        let to_insert: String = normalized.chars().take(remaining).collect();
        if to_insert.is_empty() {
            return false;
        }
        self.text.insert_str(self.caret, &to_insert);
        self.caret += to_insert.len();
        self.anchor = self.caret;
        self.ghost_suffix.clear();
        true
    }

    /// Activates a Mode Chip when Space is pressed right after a valid trigger token.
    pub fn try_activate_chip_on_space(&mut self, bangs: &[BangEntry]) -> Option<ModeChip> {
        if self.active_chip.is_some()
            || self.has_selection()
            || self.caret != self.text.len()
            || self.text.contains(char::is_whitespace)
        {
            return None;
        }
        let chip = ModeChip::from_trigger(&self.text, bangs)?;
        self.clear_text_only();
        self.active_chip = Some(chip.clone());
        Some(chip)
    }

    /// Deletes selection or previous char, or on empty input peels chrome layers in exact order:
    /// Quoted Reply bar -> last attached image -> active Mode Chip.
    pub fn backspace(&mut self) -> BackspaceOutcome {
        if self.has_selection() {
            self.delete_selection_inner();
            self.ghost_suffix.clear();
            return BackspaceOutcome::TextChanged;
        }
        if self.caret > 0 {
            let prev = prev_char_boundary(&self.text, self.caret);
            self.text.drain(prev..self.caret);
            self.caret = prev;
            self.anchor = prev;
            self.ghost_suffix.clear();
            return BackspaceOutcome::TextChanged;
        }
        if !self.text.is_empty() {
            return BackspaceOutcome::None;
        }
        if self.quoted_reply.take().is_some() {
            return BackspaceOutcome::ClearedQuote;
        }
        if self.attached_images.pop().is_some() {
            return BackspaceOutcome::RemovedImage;
        }
        if self.active_chip.take().is_some() {
            return BackspaceOutcome::ClearedChip;
        }
        BackspaceOutcome::None
    }

    pub fn delete_forward(&mut self) -> bool {
        if self.has_selection() {
            self.delete_selection_inner();
            self.ghost_suffix.clear();
            return true;
        }
        if self.caret >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, self.caret);
        self.text.drain(self.caret..next);
        self.anchor = self.caret;
        self.ghost_suffix.clear();
        true
    }

    pub fn delete_word_backward(&mut self) -> bool {
        if self.has_selection() {
            self.delete_selection_inner();
            self.ghost_suffix.clear();
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        let target = prev_word_boundary(&self.text, self.caret);
        self.text.drain(target..self.caret);
        self.caret = target;
        self.anchor = target;
        self.ghost_suffix.clear();
        true
    }

    pub fn delete_word_forward(&mut self) -> bool {
        if self.has_selection() {
            self.delete_selection_inner();
            self.ghost_suffix.clear();
            return true;
        }
        if self.caret >= self.text.len() {
            return false;
        }
        let target = next_word_boundary(&self.text, self.caret);
        self.text.drain(self.caret..target);
        self.anchor = self.caret;
        self.ghost_suffix.clear();
        true
    }

    /// Peels input-level Escape layers in exact spec order before hiding the palette.
    pub fn peel_esc_layer(&mut self) -> EscLayerOutcome {
        if self.has_selection() {
            self.clear_selection();
            return EscLayerOutcome::ClearedSelection;
        }
        if self.quoted_reply.take().is_some() {
            return EscLayerOutcome::ClearedQuote;
        }
        if !self.attached_images.is_empty() {
            self.attached_images.clear();
            return EscLayerOutcome::ClearedImages;
        }
        if matches!(self.active_chip, Some(ModeChip::Rename { .. })) {
            self.active_chip = None;
            self.clear_text_only();
            return EscLayerOutcome::CancelledRename;
        }
        EscLayerOutcome::HidePalette
    }

    pub fn accept_ghost_completion(&mut self) -> bool {
        if self.ghost_suffix.is_empty() || !self.caret_is_at_end() {
            return false;
        }
        let suffix = std::mem::take(&mut self.ghost_suffix);
        self.insert_str(&suffix, false)
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            let (s, _) = self.selection_range();
            self.caret = s;
            self.anchor = s;
            return;
        }
        self.set_caret(prev_char_boundary(&self.text, self.caret), extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            let (_, e) = self.selection_range();
            self.caret = e;
            self.anchor = e;
            return;
        }
        self.set_caret(next_char_boundary(&self.text, self.caret), extend);
    }

    pub fn move_word_left(&mut self, extend: bool) {
        self.set_caret(prev_word_boundary(&self.text, self.caret), extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        self.set_caret(next_word_boundary(&self.text, self.caret), extend);
    }

    pub fn move_home(&mut self, extend: bool) { self.set_caret(0, extend); }
    pub fn move_end(&mut self, extend: bool) { self.set_caret(self.text.len(), extend); }

    pub fn set_caret_from_utf16(&mut self, utf16_offset: usize, extend: bool) {
        self.set_caret(utf16_to_utf8_offset(&self.text, utf16_offset), extend);
    }

    pub fn selection_utf16_range(&self) -> (usize, usize) {
        let (s, e) = self.selection_range();
        (utf8_to_utf16_offset(&self.text, s), utf8_to_utf16_offset(&self.text, e))
    }

    /// Returns `(utf16_start, utf16_len, is_whitespace)` for the single character immediately
    /// before the caret — the exact character `Backspace` will delete — for the `FocusChar` caret.
    pub fn focus_char_utf16(&self) -> Option<(u32, u32, bool)> {
        if self.has_selection() || self.caret == 0 {
            return None;
        }
        let prev = prev_char_boundary(&self.text, self.caret);
        let ch = self.text[prev..self.caret].chars().next()?;
        Some((
            utf8_to_utf16_offset(&self.text, prev) as u32,
            ch.len_utf16() as u32,
            ch.is_whitespace(),
        ))
    }

    fn set_caret(&mut self, pos: usize, extend: bool) {
        self.caret = pos.min(self.text.len());
        if !extend {
            self.anchor = self.caret;
        }
    }

    fn delete_selection_inner(&mut self) {
        let (s, e) = self.selection_range();
        if s < e {
            self.text.drain(s..e);
            self.caret = s;
            self.anchor = s;
        }
    }
}

pub fn utf8_to_utf16_offset(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx.min(s.len())].encode_utf16().count()
}

pub fn utf16_to_utf8_offset(s: &str, utf16_target: usize) -> usize {
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_pos >= utf16_target {
            return byte_idx;
        }
        u16_pos += ch.len_utf16();
    }
    s.len()
}

fn prev_char_boundary(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx.min(s.len())].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char_boundary(s: &str, byte_idx: usize) -> usize {
    if byte_idx >= s.len() {
        return s.len();
    }
    s[byte_idx..].chars().next().map_or(s.len(), |c| byte_idx + c.len_utf8())
}

fn is_word_char(c: char) -> bool { c.is_alphanumeric() || c == '_' }

fn prev_word_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    while idx > 0 {
        let prev = prev_char_boundary(s, idx);
        if !s[prev..idx].chars().next().is_some_and(char::is_whitespace) {
            break;
        }
        idx = prev;
    }
    if idx == 0 {
        return 0;
    }
    let target_word = s[prev_char_boundary(s, idx)..idx].chars().next().is_some_and(is_word_char);
    while idx > 0 {
        let prev = prev_char_boundary(s, idx);
        let ch = s[prev..idx].chars().next().unwrap_or(' ');
        if ch.is_whitespace() || is_word_char(ch) != target_word {
            break;
        }
        idx = prev;
    }
    idx
}

fn next_word_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    let Some(first) = s[idx..].chars().next() else {
        return s.len();
    };
    if !first.is_whitespace() {
        let target_word = is_word_char(first);
        while let Some(ch) = s[idx..].chars().next() {
            if ch.is_whitespace() || is_word_char(ch) != target_word {
                break;
            }
            idx += ch.len_utf8();
        }
    }
    while let Some(ch) = s[idx..].chars().next() {
        if !ch.is_whitespace() {
            break;
        }
        idx += ch.len_utf8();
    }
    idx
}

fn normalize_inserted_text(raw: &str, allow_newline: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(if allow_newline { '\n' } else { ' ' });
            }
            '\n' => out.push(if allow_newline { '\n' } else { ' ' }),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}
