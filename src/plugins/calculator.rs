use crate::config::SearchBucket;
use crate::win_utils::clipboard_io::write_clipboard_text;

use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
};

/// Maximum recursion depth for parenthesized expressions and unary chains (spec Section 5).
const MAX_RECURSION_DEPTH: usize = 64;

/// Single-owner recursive-descent calculator plugin (root search only).
pub struct CalculatorPlugin;

impl CalculatorPlugin {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CalculatorPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for CalculatorPlugin {
    fn id(&self) -> &'static str {
        "calculator"
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        let raw = ctx.trimmed_query;
        if raw.is_empty() {
            return Vec::new();
        }

        // Allow optional leading `=` (e.g. from Quick-Dock Calculator button or spreadsheet style).
        let (explicit_eq, expr_str) = match raw.strip_prefix('=') {
            Some(rest) => (true, rest.trim()),
            None => (false, raw),
        };

        if expr_str.is_empty() {
            return Vec::new();
        }

        let Ok(tokens) = tokenize(expr_str) else {
            return Vec::new();
        };
        if tokens.is_empty() {
            return Vec::new();
        }

        // Avoid hijacking bare single numbers (like "2026" or "404") unless prefixed with `=`.
        if !explicit_eq && !has_computable_operation(&tokens) {
            return Vec::new();
        }

        let mut parser = Parser::new(&tokens);
        let Ok(value) = parser.parse_full() else {
            return Vec::new();
        };

        if !value.is_finite() {
            return Vec::new();
        }

        let formatted = format_number(value);
        vec![SearchResult {
            id: "calc:result".to_string(),
            title: formatted.clone(),
            subtitle: format!("= {expr_str}  •  Press Enter to copy result"),
            badge: "Calculator".to_string(),
            category: "Calculator".to_string(),
            bucket: SearchBucket::Other,
            kind: ResultKind::Calculator,
            icon: IconHint::Generic("calculator"),
            score: 10_000,
            pinned: false,
            ghost_completion: None,
            action: ResultAction::CopyText(formatted),
        }]
    }

    fn execute(&self, result: &SearchResult, _ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        if let ResultAction::CopyText(text) = &result.action {
            write_clipboard_text(text)?;
        }
        Ok(ExecOutcome::HideAndReset)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalcError {
    InvalidSyntax,
    DepthExceeded,
    DivisionByZero,
    DomainError,
}

fn has_computable_operation(tokens: &[Token]) -> bool {
    tokens.iter().any(|t| {
        matches!(
            t,
            Token::Plus
                | Token::Minus
                | Token::Star
                | Token::Slash
                | Token::Caret
                | Token::Ident(_)
        )
    })
}

/// Tokenizes arithmetic expressions supporting `+ - * / ^ ( )`, decimal/scientific numbers,
/// constants (`pi`, `e`, `tau`), and standard unary math functions (`sqrt`, `sin`, `cos`, etc.).
fn tokenize(input: &str) -> Result<Vec<Token>, CalcError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens = Vec::with_capacity(len / 2 + 2);

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Number literal (digits, optional decimal point, optional scientific notation e.g. 1e-3).
        if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            let mut saw_dot = false;
            while i < len {
                let c = bytes[i];
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == b'.' && !saw_dot {
                    saw_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                let exp_mark = i;
                i += 1;
                if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                let exp_digits_start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i == exp_digits_start {
                    i = exp_mark;
                }
            }
            let num: f64 = input[start..i]
                .parse()
                .map_err(|_| CalcError::InvalidSyntax)?;
            tokens.push(Token::Number(num));
            continue;
        }

        // Identifier: constant (`pi`, `e`, `tau`) or function name (`sqrt`, `sin`, `cos`, etc.).
        if b.is_ascii_alphabetic() {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = input[start..i].to_ascii_lowercase();
            match ident.as_str() {
                "pi" => tokens.push(Token::Number(std::f64::consts::PI)),
                "tau" => tokens.push(Token::Number(std::f64::consts::TAU)),
                "e" => tokens.push(Token::Number(std::f64::consts::E)),
                "sqrt" | "cbrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "ln"
                | "log" | "log10" | "log2" | "exp" | "abs" | "floor" | "ceil" | "round" => {
                    tokens.push(Token::Ident(ident));
                }
                _ => return Err(CalcError::InvalidSyntax),
            }
            continue;
        }

        let tok = match b {
            b'+' => Token::Plus,
            b'-' => Token::Minus,
            b'*' | b'x' | b'X' => Token::Star,
            b'/' => Token::Slash,
            b'^' => Token::Caret,
            b'(' => Token::LParen,
            b')' => Token::RParen,
            // Support Unicode multiplication/division symbols pasted from web/AI responses.
            0xC3 if i + 1 < len && bytes[i + 1] == 0x97 => {
                i += 1;
                Token::Star
            }
            0xC3 if i + 1 < len && bytes[i + 1] == 0xB7 => {
                i += 1;
                Token::Slash
            }
            0xE2 if i + 2 < len && bytes[i + 1] == 0x88 && bytes[i + 2] == 0x92 => {
                i += 2;
                Token::Minus
            }
            _ => return Err(CalcError::InvalidSyntax),
        };
        tokens.push(tok);
        i += 1;
    }

    Ok(tokens)
}

