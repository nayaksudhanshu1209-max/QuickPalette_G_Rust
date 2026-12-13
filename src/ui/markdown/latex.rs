/// A segment produced by splitting inline prose around `$ ... $` and `\( ... \)` math spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MathSegment {
    Text(String),
    InlineMath(String),
    DisplayMath(String),
}

/// Checks whether a single trimmed line is a self-contained display math block (`$$...$$` or `\[...\]`).
pub fn parse_single_line_display_math(line: &str) -> Option<String> {
    let t = line.trim();
    if let Some(inner) = t.strip_prefix("$$").and_then(|s| s.strip_suffix("$$"))
        && !inner.trim().is_empty()
    {
        return Some(render_latex_to_unicode(inner));
    }
    if let Some(inner) = t.strip_prefix("\\[").and_then(|s| s.strip_suffix("\\]"))
        && !inner.trim().is_empty()
    {
        return Some(render_latex_to_unicode(inner));
    }
    None
}

/// Splits an inline markdown line into plain text and Unicode-rendered math segments.
///
/// Preserves inline backtick spans verbatim and applies Pandoc's whitespace heuristic so
/// currency expressions like `$50` or `$10 and $20` are never misparsed as LaTeX.
pub fn split_math_segments(input: &str) -> Vec<MathSegment> {
    let mut out: Vec<MathSegment> = Vec::new();
    let mut text_buf = String::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        // 1. Skip inline code spans (`...` or ``...``) verbatim so `$VAR` inside code stays intact.
        if bytes[i] == b'`' {
            let tick_start = i;
            while i < len && bytes[i] == b'`' {
                i += 1;
            }
            let tick_count = i - tick_start;
            if let Some(close_rel) = find_closing_backticks(&input[i..], tick_count) {
                let end = i + close_rel + tick_count;
                text_buf.push_str(&input[tick_start..end]);
                i = end;
            } else {
                text_buf.push_str(&input[tick_start..i]);
            }
            continue;
        }

        // 2. Escaped dollar sign `\$` -> literal `$`.
        if bytes[i] == b'\\' && i + 1 < len && bytes[i + 1] == b'$' {
            text_buf.push('$');
            i += 2;
            continue;
        }

        // 3. Inline `\( ... \)` or display `\[ ... \]` delimiters.
        if bytes[i] == b'\\' && i + 1 < len && (bytes[i + 1] == b'(' || bytes[i + 1] == b'[') {
            let is_display = bytes[i + 1] == b'[';
            let close_pat = if is_display { "\\]" } else { "\\)" };
            if let Some(rel_end) = input[i + 2..].find(close_pat) {
                flush_text(&mut out, &mut text_buf);
                let raw_math = &input[i + 2..i + 2 + rel_end];
                let rendered = render_latex_to_unicode(raw_math);
                out.push(if is_display {
                    MathSegment::DisplayMath(rendered)
                } else {
                    MathSegment::InlineMath(rendered)
                });
                i = i + 2 + rel_end + 2;
                continue;
            }
        }

        // 4. Inline `$$ ... $$` embedded inside a line.
        if bytes[i] == b'$' && i + 1 < len && bytes[i + 1] == b'$' {
            if let Some(rel_end) = input[i + 2..].find("$$") {
                flush_text(&mut out, &mut text_buf);
                let raw_math = &input[i + 2..i + 2 + rel_end];
                out.push(MathSegment::DisplayMath(render_latex_to_unicode(raw_math)));
                i = i + 2 + rel_end + 2;
                continue;
            }
        }

        // 5. Currency-safe single-dollar `$ ... $` inline math.
        if bytes[i] == b'$'
            && i + 1 < len
            && !bytes[i + 1].is_ascii_whitespace()
            && let Some(rel_end) = find_closing_inline_dollar(&input[i + 1..])
        {
            let inner = &input[i + 1..i + 1 + rel_end];
            if !is_pure_currency_number(inner) {
                flush_text(&mut out, &mut text_buf);
                out.push(MathSegment::InlineMath(render_latex_to_unicode(inner)));
                i = i + 1 + rel_end + 1;
                continue;
            }
        }

        // Advance one UTF-8 scalar cleanly.
        let ch = input[i..].chars().next().unwrap_or('\0');
        text_buf.push(ch);
        i += ch.len_utf8();
    }

    flush_text(&mut out, &mut text_buf);
    out
}

