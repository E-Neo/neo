use crate::surface::NumSuffix;
use neo_common::error::{Error, Result, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tok {
    Ident(String),
    Numeral(u64, Option<NumSuffix>),
    Float(String),
    Str(Vec<u8>),
    Bytes(Vec<u8>),
    As,
    Enum,
    Struct,
    TypeAlias,
    Extern,
    Fn,
    If,
    Else,
    Is,
    And,
    Or,
    Bang,
    Impl,
    Trait,
    Let,
    Mod,
    Mut,
    Prop,
    Pub,
    Type,
    Use,
    EqEq,
    Arrow,
    FatArrow,
    Eq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Shl,
    Shr,
    Lt,
    Le,
    Gt,
    Ge,
    Ne,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Dot,
    Colon,
    ColonColon,
    Semicolon,
    Underscore,
    Hash,
    Newline,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub fn lex(src: &str) -> Result<Vec<Token>> {
    lex_in_file(src, 0)
}

/// Scan a decimal digit run that may contain underscores between digits.
fn scan_digit_run(chars: &[char], i: &mut usize, col: &mut usize, span: Span) -> Result<()> {
    if *i >= chars.len() || !chars[*i].is_ascii_digit() {
        return Err(Error::at(span, "invalid numeric literal"));
    }
    *i += 1;
    *col += 1;
    while *i < chars.len() {
        if chars[*i].is_ascii_digit() {
            *i += 1;
            *col += 1;
        } else if chars[*i] == '_' {
            if *i + 1 < chars.len() && chars[*i + 1].is_ascii_digit() {
                *i += 1;
                *col += 1;
            } else {
                return Err(Error::at(span, "invalid numeric literal"));
            }
        } else {
            break;
        }
    }
    Ok(())
}

pub fn lex_in_file(src: &str, file: u32) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut out = Vec::new();

    let advance = |i: &mut usize, line: &mut usize, col: &mut usize| {
        if chars[*i] == '\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
        *i += 1;
    };

    while i < chars.len() {
        let c = chars[i];
        let span = Span::in_file(file, line, col);

        if c == ' ' || c == '\t' || c == '\r' {
            advance(&mut i, &mut line, &mut col);
            continue;
        }

        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                advance(&mut i, &mut line, &mut col);
            }
            continue;
        }

        if c == '\n' {
            advance(&mut i, &mut line, &mut col);
            if paren_depth == 0 && bracket_depth == 0 {
                out.push(Token {
                    tok: Tok::Newline,
                    span,
                });
            }
            continue;
        }

        if c == '"' || (c == 'b' && i + 1 < chars.len() && chars[i + 1] == '"') {
            let kind = if c == 'b' {
                advance(&mut i, &mut line, &mut col);
                QuoteKind::Bytes
            } else {
                QuoteKind::Str
            };
            advance(&mut i, &mut line, &mut col);
            let bytes = lex_quoted(&chars, &mut i, &mut line, &mut col, span, kind, file)?;
            let tok = match kind {
                QuoteKind::Str => Tok::Str(bytes),
                QuoteKind::Bytes => Tok::Bytes(bytes),
            };
            out.push(Token { tok, span });
            continue;
        }

        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '\'')
            {
                advance(&mut i, &mut line, &mut col);
            }
            let text: String = chars[start..i].iter().collect();
            let tok = match text.as_str() {
                "_" => Tok::Underscore,
                "as" => Tok::As,
                "enum" => Tok::Enum,
                "struct" => Tok::Struct,
                "type" => Tok::TypeAlias,
                "extern" => Tok::Extern,
                "fn" => Tok::Fn,
                "impl" => Tok::Impl,
                "trait" => Tok::Trait,
                "if" => Tok::If,
                "else" => Tok::Else,
                "is" => Tok::Is,
                "and" => Tok::And,
                "or" => Tok::Or,
                "let" => Tok::Let,
                "mod" => Tok::Mod,
                "mut" => Tok::Mut,
                "pub" => Tok::Pub,
                "use" => Tok::Use,
                "Type" => Tok::Type,
                "Prop" => Tok::Prop,
                _ => Tok::Ident(text),
            };
            out.push(Token { tok, span });
            continue;
        }

        if c.is_ascii_digit() {
            let start = i;
            scan_digit_run(&chars, &mut i, &mut col, span)?;
            let mut is_float = false;
            if i < chars.len() && chars[i] == '.' {
                let next = chars.get(i + 1).copied();
                let dot_ok = match next {
                    None => true,
                    Some('.') | Some('_') => false,
                    Some(n) if n.is_ascii_alphabetic() || n == '_' || n == '\'' => false,
                    Some(_) => true,
                };
                if dot_ok {
                    advance(&mut i, &mut line, &mut col);
                    is_float = true;
                    if i < chars.len() && chars[i].is_ascii_digit() {
                        scan_digit_run(&chars, &mut i, &mut col, span)?;
                    } else if i < chars.len() && chars[i] == '_' {
                        return Err(Error::at(span, "invalid numeric literal"));
                    }
                }
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                advance(&mut i, &mut line, &mut col);
                if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                    advance(&mut i, &mut line, &mut col);
                }
                if i >= chars.len() || !chars[i].is_ascii_digit() {
                    return Err(Error::at(span, "invalid numeric exponent"));
                }
                scan_digit_run(&chars, &mut i, &mut col, span)?;
                is_float = true;
            }
            let boundary = |end: usize| {
                end == chars.len()
                    || !(chars[end].is_ascii_alphanumeric()
                        || chars[end] == '_'
                        || chars[end] == '\'')
            };
            let suffix = |word: [char; 3]| -> bool {
                let end = i + 3;
                end <= chars.len() && chars[i..end] == word && boundary(end)
            };
            if suffix(['u', '3', '2']) {
                if is_float {
                    return Err(Error::at(span, "integer suffix on a float literal"));
                }
                let text: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                let n = text
                    .parse::<u32>()
                    .map_err(|_| Error::at(span, "u32 literal is too large"))?;
                for _ in 0..3 {
                    advance(&mut i, &mut line, &mut col);
                }
                out.push(Token {
                    tok: Tok::Numeral(n as u64, Some(NumSuffix::U32)),
                    span,
                });
                continue;
            }
            if suffix(['f', '3', '2']) || suffix(['f', '6', '4']) {
                for _ in 0..3 {
                    advance(&mut i, &mut line, &mut col);
                }
                let text: String = chars[start..i].iter().collect();
                out.push(Token {
                    tok: Tok::Float(text),
                    span,
                });
                continue;
            }
            if is_float {
                let text: String = chars[start..i].iter().collect();
                out.push(Token {
                    tok: Tok::Float(text),
                    span,
                });
            } else {
                let text: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                let n = text
                    .parse::<u64>()
                    .map_err(|_| Error::at(span, "numeric literal is too large"))?;
                out.push(Token {
                    tok: Tok::Numeral(n, None),
                    span,
                });
            }
            continue;
        }

        match c {
            '(' => {
                paren_depth += 1;
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::LParen,
                    span,
                });
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::RParen,
                    span,
                });
            }
            '[' => {
                bracket_depth += 1;
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::LBracket,
                    span,
                });
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::RBracket,
                    span,
                });
            }
            '{' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::LBrace,
                    span,
                });
            }
            '}' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::RBrace,
                    span,
                });
            }
            ',' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Comma,
                    span,
                });
            }
            '.' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Dot,
                    span,
                });
            }
            ';' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Semicolon,
                    span,
                });
            }
            ':' => {
                advance(&mut i, &mut line, &mut col);
                if i < chars.len() && chars[i] == ':' {
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::ColonColon,
                        span,
                    });
                } else {
                    out.push(Token {
                        tok: Tok::Colon,
                        span,
                    });
                }
            }
            '=' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::EqEq,
                        span,
                    });
                } else if i + 1 < chars.len() && chars[i + 1] == '>' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::FatArrow,
                        span,
                    });
                } else {
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token { tok: Tok::Eq, span });
                }
            }
            '-' => {
                if i + 1 < chars.len() && chars[i + 1] == '>' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::Arrow,
                        span,
                    });
                } else {
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::Minus,
                        span,
                    });
                }
            }
            '+' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Plus,
                    span,
                });
            }
            '*' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Star,
                    span,
                });
            }
            '/' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Slash,
                    span,
                });
            }
            '%' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Percent,
                    span,
                });
            }
            '&' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Amp,
                    span,
                });
            }
            '|' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Pipe,
                    span,
                });
            }
            '^' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Caret,
                    span,
                });
            }
            '<' => {
                if i + 1 < chars.len() && chars[i + 1] == '<' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::Shl,
                        span,
                    });
                } else if i + 1 < chars.len() && chars[i + 1] == '=' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token { tok: Tok::Le, span });
                } else {
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token { tok: Tok::Lt, span });
                }
            }
            '>' => {
                if i + 1 < chars.len() && chars[i + 1] == '>' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::Shr,
                        span,
                    });
                } else if i + 1 < chars.len() && chars[i + 1] == '=' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token { tok: Tok::Ge, span });
                } else {
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token { tok: Tok::Gt, span });
                }
            }
            '#' => {
                advance(&mut i, &mut line, &mut col);
                out.push(Token {
                    tok: Tok::Hash,
                    span,
                });
            }
            '!' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    advance(&mut i, &mut line, &mut col);
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token { tok: Tok::Ne, span });
                } else {
                    advance(&mut i, &mut line, &mut col);
                    out.push(Token {
                        tok: Tok::Bang,
                        span,
                    });
                }
            }
            _ => {
                return Err(Error::at(span, format!("unexpected character '{}'", c)));
            }
        }
    }

    out.push(Token {
        tok: Tok::Eof,
        span: Span::new(line, col),
    });
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuoteKind {
    Str,
    Bytes,
}

