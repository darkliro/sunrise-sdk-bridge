use crate::contracts::{
    JavaAnnotation, JavaAnnotationArg, JavaFieldModel, JavaFileModel, JavaImport, JavaMethodModel,
    JavaParam, JavaStringLiteral, JavaTypeKind, JavaTypeModel,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident,
    Number,
    Char,
    String(String),
    Punct,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
    line: u32,
}

impl Token {
    fn is_punct(&self, s: &str) -> bool {
        matches!(&self.kind, TokenKind::Punct) && self.text == s
    }

    fn is_ident(&self, s: &str) -> bool {
        matches!(&self.kind, TokenKind::Ident) && self.text == s
    }

    fn is_string(&self) -> bool {
        matches!(&self.kind, TokenKind::String(_))
    }
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
    line: u32,
}

impl Lexer {
    fn new(source: &str) -> Self {
        Self {
            chars: source.chars().collect(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn starts_with(&self, s: &str) -> bool {
        s.chars()
            .enumerate()
            .all(|(i, c)| self.peek_at(i) == Some(c))
    }

    fn skip_ws_comments(&mut self) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.advance();
                }
                Some('/') if self.peek_at(1) == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.advance();
                    }
                }
                Some('/') if self.peek_at(1) == Some('*') => {
                    let start_line = self.line;
                    self.advance();
                    self.advance();
                    let mut closed = false;
                    while let Some(c) = self.advance() {
                        if c == '*' && self.peek() == Some('/') {
                            self.advance();
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err(format!("unterminated block comment at line {start_line}"));
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn lex_all(mut self) -> Result<Vec<Token>, String> {
        let mut tokens = Vec::new();
        while let Some(token) = self.next_token()? {
            tokens.push(token);
        }
        Ok(tokens)
    }

    fn next_token(&mut self) -> Result<Option<Token>, String> {
        self.skip_ws_comments()?;
        let Some(c) = self.peek() else {
            return Ok(None);
        };
        let line = self.line;
        let start = self.pos;

        if c.is_alphabetic() || c == '_' || c == '$' {
            self.advance();
            while let Some(ch) = self.peek() {
                if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                    self.advance();
                } else {
                    break;
                }
            }
            let text = self.chars[start..self.pos].iter().collect();
            return Ok(Some(Token {
                kind: TokenKind::Ident,
                text,
                line,
            }));
        }

        if c.is_ascii_digit() || (c == '.' && self.peek_at(1).is_some_and(|n| n.is_ascii_digit())) {
            self.advance();
            while let Some(ch) = self.peek() {
                if ch.is_ascii_alphanumeric()
                    || ch == '_'
                    || (ch == '.' && self.peek_at(1).is_some_and(|n| n.is_ascii_digit()))
                {
                    self.advance();
                } else {
                    break;
                }
            }
            let text = self.chars[start..self.pos].iter().collect();
            return Ok(Some(Token {
                kind: TokenKind::Number,
                text,
                line,
            }));
        }

        if c == '"' {
            if self.starts_with("\"\"\"") {
                let (value, text) = self.lex_text_block()?;
                return Ok(Some(Token {
                    kind: TokenKind::String(value),
                    text,
                    line,
                }));
            }
            let (value, text) = self.lex_string()?;
            return Ok(Some(Token {
                kind: TokenKind::String(value),
                text,
                line,
            }));
        }

        if c == '\'' {
            let text = self.lex_char_literal()?;
            return Ok(Some(Token {
                kind: TokenKind::Char,
                text,
                line,
            }));
        }

        if self.starts_with("...") {
            self.advance();
            self.advance();
            self.advance();
            return Ok(Some(Token {
                kind: TokenKind::Punct,
                text: "...".to_string(),
                line,
            }));
        }
        if self.starts_with("->") || self.starts_with("::") {
            self.advance();
            self.advance();
            let text = self.chars[start..self.pos].iter().collect();
            return Ok(Some(Token {
                kind: TokenKind::Punct,
                text,
                line,
            }));
        }

        self.advance();
        Ok(Some(Token {
            kind: TokenKind::Punct,
            text: c.to_string(),
            line,
        }))
    }

    fn lex_string(&mut self) -> Result<(String, String), String> {
        let line = self.line;
        let start = self.pos;
        self.advance();
        let mut value = String::new();
        loop {
            let Some(c) = self.advance() else {
                return Err(format!("unterminated string literal at line {line}"));
            };
            match c {
                '"' => break,
                '\n' => return Err(format!("unterminated string literal at line {line}")),
                '\\' => {
                    let escaped = self.read_escape()?;
                    value.push(escaped);
                }
                _ => value.push(c),
            }
        }
        let text = self.chars[start..self.pos].iter().collect();
        Ok((value, text))
    }

    fn read_escape(&mut self) -> Result<char, String> {
        let line = self.line;
        let Some(c) = self.advance() else {
            return Err(format!("unterminated escape sequence at line {line}"));
        };
        match c {
            'n' => Ok('\n'),
            't' => Ok('\t'),
            'r' => Ok('\r'),
            'b' => Ok('\u{0008}'),
            'f' => Ok('\u{000C}'),
            '"' => Ok('"'),
            '\'' => Ok('\''),
            '\\' => Ok('\\'),
            's' => Ok(' '),
            'u' => {
                while self.peek() == Some('u') {
                    self.advance();
                }
                let mut hex = String::new();
                for _ in 0..4 {
                    let Some(h) = self.advance() else {
                        return Err(format!("invalid unicode escape at line {line}"));
                    };
                    hex.push(h);
                }
                let code = u32::from_str_radix(&hex, 16)
                    .map_err(|_| format!("invalid unicode escape at line {line}"))?;
                char::from_u32(code).ok_or_else(|| format!("invalid unicode escape at line {line}"))
            }
            '0'..='7' => {
                let mut digits = String::new();
                digits.push(c);
                for _ in 0..2 {
                    let Some(d) = self.peek() else {
                        break;
                    };
                    if ('0'..='7').contains(&d) {
                        digits.push(d);
                        self.advance();
                    } else {
                        break;
                    }
                }
                let code = u32::from_str_radix(&digits, 8)
                    .map_err(|_| format!("invalid octal escape at line {line}"))?;
                char::from_u32(code).ok_or_else(|| format!("invalid octal escape at line {line}"))
            }
            other => Ok(other),
        }
    }

    fn lex_char_literal(&mut self) -> Result<String, String> {
        let line = self.line;
        let start = self.pos;
        self.advance();
        loop {
            let Some(c) = self.advance() else {
                return Err(format!("unterminated char literal at line {line}"));
            };
            match c {
                '\'' => break,
                '\n' => return Err(format!("unterminated char literal at line {line}")),
                '\\' => {
                    self.read_escape()?;
                }
                _ => {}
            }
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }

    fn lex_text_block(&mut self) -> Result<(String, String), String> {
        let line = self.line;
        let start = self.pos;
        self.advance();
        self.advance();
        self.advance();
        if self.peek() == Some('\r') {
            self.advance();
            if self.peek() == Some('\n') {
                self.advance();
            }
        } else if self.peek() == Some('\n') {
            self.advance();
        }

        let mut raw = String::new();
        loop {
            if self.starts_with("\"\"\"") {
                self.advance();
                self.advance();
                self.advance();
                break;
            }
            let Some(c) = self.advance() else {
                return Err(format!("unterminated text block at line {line}"));
            };
            if c == '\\' {
                raw.push(c);
                let Some(next) = self.advance() else {
                    return Err(format!("unterminated text block at line {line}"));
                };
                raw.push(next);
                if next == '\r' && self.peek() == Some('\n') {
                    raw.push(self.advance().unwrap());
                }
            } else {
                raw.push(c);
            }
        }

        let text = self.chars[start..self.pos].iter().collect();
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut min_indent = usize::MAX;
        for l in &lines {
            if !l.trim().is_empty() {
                let indent = l.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                if indent < min_indent {
                    min_indent = indent;
                }
            }
        }
        if min_indent == usize::MAX {
            min_indent = 0;
        }
        let mut stripped: Vec<String> = Vec::with_capacity(lines.len());
        for l in &lines {
            let indent = l.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            let cut = indent.min(min_indent);
            let mut s: String = l.chars().skip(cut).collect();
            while s.ends_with(' ') || s.ends_with('\t') {
                s.pop();
            }
            stripped.push(s);
        }
        let joined = stripped.join("\n");
        let value = decode_escapes(&joined)?;
        Ok((value, text))
    }
}

fn decode_escapes(input: &str) -> Result<String, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            return Err("unterminated escape sequence in text block".to_string());
        }
        let c = chars[i];
        i += 1;
        match c {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000C}'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            '\\' => out.push('\\'),
            's' => out.push(' '),
            '\n' => {}
            'u' => {
                while i < chars.len() && chars[i] == 'u' {
                    i += 1;
                }
                if i + 4 > chars.len() {
                    return Err("invalid unicode escape in text block".to_string());
                }
                let hex: String = chars[i..i + 4].iter().collect();
                i += 4;
                let code = u32::from_str_radix(&hex, 16)
                    .map_err(|_| "invalid unicode escape in text block".to_string())?;
                let ch = char::from_u32(code)
                    .ok_or_else(|| "invalid unicode escape in text block".to_string())?;
                out.push(ch);
            }
            '0'..='7' => {
                let mut digits = String::new();
                digits.push(c);
                for _ in 0..2 {
                    if i < chars.len() && ('0'..='7').contains(&chars[i]) {
                        digits.push(chars[i]);
                        i += 1;
                    } else {
                        break;
                    }
                }
                let code = u32::from_str_radix(&digits, 8)
                    .map_err(|_| "invalid octal escape in text block".to_string())?;
                let ch = char::from_u32(code)
                    .ok_or_else(|| "invalid octal escape in text block".to_string())?;
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    Lexer::new(source).lex_all()
}

fn collect_string_literals(tokens: &[Token]) -> Vec<JavaStringLiteral> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let TokenKind::String(value) = &tokens[i].kind {
            let line = tokens[i].line;
            let mut merged = value.clone();
            let mut j = i + 1;
            while j + 1 < tokens.len() && tokens[j].is_punct("+") {
                if let TokenKind::String(next) = &tokens[j + 1].kind {
                    merged.push_str(next);
                    j += 2;
                } else {
                    break;
                }
            }
            out.push(JavaStringLiteral {
                value: merged,
                line,
            });
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn join_string_concat(tokens: &[Token]) -> Option<String> {
    if tokens.is_empty() || !tokens[0].is_string() {
        return None;
    }
    let mut out = String::new();
    let mut expect_string = true;
    for t in tokens {
        if expect_string {
            if let TokenKind::String(s) = &t.kind {
                out.push_str(s);
            } else {
                return None;
            }
        } else if !t.is_punct("+") {
            return None;
        }
        expect_string = !expect_string;
    }
    if expect_string { None } else { Some(out) }
}

fn render_tokens(tokens: &[Token]) -> String {
    let mut out = String::new();
    let mut prev: Option<&str> = None;
    for t in tokens {
        let tx = t.text.as_str();
        if out.is_empty() {
            out.push_str(tx);
            prev = Some(tx);
            continue;
        }
        let prev_tx = prev.unwrap_or("");
        let attach_before = matches!(
            tx,
            "." | "," | ";" | ")" | "]" | "}" | "<" | ">" | "::" | "(" | "[" | "..."
        );
        let attach_after_prev = matches!(prev_tx, "." | "(" | "[" | "<" | "@" | "::" | "{");
        if !attach_before && !attach_after_prev {
            out.push(' ');
        }
        out.push_str(tx);
        prev = Some(tx);
    }
    out
}

fn render_annotation_value(tokens: &[Token]) -> String {
    if let Some(joined) = join_string_concat(tokens) {
        joined
    } else {
        render_tokens(tokens)
    }
}

fn split_top_level(tokens: &[Token], sep: &str, track_angles: bool) -> Vec<Vec<Token>> {
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    let mut paren = 0i32;
    let mut brace = 0i32;
    let mut bracket = 0i32;
    let mut angle = 0i32;
    for t in tokens {
        let punct = matches!(&t.kind, TokenKind::Punct);
        let tx = t.text.as_str();
        if punct && tx == sep && paren == 0 && brace == 0 && bracket == 0 && angle == 0 {
            if !cur.is_empty() {
                parts.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if punct {
            match tx {
                "(" => paren += 1,
                ")" => paren -= 1,
                "{" => brace += 1,
                "}" => brace -= 1,
                "[" => bracket += 1,
                "]" => bracket -= 1,
                "<" if track_angles => angle += 1,
                ">" if track_angles && angle > 0 => angle -= 1,
                _ => {}
            }
        }
        cur.push(t.clone());
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

fn parse_annotation_args(inner: &[Token]) -> Result<Vec<JavaAnnotationArg>, String> {
    let mut args = Vec::new();
    for part in split_top_level(inner, ",", false) {
        if part.is_empty() {
            continue;
        }
        if part.len() >= 2 && matches!(&part[0].kind, TokenKind::Ident) && part[1].is_punct("=") {
            let name = part[0].text.clone();
            let value = render_annotation_value(&part[2..]);
            args.push(JavaAnnotationArg {
                name: Some(name),
                value,
            });
        } else {
            let value = render_annotation_value(&part);
            args.push(JavaAnnotationArg { name: None, value });
        }
    }
    Ok(args)
}

fn flush_type_list(
    mode: u8,
    buf: &mut Vec<Token>,
    extends: &mut Vec<String>,
    implements: &mut Vec<String>,
) {
    if buf.is_empty() {
        return;
    }
    let rendered = render_tokens(buf);
    if mode == 1 {
        extends.push(rendered);
    } else if mode == 2 {
        implements.push(rendered);
    }
    buf.clear();
}

fn parse_type_header(header: &[Token]) -> (Vec<String>, Vec<String>) {
    let mut extends = Vec::new();
    let mut implements = Vec::new();
    let mut mode = 0u8;
    let mut buf: Vec<Token> = Vec::new();
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    for t in header {
        let at_top = angle == 0 && paren == 0 && bracket == 0;
        if at_top && matches!(&t.kind, TokenKind::Ident) {
            match t.text.as_str() {
                "extends" => {
                    flush_type_list(mode, &mut buf, &mut extends, &mut implements);
                    mode = 1;
                    continue;
                }
                "implements" => {
                    flush_type_list(mode, &mut buf, &mut extends, &mut implements);
                    mode = 2;
                    continue;
                }
                "permits" => {
                    flush_type_list(mode, &mut buf, &mut extends, &mut implements);
                    mode = 3;
                    continue;
                }
                _ => {}
            }
        }
        if matches!(&t.kind, TokenKind::Punct) {
            match t.text.as_str() {
                "<" => angle += 1,
                ">" => {
                    if angle > 0 {
                        angle -= 1;
                    }
                }
                "(" => paren += 1,
                ")" => paren -= 1,
                "[" => bracket += 1,
                "]" => bracket -= 1,
                "," if at_top => {
                    flush_type_list(mode, &mut buf, &mut extends, &mut implements);
                    continue;
                }
                _ => {}
            }
        }
        if mode == 1 || mode == 2 {
            buf.push(t.clone());
        }
    }
    flush_type_list(mode, &mut buf, &mut extends, &mut implements);
    (extends, implements)
}

fn skip_annotation_in_slice(slice: &[Token], mut idx: usize) -> usize {
    if idx >= slice.len() || !slice[idx].is_punct("@") {
        return idx;
    }
    idx += 1;
    while idx + 1 < slice.len()
        && matches!(&slice[idx].kind, TokenKind::Ident)
        && slice[idx + 1].is_punct(".")
    {
        idx += 2;
    }
    if idx < slice.len() && matches!(&slice[idx].kind, TokenKind::Ident) {
        idx += 1;
    }
    if idx < slice.len() && slice[idx].is_punct("(") {
        let mut depth = 0i32;
        while idx < slice.len() {
            if slice[idx].is_punct("(") {
                depth += 1;
            } else if slice[idx].is_punct(")") {
                depth -= 1;
                if depth == 0 {
                    idx += 1;
                    break;
                }
            }
            idx += 1;
        }
    }
    idx
}

fn parse_params(tokens: &[Token]) -> Result<Vec<JavaParam>, String> {
    let mut params = Vec::new();
    for part in split_top_level(tokens, ",", true) {
        if part.is_empty() {
            continue;
        }
        let mut idx = 0usize;
        loop {
            if idx < part.len() && part[idx].is_punct("@") {
                idx = skip_annotation_in_slice(&part, idx);
                continue;
            }
            if idx < part.len() && part[idx].is_ident("final") {
                idx += 1;
                continue;
            }
            break;
        }
        let slice = &part[idx..];
        if slice.is_empty() {
            continue;
        }
        let mut name_idx = None;
        for (i, t) in slice.iter().enumerate() {
            if matches!(&t.kind, TokenKind::Ident) {
                name_idx = Some(i);
            }
        }
        let Some(ni) = name_idx else {
            return Err(format!("invalid parameter at line {}", slice[0].line));
        };
        let name = slice[ni].text.clone();
        let mut ty_tokens = Vec::new();
        for (i, t) in slice.iter().enumerate() {
            if i != ni {
                ty_tokens.push(t.clone());
            }
        }
        let ty = render_tokens(&ty_tokens);
        if ty.is_empty() {
            return Err(format!("parameter '{name}' is missing a type"));
        }
        params.push(JavaParam { name, ty });
    }
    Ok(params)
}

fn find_top_level(tokens: &[Token], target: &str) -> Option<usize> {
    let mut paren = 0i32;
    let mut brace = 0i32;
    let mut bracket = 0i32;
    let mut angle = 0i32;
    for (i, t) in tokens.iter().enumerate() {
        let punct = matches!(&t.kind, TokenKind::Punct);
        if punct && t.text == target && paren == 0 && brace == 0 && bracket == 0 && angle == 0 {
            return Some(i);
        }
        if punct {
            match t.text.as_str() {
                "(" => paren += 1,
                ")" => paren -= 1,
                "{" => brace += 1,
                "}" => brace -= 1,
                "[" => bracket += 1,
                "]" => bracket -= 1,
                "<" => angle += 1,
                ">" => {
                    if angle > 0 {
                        angle -= 1;
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn parse_fields(
    decl_tokens: &[Token],
    annotations: Vec<JavaAnnotation>,
    line: u32,
) -> Result<Vec<JavaFieldModel>, String> {
    let segments = split_top_level(decl_tokens, ",", true);
    let mut fields = Vec::new();
    let mut inherited_type: Option<String> = None;
    for (seg_idx, segment) in segments.iter().enumerate() {
        if segment.is_empty() {
            continue;
        }
        let decl_part = match find_top_level(segment, "=") {
            Some(eq) => &segment[..eq],
            None => &segment[..],
        };
        if decl_part.is_empty() {
            continue;
        }
        let mut name_idx = None;
        for (i, t) in decl_part.iter().enumerate() {
            if matches!(&t.kind, TokenKind::Ident) {
                name_idx = Some(i);
            }
        }
        let Some(ni) = name_idx else {
            continue;
        };
        let name = decl_part[ni].text.clone();
        let ty = if seg_idx == 0 {
            let mut ty_tokens = Vec::new();
            for (i, t) in decl_part.iter().enumerate() {
                if i != ni {
                    ty_tokens.push(t.clone());
                }
            }
            let rendered = render_tokens(&ty_tokens);
            if rendered.is_empty() {
                return Err(format!("field '{name}' is missing a type at line {line}"));
            }
            inherited_type = Some(rendered);
            inherited_type.clone().unwrap_or_default()
        } else {
            inherited_type.clone().unwrap_or_default()
        };
        if ty.is_empty() {
            return Err(format!("field '{name}' is missing a type at line {line}"));
        }
        fields.push(JavaFieldModel {
            name,
            ty,
            annotations: annotations.clone(),
            line,
        });
    }
    Ok(fields)
}

struct ParsedMember {
    fields: Vec<JavaFieldModel>,
    methods: Vec<JavaMethodModel>,
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    package: Option<String>,
    imports: Vec<JavaImport>,
    types: Vec<JavaTypeModel>,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            package: None,
            imports: Vec::new(),
            types: Vec::new(),
        }
    }

    fn at_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn advance(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let tok = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn at_punct(&self, s: &str) -> bool {
        self.peek().is_some_and(|t| t.is_punct(s))
    }

    fn at_ident(&self, s: &str) -> bool {
        self.peek().is_some_and(|t| t.is_ident(s))
    }

    fn is_annotation_type_start_here(&self) -> bool {
        self.pos + 1 < self.tokens.len()
            && self.tokens[self.pos].is_punct("@")
            && self.tokens[self.pos + 1].is_ident("interface")
    }

    fn is_type_start(&self) -> bool {
        self.at_ident("class")
            || self.at_ident("interface")
            || self.at_ident("enum")
            || self.at_ident("record")
            || self.is_annotation_type_start_here()
    }

    fn is_modifier(&self) -> bool {
        if self.at_non_sealed() {
            return true;
        }
        self.peek().is_some_and(|t| {
            matches!(&t.kind, TokenKind::Ident)
                && matches!(
                    t.text.as_str(),
                    "public"
                        | "private"
                        | "protected"
                        | "static"
                        | "final"
                        | "abstract"
                        | "sealed"
                        | "strictfp"
                        | "default"
                        | "synchronized"
                        | "native"
                        | "transient"
                        | "volatile"
                )
        })
    }

    fn at_non_sealed(&self) -> bool {
        self.pos + 2 < self.tokens.len()
            && self.tokens[self.pos].is_ident("non")
            && self.tokens[self.pos + 1].is_punct("-")
            && self.tokens[self.pos + 2].is_ident("sealed")
    }

    fn consume_modifier(&mut self) {
        if self.at_non_sealed() {
            self.pos += 3;
        } else {
            self.pos += 1;
        }
    }

    fn collect_annotations_and_modifiers(&mut self) -> Result<Vec<JavaAnnotation>, String> {
        let mut annotations = Vec::new();
        loop {
            if self.at_punct("@") && !self.is_annotation_type_start_here() {
                let mut parsed = self.parse_annotations()?;
                annotations.append(&mut parsed);
            } else if self.is_modifier() {
                self.consume_modifier();
            } else {
                break;
            }
        }
        Ok(annotations)
    }

    fn parse_qualified_name(&mut self) -> Result<String, String> {
        let Some(tok) = self.advance() else {
            return Err("expected identifier".to_string());
        };
        if !matches!(&tok.kind, TokenKind::Ident) {
            return Err(format!("expected identifier at line {}", tok.line));
        }
        let mut name = tok.text;
        loop {
            if self.pos + 1 >= self.tokens.len() {
                break;
            }
            if self.tokens[self.pos].is_punct(".")
                && matches!(&self.tokens[self.pos + 1].kind, TokenKind::Ident)
            {
                self.advance();
                let next = self.advance().unwrap();
                name.push('.');
                name.push_str(&next.text);
            } else {
                break;
            }
        }
        Ok(name)
    }

    fn parse_annotations(&mut self) -> Result<Vec<JavaAnnotation>, String> {
        let mut out = Vec::new();
        while self.at_punct("@") && !self.is_annotation_type_start_here() {
            let line = self.peek().map(|t| t.line).unwrap_or(1);
            self.advance();
            let name = self.parse_qualified_name()?;
            let mut arguments = Vec::new();
            if self.at_punct("(") {
                let inner = self.collect_balanced("(", ")")?;
                arguments = parse_annotation_args(&inner)?;
            }
            out.push(JavaAnnotation {
                name,
                arguments,
                line,
            });
        }
        Ok(out)
    }

    fn collect_balanced(&mut self, open: &str, close: &str) -> Result<Vec<Token>, String> {
        let open_line = self.peek().map(|t| t.line).unwrap_or(1);
        if !self.at_punct(open) {
            return Err(format!("expected '{open}' at line {open_line}"));
        }
        self.advance();
        let mut depth = 1usize;
        let mut inner = Vec::new();
        loop {
            let Some(tok) = self.advance() else {
                return Err(format!("unclosed '{open}' at line {open_line}"));
            };
            if tok.is_punct(open) {
                depth += 1;
                inner.push(tok);
            } else if tok.is_punct(close) {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                inner.push(tok);
            } else {
                inner.push(tok);
            }
        }
        Ok(inner)
    }

    fn skip_balanced_block(&mut self) -> Result<(), String> {
        let line = self.peek().map(|t| t.line).unwrap_or(1);
        if !self.at_punct("{") {
            return Err(format!("expected '{{' at line {line}"));
        }
        self.advance();
        let mut depth = 1usize;
        loop {
            let Some(tok) = self.advance() else {
                return Err(format!("unclosed '{{' at line {line}"));
            };
            if tok.is_punct("{") {
                depth += 1;
            } else if tok.is_punct("}") {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
        }
        Ok(())
    }

    fn parse_file(&mut self) -> Result<(), String> {
        while !self.at_eof() {
            if self.at_punct(";") {
                self.advance();
                continue;
            }
            let annotations = self.collect_annotations_and_modifiers()?;
            if self.at_eof() {
                break;
            }
            if self.at_ident("package") {
                self.parse_package()?;
                continue;
            }
            if self.at_ident("import") {
                self.parse_import()?;
                continue;
            }
            if self.is_type_start() {
                let mut types = self.parse_type(annotations)?;
                self.types.append(&mut types);
                continue;
            }
            let Some(tok) = self.peek().cloned() else {
                break;
            };
            return Err(format!(
                "unexpected token '{}' at line {}",
                tok.text, tok.line
            ));
        }
        Ok(())
    }

    fn parse_package(&mut self) -> Result<(), String> {
        let line = self.peek().map(|t| t.line).unwrap_or(1);
        self.advance();
        let mut path = String::new();
        loop {
            let Some(tok) = self.peek().cloned() else {
                return Err(format!("unterminated package declaration at line {line}"));
            };
            if tok.is_punct(";") {
                self.advance();
                break;
            }
            if matches!(&tok.kind, TokenKind::Ident) || tok.is_punct(".") {
                self.advance();
                path.push_str(&tok.text);
            } else {
                return Err(format!(
                    "unexpected token '{}' in package declaration at line {}",
                    tok.text, tok.line
                ));
            }
        }
        if path.is_empty() {
            return Err(format!("empty package declaration at line {line}"));
        }
        if let Some(previous) = &self.package {
            return Err(format!(
                "duplicate package declaration at line {line} (previous {previous})"
            ));
        }
        self.package = Some(path);
        Ok(())
    }

    fn parse_import(&mut self) -> Result<(), String> {
        let line = self.peek().map(|t| t.line).unwrap_or(1);
        self.advance();
        let mut is_static = false;
        if self.at_ident("static") {
            is_static = true;
            self.advance();
        }
        let mut path = String::new();
        loop {
            let Some(tok) = self.peek().cloned() else {
                return Err(format!("unterminated import declaration at line {line}"));
            };
            if tok.is_punct(";") {
                self.advance();
                break;
            }
            if matches!(&tok.kind, TokenKind::Ident) || tok.is_punct(".") || tok.is_punct("*") {
                self.advance();
                path.push_str(&tok.text);
            } else {
                return Err(format!(
                    "unexpected token '{}' in import declaration at line {}",
                    tok.text, tok.line
                ));
            }
        }
        if path.is_empty() {
            return Err(format!("empty import declaration at line {line}"));
        }
        self.imports.push(JavaImport {
            path,
            is_static,
            line,
        });
        Ok(())
    }

    fn parse_type(
        &mut self,
        annotations: Vec<JavaAnnotation>,
    ) -> Result<Vec<JavaTypeModel>, String> {
        let keyword_line = self.peek().map(|t| t.line).unwrap_or(1);
        let kind = if self.is_annotation_type_start_here() {
            self.advance();
            self.advance();
            JavaTypeKind::Annotation
        } else if self.at_ident("class") {
            self.advance();
            JavaTypeKind::Class
        } else if self.at_ident("interface") {
            self.advance();
            JavaTypeKind::Interface
        } else if self.at_ident("enum") {
            self.advance();
            JavaTypeKind::Enum
        } else if self.at_ident("record") {
            self.advance();
            JavaTypeKind::Record
        } else {
            return Err(format!("expected type declaration at line {keyword_line}"));
        };

        let Some(name_tok) = self.advance() else {
            return Err(format!("expected type name at line {keyword_line}"));
        };
        if !matches!(&name_tok.kind, TokenKind::Ident) {
            return Err(format!("expected type name at line {}", name_tok.line));
        }
        let name = name_tok.text;

        let mut header = Vec::new();
        let mut paren_depth = 0i32;
        loop {
            let Some(tok) = self.peek().cloned() else {
                return Err(format!("unterminated type header for {name}"));
            };
            if tok.is_punct(";") && paren_depth == 0 {
                return Err(format!(
                    "type {name} declared without a body at line {}",
                    tok.line
                ));
            }
            if tok.is_punct("{") && paren_depth == 0 {
                break;
            }
            if tok.is_punct("(") {
                paren_depth += 1;
            } else if tok.is_punct(")") {
                paren_depth -= 1;
            }
            header.push(self.advance().unwrap());
        }
        let (extends, implements) = parse_type_header(&header);
        self.advance();

        let mut fields = Vec::new();
        let mut methods = Vec::new();
        let mut nested_types = Vec::new();
        let mut first_enum_constants = kind == JavaTypeKind::Enum;

        loop {
            let Some(tok) = self.peek().cloned() else {
                return Err(format!("unterminated type body for {name}"));
            };
            if tok.is_punct(";") {
                self.advance();
                continue;
            }
            if tok.is_punct("}") {
                self.advance();
                break;
            }
            if first_enum_constants {
                first_enum_constants = false;
                self.skip_enum_constants()?;
                continue;
            }
            let member_annotations = self.collect_annotations_and_modifiers()?;
            if self.at_eof() {
                return Err(format!("unterminated type body for {name}"));
            }
            if self.at_punct("}") || self.at_punct(";") {
                continue;
            }
            if self.at_punct("{") {
                self.skip_balanced_block()?;
                continue;
            }
            if self.is_type_start() {
                let mut nested = self.parse_type(member_annotations)?;
                nested_types.append(&mut nested);
                continue;
            }
            let mut member = self.parse_member_decl(member_annotations)?;
            fields.append(&mut member.fields);
            methods.append(&mut member.methods);
        }

        let mut result = Vec::with_capacity(1 + nested_types.len());
        result.push(JavaTypeModel {
            name,
            kind,
            annotations,
            extends,
            implements,
            fields,
            methods,
            line: keyword_line,
        });
        result.append(&mut nested_types);
        Ok(result)
    }

    fn skip_enum_constants(&mut self) -> Result<(), String> {
        loop {
            let Some(tok) = self.peek().cloned() else {
                return Err("unterminated enum body".to_string());
            };
            if tok.is_punct("}") {
                return Ok(());
            }
            if tok.is_punct(";") {
                self.advance();
                return Ok(());
            }
            if tok.is_punct("{") {
                self.skip_balanced_block()?;
                continue;
            }
            if tok.is_punct("(") {
                self.collect_balanced("(", ")")?;
                continue;
            }
            self.advance();
        }
    }

    fn parse_member_decl(
        &mut self,
        annotations: Vec<JavaAnnotation>,
    ) -> Result<ParsedMember, String> {
        let decl_line = self.peek().map(|t| t.line).unwrap_or(1);
        let mut decl_tokens = Vec::new();
        let mut paren = 0i32;
        let mut square = 0i32;
        let mut brace = 0i32;
        let mut saw_eq = false;
        let mut saw_paren = false;
        let mut is_body = false;

        loop {
            let Some(tok) = self.peek().cloned() else {
                return Err(format!(
                    "unexpected end of file in declaration at line {decl_line}"
                ));
            };
            if paren == 0 && square == 0 && brace == 0 {
                if tok.is_punct(";") {
                    self.advance();
                    break;
                }
                if tok.is_punct("{") {
                    if saw_paren && !saw_eq {
                        is_body = true;
                        break;
                    }
                    if !saw_eq {
                        return Err(format!("unexpected '{{' at line {}", tok.line));
                    }
                }
                if tok.is_punct("}") {
                    return Err(format!("unexpected '}}' at line {}", tok.line));
                }
            }
            let tok = self.advance().unwrap();
            if matches!(&tok.kind, TokenKind::Punct) {
                match tok.text.as_str() {
                    "(" => {
                        if paren == 0 && square == 0 && brace == 0 && !saw_eq {
                            saw_paren = true;
                        }
                        paren += 1;
                    }
                    ")" => paren -= 1,
                    "[" => square += 1,
                    "]" => {
                        if square > 0 {
                            square -= 1;
                        }
                    }
                    "{" => brace += 1,
                    "}" => {
                        if brace > 0 {
                            brace -= 1;
                        }
                    }
                    "=" if paren == 0 && square == 0 && brace == 0 && !saw_paren => {
                        saw_eq = true;
                    }
                    _ => {}
                }
            }
            decl_tokens.push(tok);
        }

        let mut method_paren = None;
        for (i, t) in decl_tokens.iter().enumerate() {
            if t.is_punct("(") {
                method_paren = Some(i);
                break;
            }
            if t.is_punct("=") {
                break;
            }
        }

        if let Some(open_idx) = method_paren {
            let mut before = &decl_tokens[..open_idx];
            if before.first().is_some_and(|t| t.is_punct("<")) {
                let mut angle = 0i32;
                let mut close_idx = None;
                for (i, t) in before.iter().enumerate() {
                    if t.is_punct("<") {
                        angle += 1;
                    } else if t.is_punct(">") {
                        angle -= 1;
                        if angle == 0 {
                            close_idx = Some(i);
                            break;
                        }
                    }
                }
                let Some(ci) = close_idx else {
                    return Err(format!(
                        "unterminated method type parameters at line {decl_line}"
                    ));
                };
                before = &before[ci + 1..];
            }
            let Some(name_tok) = before.last() else {
                return Err(format!("method is missing a name at line {decl_line}"));
            };
            if !matches!(&name_tok.kind, TokenKind::Ident) {
                return Err(format!(
                    "method is missing a name at line {}",
                    name_tok.line
                ));
            }
            let name = name_tok.text.clone();
            let return_tokens = &before[..before.len() - 1];
            let return_type = if return_tokens.is_empty() {
                None
            } else {
                Some(render_tokens(return_tokens))
            };

            let mut depth = 0i32;
            let mut close_idx = None;
            for (i, t) in decl_tokens.iter().enumerate().skip(open_idx) {
                if t.is_punct("(") {
                    depth += 1;
                } else if t.is_punct(")") {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(i);
                        break;
                    }
                }
            }
            let Some(ci) = close_idx else {
                return Err(format!(
                    "method '{name}' has unclosed parameters at line {decl_line}"
                ));
            };
            let params = parse_params(&decl_tokens[open_idx + 1..ci])?;

            let mut body_start_line = 0;
            let mut body_end_line = 0;
            if is_body {
                let open_line = self.peek().map(|t| t.line).unwrap_or(decl_line);
                self.advance();
                let mut body_depth = 1i32;
                let close_line;
                loop {
                    let Some(tok) = self.advance() else {
                        return Err(format!(
                            "unterminated method body for '{name}' starting at line {open_line}"
                        ));
                    };
                    if tok.is_punct("{") {
                        body_depth += 1;
                    } else if tok.is_punct("}") {
                        body_depth -= 1;
                        if body_depth == 0 {
                            close_line = tok.line;
                            break;
                        }
                    }
                }
                body_start_line = open_line;
                body_end_line = close_line;
            }

            let methods = vec![JavaMethodModel {
                name,
                params,
                return_type,
                annotations,
                line: decl_line,
                body_start_line,
                body_end_line,
            }];
            return Ok(ParsedMember {
                fields: Vec::new(),
                methods,
            });
        }

        let fields = parse_fields(&decl_tokens, annotations, decl_line)?;
        Ok(ParsedMember {
            fields,
            methods: Vec::new(),
        })
    }
}

pub fn parse_java_source(rel_path: &str, source: &str) -> Result<JavaFileModel, String> {
    let tokens = lex(source)?;
    let string_literals = collect_string_literals(&tokens);
    let mut parser = Parser::new(&tokens);
    parser.parse_file()?;
    Ok(JavaFileModel {
        path: rel_path.to_string(),
        package: parser.package,
        imports: parser.imports,
        types: parser.types,
        string_literals,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_package_imports_and_class_members() {
        let source = r#"
package com.example.plugin;

import java.util.List;
import static java.util.Collections.emptyList;
import org.bukkit.*;

public class MainPlugin extends JavaPlugin implements Listener, Runnable {
    private final List<String> names = emptyList();
    private int count = 0;

    public MainPlugin() {
        this.count = 1;
    }

    @Override
    public void run() {
        System.out.println("run");
    }

    private String greet(String name, final int times) {
        return "hi";
    }
}
"#;
        let model = parse_java_source("src/MainPlugin.java", source).unwrap();
        assert_eq!(model.path, "src/MainPlugin.java");
        assert_eq!(model.package.as_deref(), Some("com.example.plugin"));
        assert_eq!(model.imports.len(), 3);
        assert_eq!(model.imports[0].path, "java.util.List");
        assert!(!model.imports[0].is_static);
        assert_eq!(model.imports[1].path, "java.util.Collections.emptyList");
        assert!(model.imports[1].is_static);
        assert_eq!(model.imports[2].path, "org.bukkit.*");

        assert_eq!(model.types.len(), 1);
        let ty = &model.types[0];
        assert_eq!(ty.name, "MainPlugin");
        assert_eq!(ty.kind, JavaTypeKind::Class);
        assert_eq!(ty.extends, vec!["JavaPlugin"]);
        assert_eq!(ty.implements, vec!["Listener", "Runnable"]);
        assert_eq!(ty.fields.len(), 2);
        assert_eq!(ty.fields[0].name, "names");
        assert_eq!(ty.fields[0].ty, "List<String>");
        assert_eq!(ty.fields[1].name, "count");
        assert_eq!(ty.fields[1].ty, "int");
        assert_eq!(ty.methods.len(), 3);
        assert_eq!(ty.methods[0].name, "MainPlugin");
        assert_eq!(ty.methods[0].return_type, None);
        assert_eq!(ty.methods[1].name, "run");
        assert_eq!(ty.methods[1].return_type.as_deref(), Some("void"));
        assert_eq!(ty.methods[1].annotations.len(), 1);
        assert_eq!(ty.methods[1].annotations[0].name, "Override");
        assert_eq!(ty.methods[1].body_start_line, 17);
        assert_eq!(ty.methods[1].body_end_line, 19);
        assert_eq!(ty.methods[2].params.len(), 2);
        assert_eq!(ty.methods[2].params[0].name, "name");
        assert_eq!(ty.methods[2].params[0].ty, "String");
        assert_eq!(ty.methods[2].params[1].name, "times");
        assert_eq!(ty.methods[2].params[1].ty, "int");
    }

    #[test]
    fn parses_event_handler_annotation_args() {
        let source = r#"
import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;

public class Listener implements org.bukkit.event.Listener {
    @EventHandler(priority = EventPriority.HIGH, ignoreCancelled = true)
    public void onJoin(PlayerJoinEvent event) {
    }
}
"#;
        let model = parse_java_source("Listener.java", source).unwrap();
        let ty = &model.types[0];
        let method = &ty.methods[0];
        assert_eq!(method.name, "onJoin");
        assert_eq!(method.annotations.len(), 1);
        let ann = &method.annotations[0];
        assert_eq!(ann.name, "EventHandler");
        assert_eq!(ann.line, 6);
        assert_eq!(ann.arguments.len(), 2);
        assert_eq!(ann.arguments[0].name.as_deref(), Some("priority"));
        assert_eq!(ann.arguments[0].value, "EventPriority.HIGH");
        assert_eq!(ann.arguments[1].name.as_deref(), Some("ignoreCancelled"));
        assert_eq!(ann.arguments[1].value, "true");
    }

    #[test]
    fn parses_nested_types_and_interfaces() {
        let source = r#"
public class Outer {
    static class Inner {
        int value;
        void bump() {}
    }

    interface Callback extends Runnable, AutoCloseable {
        int LIMIT = 10;
        void call(String value);
    }

    enum Mode {
        FAST,
        SLOW;
        boolean isFast() { return this == FAST; }
    }

    record Point(int x, int y) implements Comparable<Point> {
        public int sum() { return x + y; }
    }

    @interface Marker {
        String value() default "x";
    }
}
"#;
        let model = parse_java_source("Outer.java", source).unwrap();
        let names: Vec<&str> = model.types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Outer", "Inner", "Callback", "Mode", "Point", "Marker"]
        );
        let outer = &model.types[0];
        assert_eq!(outer.fields.len(), 0);
        assert_eq!(outer.methods.len(), 0);
        let inner = &model.types[1];
        assert_eq!(inner.kind, JavaTypeKind::Class);
        assert_eq!(inner.fields[0].name, "value");
        assert_eq!(inner.methods[0].name, "bump");
        let callback = &model.types[2];
        assert_eq!(callback.kind, JavaTypeKind::Interface);
        assert_eq!(callback.extends, vec!["Runnable", "AutoCloseable"]);
        assert_eq!(callback.fields[0].name, "LIMIT");
        assert_eq!(callback.methods[0].name, "call");
        assert_eq!(callback.methods[0].body_start_line, 0);
        let mode = &model.types[3];
        assert_eq!(mode.kind, JavaTypeKind::Enum);
        assert_eq!(mode.methods.len(), 1);
        assert_eq!(mode.methods[0].name, "isFast");
        let point = &model.types[4];
        assert_eq!(point.kind, JavaTypeKind::Record);
        assert_eq!(point.implements, vec!["Comparable<Point>"]);
        assert_eq!(point.methods[0].name, "sum");
        let marker = &model.types[5];
        assert_eq!(marker.kind, JavaTypeKind::Annotation);
        assert_eq!(marker.methods[0].name, "value");
        assert_eq!(marker.methods[0].return_type.as_deref(), Some("String"));
    }

    #[test]
    fn parses_strings_text_blocks_and_concatenation() {
        let source = r#"
public class Strings {
    String a = "hello\nworld";
    String b = "part one " + "part two";
    String c = "first" + " " + "third";
    String escaped = "quote \" brace { } // not comment";
    String block = """
            CREATE TABLE users (
                id INTEGER PRIMARY KEY,
                name TEXT
            )
            """;
    char brace = '{';
}
"#;
        let model = parse_java_source("Strings.java", source).unwrap();
        let ty = &model.types[0];
        assert_eq!(ty.fields.len(), 6);
        assert_eq!(ty.fields[0].name, "a");
        assert_eq!(ty.fields[1].name, "b");
        assert_eq!(ty.fields[5].ty, "char");

        let values: Vec<(&str, u32)> = model
            .string_literals
            .iter()
            .map(|s| (s.value.as_str(), s.line))
            .collect();
        assert_eq!(values.len(), 5);
        assert_eq!(values[0], ("hello\nworld", 3));
        assert_eq!(values[1], ("part one part two", 4));
        assert_eq!(values[2], ("first third", 5));
        assert_eq!(values[3], ("quote \" brace { } // not comment", 6));
        assert!(
            values[4]
                .0
                .starts_with("CREATE TABLE users (\n    id INTEGER PRIMARY KEY,")
        );
        assert!(values[4].0.trim_end().ends_with("name TEXT\n)"));
        assert_eq!(values[4].1, 7);
    }

    #[test]
    fn comments_and_literals_do_not_create_structure() {
        let source = r#"
// class Fake { void nope() {} }
/* public class AlsoFake {
    void hidden() {}
} */
/** Javadoc with @EventHandler and class Ghost */
public class Real {
    String text = "class NotReal { }";
    void work() {
        // }
        String x = "}";
        char c = '}';
    }
    int after = 1;
}
"#;
        let model = parse_java_source("Real.java", source).unwrap();
        assert_eq!(model.types.len(), 1);
        let ty = &model.types[0];
        assert_eq!(ty.name, "Real");
        assert_eq!(ty.fields.len(), 2);
        assert_eq!(ty.fields[1].name, "after");
        assert_eq!(ty.methods.len(), 1);
        assert_eq!(ty.methods[0].name, "work");
        assert_eq!(ty.methods[0].body_end_line, 13);
    }

    #[test]
    fn parses_generics_arrays_varargs_and_field_declarators() {
        let source = r#"
public final class Util<T> {
    private static final Map<String, List<Integer>> CACHE = new HashMap<>();
    int a, b = 2;
    private String[] names;
    public <R> List<R> map(List<T> input, String... args) throws Exception {
        return emptyList();
    }
}
"#;
        let model = parse_java_source("Util.java", source).unwrap();
        let ty = &model.types[0];
        assert_eq!(ty.fields.len(), 4);
        assert_eq!(ty.fields[0].name, "CACHE");
        assert_eq!(ty.fields[0].ty, "Map<String, List<Integer>>");
        assert_eq!(ty.fields[1].name, "a");
        assert_eq!(ty.fields[2].name, "b");
        assert_eq!(ty.fields[2].ty, "int");
        assert_eq!(ty.fields[3].ty, "String[]");
        let method = &ty.methods[0];
        assert_eq!(method.name, "map");
        assert_eq!(method.return_type.as_deref(), Some("List<R>"));
        assert_eq!(method.params[0].ty, "List<T>");
        assert_eq!(method.params[1].ty, "String...");
        assert_eq!(method.params[1].name, "args");
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse_java_source("Bad.java", "class Bad { String x = \"unterminated; }").is_err());
        assert!(parse_java_source("Bad.java", "class Bad { /* unterminated").is_err());
        assert!(parse_java_source("Bad.java", "class Bad { void f() { }").is_err());
        assert!(parse_java_source("Bad.java", "class Bad").is_err());
        assert!(parse_java_source("Bad.java", "class { }").is_err());
        assert!(parse_java_source("Bad.java", "wat;").is_err());
    }
}