/// Converts a raw LaTeX math string into clean, readable Unicode typography.
pub fn render_latex_to_unicode(tex: &str) -> String {
    let mut parser = TexParser::new(tex.trim());
    let raw = parser.parse_sequence(None);
    normalize_math_spacing(&raw)
}

fn flush_text(out: &mut Vec<MathSegment>, buf: &mut String) {
    if !buf.is_empty() {
        out.push(MathSegment::Text(std::mem::take(buf)));
    }
}

fn find_closing_backticks(s: &str, count: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - start == count {
                return Some(start);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn find_closing_inline_dollar(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            return None;
        }
        if bytes[i] == b'$' {
            // Closing `$` cannot be preceded by whitespace or immediately followed by a digit.
            let prev_ws = i > 0 && bytes[i - 1].is_ascii_whitespace();
            let next_digit = i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
            if i > 0 && !prev_ws && !next_digit {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn is_pure_currency_number(inner: &str) -> bool {
    let t = inner.trim();
    !t.is_empty()
        && t.chars().next().is_some_and(|c| c.is_ascii_digit())
        && t.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | '.'))
}

struct TexParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> TexParser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_spaces(&mut self) {
        while let Some(c) = self.peek_char() {
            if c.is_ascii_whitespace() {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn parse_sequence(&mut self, stop_char: Option<char>) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek_char() {
            if stop_char == Some(ch) {
                self.next_char();
                break;
            }
            match ch {
                '{' => {
                    self.next_char();
                    out.push_str(&self.parse_sequence(Some('}')));
                }
                '^' => {
                    self.next_char();
                    let arg = self.parse_script_arg();
                    out.push_str(&format_superscript(&arg));
                }
                '_' => {
                    self.next_char();
                    let arg = self.parse_script_arg();
                    out.push_str(&format_subscript(&arg));
                }
                '\\' => {
                    self.next_char();
                    out.push_str(&self.parse_command());
                }
                '-' => {
                    self.next_char();
                    out.push('−');
                }
                '*' => {
                    self.next_char();
                    out.push('·');
                }
                '~' => {
                    self.next_char();
                    out.push(' ');
                }
                _ => {
                    self.next_char();
                    out.push(ch);
                }
            }
        }
        out
    }

    fn parse_braced_group(&mut self) -> String {
        self.skip_spaces();
        if self.peek_char() == Some('{') {
            self.next_char();
            self.parse_sequence(Some('}'))
        } else {
            self.parse_single_atom()
        }
    }

    fn parse_script_arg(&mut self) -> String {
        self.skip_spaces();
        if self.peek_char() == Some('{') {
            self.next_char();
            self.parse_sequence(Some('}'))
        } else {
            self.parse_single_atom()
        }
    }

    fn parse_single_atom(&mut self) -> String {
        match self.peek_char() {
            None => String::new(),
            Some('\\') => {
                self.next_char();
                self.parse_command()
            }
            Some(c) => {
                self.next_char();
                c.to_string()
            }
        }
    }

    fn parse_command(&mut self) -> String {
        let Some(first) = self.peek_char() else {
            return String::new();
        };
        if !first.is_ascii_alphabetic() {
            self.next_char();
            return match first {
                ',' | ';' | ':' | '!' | ' ' => " ".to_string(),
                '{' | '}' | '$' | '%' | '&' | '#' | '_' => first.to_string(),
                '\\' => "\n".to_string(),
                '|' => "‖".to_string(),
                _ => first.to_string(),
            };
        }

        let start = self.pos;
        while let Some(c) = self.peek_char() {
            if c.is_ascii_alphabetic() {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        let cmd = &self.src[start..self.pos];

        match cmd {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_braced_group();
                let den = self.parse_braced_group();
                format_fraction(&num, &den)
            }
            "binom" | "dbinom" | "tbinom" => {
                let n = self.parse_braced_group();
                let k = self.parse_braced_group();
                format!("({n} choose {k})")
            }
            "sqrt" => {
                self.skip_spaces();
                let degree = if self.peek_char() == Some('[') {
                    self.next_char();
                    Some(self.parse_sequence(Some(']')))
                } else {
                    None
                };
                let body = self.parse_braced_group();
                match degree {
                    Some(deg) => format!("{}√({body})", format_superscript(&deg)),
                    None => format!("√({body})"),
                }
            }
            "mathbb" => {
                let arg = self.parse_braced_group();
                arg.chars().map(map_blackboard_char).collect()
            }
            "mathcal" | "mathscr" => {
                let arg = self.parse_braced_group();
                arg.chars().map(map_calligraphic_char).collect()
            }
            "text" | "textrm" | "textup" | "mathrm" | "mathbf" | "textbf" | "mathit"
            | "textit" | "mathsf" | "mathtt" | "operatorname" => self.parse_braced_group(),
            "vec" => apply_combining_accent(&self.parse_braced_group(), '\u{20D7}'),
            "hat" | "widehat" => apply_combining_accent(&self.parse_braced_group(), '\u{0302}'),
            "bar" | "overline" => apply_combining_accent(&self.parse_braced_group(), '\u{0304}'),
            "tilde" | "widetilde" => apply_combining_accent(&self.parse_braced_group(), '\u{0303}'),
            "dot" => apply_combining_accent(&self.parse_braced_group(), '\u{0307}'),
            "ddot" => apply_combining_accent(&self.parse_braced_group(), '\u{0308}'),
            "left" | "right" | "bigl" | "bigr" | "Bigl" | "Bigr" | "displaystyle"
            | "textstyle" | "limits" | "nolimits" => {
                self.skip_spaces();
                if self.peek_char() == Some('.') {
                    self.next_char();
                }
                String::new()
            }
            _ => lookup_latex_symbol(cmd).unwrap_or_else(|| cmd.to_string()),
        }
    }
}

fn format_fraction(num: &str, den: &str) -> String {
    let n = num.trim();
    let d = den.trim();
    let is_simple = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, 'α'..='ω' | 'Α'..='Ω' | 'π' | 'θ'))
    };
    if is_simple(n) && is_simple(d) {
        format!("{n}/{d}")
    } else {
        format!("({n})/({d})")
    }
}

fn format_superscript(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut mapped = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match to_superscript_char(ch) {
            Some(sup) => mapped.push(sup),
            None => return format!("^({trimmed})"),
        }
    }
    mapped
}