/// Lex the body of a quoted literal. The opening quote has already been
/// consumed. `Str` content is UTF-8; `Bytes` content is raw.
fn lex_quoted(
    chars: &[char],
    i: &mut usize,
    line: &mut usize,
    col: &mut usize,
    span: Span,
    kind: QuoteKind,
    file: u32,
) -> Result<Vec<u8>> {
    let advance = |i: &mut usize, line: &mut usize, col: &mut usize| {
        if chars[*i] == '\n' {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
        *i += 1;
    };
    let mut out = Vec::new();
    loop {
        if *i >= chars.len() {
            return Err(Error::at(span, "unterminated string literal"));
        }
        let ch = chars[*i];
        if ch == '"' {
            advance(i, line, col);
            break;
        }
        if ch == '\n' {
            return Err(Error::at(
                Span::in_file(file, *line, *col),
                "string literals cannot contain a newline",
            ));
        }
        if ch == '\\' {
            advance(i, line, col);
            if *i >= chars.len() {
                return Err(Error::at(span, "unterminated string literal"));
            }
            let escaped = chars[*i];
            match escaped {
                'n' => out.push(b'\n'),
                't' => out.push(b'\t'),
                'r' => out.push(b'\r'),
                '\\' => out.push(b'\\'),
                '"' => out.push(b'"'),
                'x' => {
                    advance(i, line, col);
                    let mut value = 0u8;
                    for _ in 0..2 {
                        let Some(digit) = chars.get(*i).and_then(|c| c.to_digit(16)) else {
                            return Err(Error::at(
                                Span::in_file(file, *line, *col),
                                "expected two hex digits after `\\x`",
                            ));
                        };
                        value = value * 16 + digit as u8;
                        advance(i, line, col);
                    }
                    if kind == QuoteKind::Str && value > 0x7f {
                        return Err(Error::at(
                            Span::in_file(file, *line, *col),
                            "`\\x` above `7f` is not valid UTF-8; use a bytes literal",
                        ));
                    }
                    out.push(value);
                    continue;
                }
                other => {
                    return Err(Error::at(
                        Span::in_file(file, *line, *col),
                        format!("unknown string escape `\\{}`", other),
                    ));
                }
            }
            advance(i, line, col);
            continue;
        }
        if kind == QuoteKind::Bytes && !ch.is_ascii() {
            return Err(Error::at(
                Span::in_file(file, *line, *col),
                "bytes literals must contain only ASCII characters; use `\\x` escapes",
            ));
        }
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        advance(i, line, col);
    }
    Ok(out)
}