/// Recursive-descent arithmetic parser enforcing operator precedence and a 64-level depth cap:
/// `expr   -> term (('+' | '-') term)*`
/// `term   -> power (('*' | '/' | implicit_mul) power)*`
/// `power  -> unary ('^' power)?`   (right-associative)
/// `unary  -> ('+' | '-') unary | primary`
/// `primary -> NUMBER | IDENT '(' expr ')' | '(' expr ')'`
struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_full(&mut self) -> Result<f64, CalcError> {
        let val = self.parse_expr(0)?;
        if self.pos != self.tokens.len() {
            return Err(CalcError::InvalidSyntax);
        }
        Ok(val)
    }

    fn parse_expr(&mut self, depth: usize) -> Result<f64, CalcError> {
        if depth > MAX_RECURSION_DEPTH {
            return Err(CalcError::DepthExceeded);
        }
        let mut lhs = self.parse_term(depth + 1)?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.advance();
                    let rhs = self.parse_term(depth + 1)?;
                    lhs += rhs;
                }
                Token::Minus => {
                    self.advance();
                    let rhs = self.parse_term(depth + 1)?;
                    lhs -= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_term(&mut self, depth: usize) -> Result<f64, CalcError> {
        if depth > MAX_RECURSION_DEPTH {
            return Err(CalcError::DepthExceeded);
        }
        let mut lhs = self.parse_power(depth + 1)?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Star => {
                    self.advance();
                    let rhs = self.parse_power(depth + 1)?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.advance();
                    let rhs = self.parse_power(depth + 1)?;
                    if rhs.abs() < f64::EPSILON {
                        return Err(CalcError::DivisionByZero);
                    }
                    lhs /= rhs;
                }
                // Implicit multiplication: e.g. `2(3+4)` or `(1+2)(3+4)` or `2pi`.
                Token::LParen | Token::Ident(_) | Token::Number(_) => {
                    let rhs = self.parse_power(depth + 1)?;
                    lhs *= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_power(&mut self, depth: usize) -> Result<f64, CalcError> {
        if depth > MAX_RECURSION_DEPTH {
            return Err(CalcError::DepthExceeded);
        }
        let base = self.parse_unary(depth + 1)?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.advance();
            let exp = self.parse_power(depth + 1)?;
            let out = base.powf(exp);
            if !out.is_finite() {
                return Err(CalcError::DomainError);
            }
            return Ok(out);
        }
        Ok(base)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<f64, CalcError> {
        if depth > MAX_RECURSION_DEPTH {
            return Err(CalcError::DepthExceeded);
        }
        match self.peek() {
            Some(Token::Plus) => {
                self.advance();
                self.parse_unary(depth + 1)
            }
            Some(Token::Minus) => {
                self.advance();
                Ok(-self.parse_unary(depth + 1)?)
            }
            _ => self.parse_primary(depth + 1),
        }
    }

    fn parse_primary(&mut self, depth: usize) -> Result<f64, CalcError> {
        if depth > MAX_RECURSION_DEPTH {
            return Err(CalcError::DepthExceeded);
        }
        match self.advance() {
            Some(Token::Number(n)) => Ok(*n),
            Some(Token::LParen) => {
                let inner = self.parse_expr(depth + 1)?;
                if !matches!(self.advance(), Some(Token::RParen)) {
                    return Err(CalcError::InvalidSyntax);
                }
                Ok(inner)
            }
            Some(Token::Ident(func)) => {
                if !matches!(self.advance(), Some(Token::LParen)) {
                    return Err(CalcError::InvalidSyntax);
                }
                let arg = self.parse_expr(depth + 1)?;
                if !matches!(self.advance(), Some(Token::RParen)) {
                    return Err(CalcError::InvalidSyntax);
                }
                eval_builtin_func(func, arg)
            }
            _ => Err(CalcError::InvalidSyntax),
        }
    }
}

fn eval_builtin_func(name: &str, x: f64) -> Result<f64, CalcError> {
    let val = match name {
        "sqrt" => x.sqrt(),
        "cbrt" => x.cbrt(),
        "sin" => x.sin(),
        "cos" => x.cos(),
        "tan" => x.tan(),
        "asin" => x.asin(),
        "acos" => x.acos(),
        "atan" => x.atan(),
        "ln" => x.ln(),
        "log" | "log10" => x.log10(),
        "log2" => x.log2(),
        "exp" => x.exp(),
        "abs" => x.abs(),
        "floor" => x.floor(),
        "ceil" => x.ceil(),
        "round" => x.round(),
        _ => return Err(CalcError::InvalidSyntax),
    };
    if val.is_finite() {
        Ok(val)
    } else {
        Err(CalcError::DomainError)
    }
}

/// Formats floating-point results cleanly without IEEE-754 representation artifacts
/// (e.g. `0.1 + 0.2` -> `"0.3"`, `12.0` -> `"12"`).
pub fn format_number(val: f64) -> String {
    if val.abs() < 1e-13 {
        return "0".to_string();
    }

    let rounded_int = val.round();
    if val.abs() < 1e15 && (val - rounded_int).abs() < 1e-10 {
        return format!("{:.0}", rounded_int);
    }

    if val.abs() >= 1e13 || (val.abs() > 0.0 && val.abs() < 1e-7) {
        return format!("{val:.8e}");
    }

    // Round to 10 significant fractional digits to suppress `0.30000000000000004`.
    let formatted = format!("{val:.10}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}