fn format_subscript(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut mapped = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match to_subscript_char(ch) {
            Some(sub) => mapped.push(sub),
            None => return format!("_({trimmed})"),
        }
    }
    mapped
}

fn apply_combining_accent(base: &str, mark: char) -> String {
    let t = base.trim();
    if t.chars().count() == 1 {
        format!("{t}{mark}")
    } else {
        format!("({t}){mark}")
    }
}

fn to_superscript_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰', '1' => '¹', '2' => '²', '3' => '³', '4' => '⁴',
        '5' => '⁵', '6' => '⁶', '7' => '⁷', '8' => '⁸', '9' => '⁹',
        '+' => '⁺', '-' | '−' => '⁻', '=' => '⁼', '(' => '⁽', ')' => '⁾',
        'a' => 'ᵃ', 'b' => 'ᵇ', 'c' => 'ᶜ', 'd' => 'ᵈ', 'e' => 'ᵉ', 'f' => 'ᶠ',
        'g' => 'ᵍ', 'h' => 'ʰ', 'i' => 'ⁱ', 'j' => 'ʲ', 'k' => 'ᵏ', 'l' => 'ˡ',
        'm' => 'ᵐ', 'n' => 'ⁿ', 'o' => 'ᵒ', 'p' => 'ᵖ', 'r' => 'ʳ', 's' => 'ˢ',
        't' => 'ᵗ', 'u' => 'ᵘ', 'v' => 'ᵛ', 'w' => 'ʷ', 'x' => 'ˣ', 'y' => 'ʸ',
        'z' => 'ᶻ', 'T' => 'ᵀ',
        _ => return None,
    })
}

fn to_subscript_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀', '1' => '₁', '2' => '₂', '3' => '₃', '4' => '₄',
        '5' => '₅', '6' => '₆', '7' => '₇', '8' => '₈', '9' => '₉',
        '+' => '₊', '-' | '−' => '₋', '=' => '₌', '(' => '₍', ')' => '₎',
        'a' => 'ₐ', 'e' => 'ₑ', 'h' => 'ₕ', 'i' => 'ᵢ', 'j' => 'ⱼ', 'k' => 'ₖ',
        'l' => 'ₗ', 'm' => 'ₘ', 'n' => 'ₙ', 'o' => 'ₒ', 'p' => 'ₚ', 'r' => 'ᵣ',
        's' => 'ₛ', 't' => 'ₜ', 'u' => 'ᵤ', 'v' => 'ᵥ', 'x' => 'ₓ',
        _ => return None,
    })
}

