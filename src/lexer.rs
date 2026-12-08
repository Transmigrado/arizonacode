//! Source text -> tokens.

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Lit(String),
    /// Source of an interpolated `{expr}`, parsed later by the parser.
    Code(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(Vec<StrPart>),
    Ident(String),
    // keywords
    Fn,
    If,
    Else,
    For,
    In,
    While,
    Ret,
    Break,
    Next,
    True,
    False,
    Nil,
    And,
    Or,
    Not,
    Try,
    Catch,
    Use,
    // punctuation
    LParen,
    RParen,
    LBrack,
    RBrack,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Dot,
    DotDot,
    Assign,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Arrow,
    Pipe,
    Newline,
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
}

pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1;
    let mut out: Vec<Token> = Vec::new();

    while i < c.len() {
        let ch = c[i];
        if ch == ' ' || ch == '\t' || ch == '\r' {
            i += 1;
        } else if ch == '\n' {
            out.push(Token { tok: Tok::Newline, line });
            line += 1;
            i += 1;
        } else if ch == ';' {
            out.push(Token { tok: Tok::Newline, line });
            i += 1;
        } else if ch == '#' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '"' {
            let start_line = line;
            i += 1;
            let mut parts = Vec::new();
            let mut cur = String::new();
            loop {
                if i >= c.len() {
                    return Err(format!("line {start_line}: unterminated string"));
                }
                let sc = c[i];
                if sc == '"' {
                    i += 1;
                    break;
                } else if sc == '\\' {
                    i += 1;
                    if i >= c.len() {
                        return Err(format!("line {start_line}: unterminated string"));
                    }
                    cur.push(match c[i] {
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    });
                    i += 1;
                } else if sc == '{' {
                    i += 1;
                    let mut depth = 1;
                    let mut code = String::new();
                    while i < c.len() {
                        if c[i] == '{' {
                            depth += 1;
                        } else if c[i] == '}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        code.push(c[i]);
                        i += 1;
                    }
                    if i >= c.len() {
                        return Err(format!(
                            "line {start_line}: unterminated '{{' in string (use \\{{ for a literal brace)"
                        ));
                    }
                    i += 1;
                    if !cur.is_empty() {
                        parts.push(StrPart::Lit(std::mem::take(&mut cur)));
                    }
                    parts.push(StrPart::Code(code));
                } else {
                    if sc == '\n' {
                        line += 1;
                    }
                    cur.push(sc);
                    i += 1;
                }
            }
            if !cur.is_empty() || parts.is_empty() {
                parts.push(StrPart::Lit(cur));
            }
            out.push(Token { tok: Tok::Str(parts), line: start_line });
        } else if ch.is_ascii_digit() {
            let start = i;
            while i < c.len() && c[i].is_ascii_digit() {
                i += 1;
            }
            // A fraction needs a digit after the dot, so `0..n` stays a range.
            if i + 1 < c.len() && c[i] == '.' && c[i + 1].is_ascii_digit() {
                i += 1;
                while i < c.len() && c[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let text: String = c[start..i].iter().collect();
            let n = text
                .parse::<f64>()
                .map_err(|_| format!("line {line}: bad number {text}"))?;
            out.push(Token { tok: Tok::Num(n), line });
        } else if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            let word: String = c[start..i].iter().collect();
            let tok = match word.as_str() {
                "fn" => Tok::Fn,
                "if" => Tok::If,
                "else" => Tok::Else,
                "for" => Tok::For,
                "in" => Tok::In,
                "while" => Tok::While,
                "ret" => Tok::Ret,
                "break" => Tok::Break,
                "next" => Tok::Next,
                "true" => Tok::True,
                "false" => Tok::False,
                "nil" => Tok::Nil,
                "and" => Tok::And,
                "or" => Tok::Or,
                "not" => Tok::Not,
                "try" => Tok::Try,
                "catch" => Tok::Catch,
                "use" => Tok::Use,
                _ => Tok::Ident(word),
            };
            out.push(Token { tok, line });
        } else {
            let next = c.get(i + 1).copied();
            let (tok, n) = match (ch, next) {
                ('.', Some('.')) => (Tok::DotDot, 2),
                ('=', Some('=')) => (Tok::Eq, 2),
                ('!', Some('=')) => (Tok::Ne, 2),
                ('<', Some('=')) => (Tok::Le, 2),
                ('>', Some('=')) => (Tok::Ge, 2),
                ('-', Some('>')) => (Tok::Arrow, 2),
                ('|', Some('>')) => (Tok::Pipe, 2),
                ('+', Some('=')) => (Tok::PlusEq, 2),
                ('-', Some('=')) => (Tok::MinusEq, 2),
                ('*', Some('=')) => (Tok::StarEq, 2),
                ('/', Some('=')) => (Tok::SlashEq, 2),
                ('(', _) => (Tok::LParen, 1),
                (')', _) => (Tok::RParen, 1),
                ('[', _) => (Tok::LBrack, 1),
                (']', _) => (Tok::RBrack, 1),
                ('{', _) => (Tok::LBrace, 1),
                ('}', _) => (Tok::RBrace, 1),
                (',', _) => (Tok::Comma, 1),
                (':', _) => (Tok::Colon, 1),
                ('.', _) => (Tok::Dot, 1),
                ('=', _) => (Tok::Assign, 1),
                ('+', _) => (Tok::Plus, 1),
                ('-', _) => (Tok::Minus, 1),
                ('*', _) => (Tok::Star, 1),
                ('/', _) => (Tok::Slash, 1),
                ('%', _) => (Tok::Percent, 1),
                ('<', _) => (Tok::Lt, 1),
                ('>', _) => (Tok::Gt, 1),
                _ => return Err(format!("line {line}: unexpected character '{ch}'")),
            };
            out.push(Token { tok, line });
            i += n;
        }
    }
    out.push(Token { tok: Tok::Eof, line });
    Ok(out)
}