fn map_blackboard_char(c: char) -> char {
    match c {
        'C' => 'ℂ', 'H' => 'ℍ', 'N' => 'ℕ', 'P' => 'ℙ',
        'Q' => 'ℚ', 'R' => 'ℝ', 'Z' => 'ℤ', 'E' => '𝔼',
        other => other,
    }
}

fn map_calligraphic_char(c: char) -> char {
    match c {
        'B' => 'ℬ', 'E' => 'ℰ', 'F' => 'ℱ', 'H' => 'ℋ', 'I' => 'ℐ',
        'L' => 'ℒ', 'M' => 'ℳ', 'O' => '𝒪', 'P' => '𝒫', 'R' => 'ℛ',
        other => other,
    }
}

fn lookup_latex_symbol(cmd: &str) -> Option<String> {
    let sym = match cmd {
        // Greek lowercase
        "alpha" => "α", "beta" => "β", "gamma" => "γ", "delta" => "δ",
        "epsilon" => "ϵ", "varepsilon" => "ε", "zeta" => "ζ", "eta" => "η",
        "theta" => "θ", "vartheta" => "ϑ", "iota" => "ι", "kappa" => "κ",
        "lambda" => "λ", "mu" => "μ", "nu" => "ν", "xi" => "ξ",
        "pi" => "π", "varpi" => "ϖ", "rho" => "ρ", "varrho" => "ϱ",
        "sigma" => "σ", "varsigma" => "ς", "tau" => "τ", "upsilon" => "υ",
        "phi" => "ϕ", "varphi" => "φ", "chi" => "χ", "psi" => "ψ", "omega" => "ω",
        // Greek uppercase
        "Gamma" => "Γ", "Delta" => "Δ", "Theta" => "Θ", "Lambda" => "Λ",
        "Xi" => "Ξ", "Pi" => "Π", "Sigma" => "Σ", "Upsilon" => "Υ",
        "Phi" => "Φ", "Psi" => "Ψ", "Omega" => "Ω",
        // Operators & relations
        "pm" => "±", "mp" => "∓", "times" => "×", "div" => "÷",
        "cdot" => "·", "ast" => "∗", "star" => "⋆", "circ" => "∘", "bullet" => "•",
        "oplus" => "⊕", "ominus" => "⊖", "otimes" => "⊗", "oslash" => "⊘",
        "le" | "leq" => "≤", "ge" | "geq" => "≥", "neq" | "ne" => "≠",
        "approx" => "≈", "equiv" => "≡", "sim" => "∼", "simeq" => "≃", "cong" => "≅",
        "propto" => "∝", "ll" => "≪", "gg" => "≫",
        // Set, logic & calculus
        "in" => "∈", "notin" => "∉", "ni" => "∋",
        "subset" => "⊂", "subseteq" => "⊆", "supset" => "⊃", "supseteq" => "⊇",
        "cup" => "∪", "cap" => "∩", "setminus" => "∖", "emptyset" | "varnothing" => "∅",
        "forall" => "∀", "exists" => "∃", "nexists" => "∄",
        "neg" | "lnot" => "¬", "land" | "wedge" => "∧", "lor" | "vee" => "∨",
        "sum" => "∑", "prod" => "∏", "coprod" => "∐",
        "int" => "∫", "iint" => "∬", "iiint" => "∭", "oint" => "∮",
        "partial" => "∂", "nabla" => "∇", "infty" => "∞",
        "perp" => "⊥", "parallel" => "∥", "angle" => "∠", "triangle" => "△",
        "degree" | "deg" => "°", "prime" => "′", "hbar" => "ℏ", "ell" => "ℓ",
        "Re" => "ℜ", "Im" => "ℑ", "aleph" => "ℵ",
        "cdots" => "⋯", "ldots" | "dots" => "…", "vdots" => "⋮", "ddots" => "⋱",
        // Arrows
        "to" | "rightarrow" => "→", "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔", "mapsto" => "↦",
        "Rightarrow" | "implies" => "⇒", "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔", "uparrow" => "↑", "downarrow" => "↓",
        // Standard named functions
        "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan"
        | "sinh" | "cosh" | "tanh" | "log" | "ln" | "exp" | "lim" | "limsup" | "liminf"
        | "max" | "min" | "sup" | "inf" | "arg" | "det" | "dim" | "gcd" | "lcm" | "mod" => cmd,
        "quad" => "  ", "qquad" => "    ",
        _ => return None,
    };
    Some(sym.to_string())
}

fn normalize_math_spacing(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for ch in s.trim().chars() {
        if ch == ' ' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out
}
