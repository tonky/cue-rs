use crate::ast::*;
use crate::token::Token;
use logos::Logos;
use std::ops::Range;
use thiserror::Error;

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    #[error("Unexpected end of file")]
    UnexpectedEof,
    #[error("Unexpected token '{found}' at {span:?}, expected {expected}")]
    UnexpectedToken {
        found: String,
        expected: String,
        span: Range<usize>,
    },
    #[error("Lexer error at {span:?}")]
    LexerError { span: Range<usize> },
    #[error("Unknown escape sequence '{sequence}' at {span:?}")]
    UnknownEscape {
        sequence: String,
        span: Range<usize>,
    },
    #[error("String literal not terminated at {span:?}")]
    UnterminatedString { span: Range<usize> },
    #[error("Interpolation is not supported here, at {span:?}")]
    InterpolationUnsupported { span: Range<usize> },
    #[error("Recursion depth limit exceeded at {span:?}")]
    RecursionDepthExceeded { span: Range<usize> },
    /// A construct the file's language version or experiments do not allow,
    /// worded as upstream words it.
    #[error("{message}")]
    NotAllowed { message: String, span: Range<usize> },
}

impl ParseError {
    /// Formats the error as a rich, rustc-style source code snippet with file, line, col, and caret pointers.
    pub fn format_with_source(&self, source: &str, file_name: Option<&str>) -> String {
        let (span, message) = match self {
            ParseError::UnexpectedEof => {
                let end = source.len();
                (end..end, "unexpected end of file".to_string())
            }
            ParseError::UnexpectedToken {
                found,
                expected,
                span,
            } => (
                span.clone(),
                format!("unexpected token '{found}', expected {expected}"),
            ),
            ParseError::LexerError { span } => {
                (span.clone(), "syntax error: unrecognized token".to_string())
            }
            ParseError::UnknownEscape { sequence, span } => (
                span.clone(),
                format!("unknown escape sequence '{sequence}'"),
            ),
            ParseError::UnterminatedString { span } => {
                (span.clone(), "string literal not terminated".to_string())
            }
            ParseError::InterpolationUnsupported { span } => (
                span.clone(),
                "interpolation is not supported here".to_string(),
            ),
            ParseError::RecursionDepthExceeded { span } => {
                (span.clone(), "recursion depth limit exceeded".to_string())
            }
            ParseError::NotAllowed { message, span } => (span.clone(), message.clone()),
        };

        let mut line_num: usize = 1;
        let mut col_num: usize = 1;
        let mut line_start: usize = 0;

        for (i, ch) in source.char_indices() {
            if i >= span.start {
                break;
            }
            if ch == '\n' {
                line_num += 1;
                col_num = 1;
                line_start = i + 1;
            } else {
                col_num += 1;
            }
        }

        let line_end = source[line_start..]
            .find('\n')
            .map(|pos| line_start + pos)
            .unwrap_or(source.len());

        let line_content = &source[line_start..line_end];
        let file_prefix = file_name.unwrap_or("<input>");

        let caret_indent = " ".repeat(col_num.saturating_sub(1));
        let span_len = span.end.saturating_sub(span.start).max(1);
        let carets = "^".repeat(span_len);

        format!(
            "error: {message}\n  --> {file_prefix}:{line_num}:{col_num}\n   |\n{:4} | {line_content}\n   | {caret_indent}{carets}",
            line_num
        )
    }
}

pub struct Parser<'a> {
    tokens: Vec<(Token, Range<usize>)>,
    /// What stood in the source before `tokens[i]` that the lexer dropped: comments and
    /// blank lines. Index `tokens.len()` holds what came after the last token.
    ///
    /// Reading these out of the gaps between tokens, rather than making comments tokens
    /// of their own, keeps the grammar untouched — nothing has to skip a comment while
    /// peeking — and it is safe because a `//` inside a string literal belongs to that
    /// token and never appears in a gap.
    trivia: Vec<Vec<Trivia>>,
    pos: usize,
    source: &'a str,
    depth: usize,
    /// The language version the file is parsed at, when known.
    language_version: Option<String>,
    /// Which alias spellings this file may use, settled once its attributes
    /// are read.
    alias_syntax: AliasSyntax,
}

/// How a file is parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParseOptions {
    /// The language version of the module the file belongs to (`v0.18.0`).
    /// Unknown, a file may use every alias spelling of every version; known,
    /// it may use only those its version and experiments allow, as upstream.
    pub language_version: Option<String>,
}

impl ParseOptions {
    pub fn at_version(version: impl Into<String>) -> Self {
        Self {
            language_version: Some(version.into()),
        }
    }
}

/// Which alias spellings a file may use. Upstream's `aliasv2` experiment,
/// stable from language v0.18.0 and enabled earlier by `@experiment(aliasv2)`,
/// replaces the `X=` spellings with the postfix `~X` and `~(K,V)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum AliasSyntax {
    /// The language version is unknown: both spellings are read.
    #[default]
    Any,
    /// Before `aliasv2`: only `X=`.
    Prefix,
    /// With `aliasv2`: only `~X` and `~(K,V)`.
    Postfix,
}

const ALIASV2_STABLE: &str = "v0.18.0";

/// Whether semantic version `a` is at least `b`, as upstream compares them: a
/// pre-release sorts before its release. A version that does not parse is
/// older than any that does.
fn version_at_least(a: &str, b: &str) -> bool {
    fn parse(v: &str) -> Option<(u64, u64, u64, bool)> {
        let v = v.strip_prefix('v')?;
        let (core, pre) = match v.split_once(['-', '+']) {
            Some((core, rest)) => (core, !rest.is_empty() && v.as_bytes()[core.len()] == b'-'),
            None => (v, false),
        };
        let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
        let major = parts.next()??;
        let minor = parts.next().flatten().unwrap_or(0);
        let patch = parts.next().flatten().unwrap_or(0);
        Some((major, minor, patch, !pre))
    }
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a >= b,
        (None, _) => false,
        (Some(_), None) => true,
    }
}

const MAX_PARSE_DEPTH: usize = 64;

/// Source text the lexer discards but the formatter has to write back.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Trivia {
    /// The text after the `//`, verbatim, so the comment round-trips as written.
    Comment(String),
    BlankLine,
}

impl Trivia {
    fn into_decl(self) -> Decl {
        match self {
            Trivia::Comment(text) => Decl::Comment(text),
            Trivia::BlankLine => Decl::BlankLine,
        }
    }
}

/// Reads the comments and blank lines out of one gap between two tokens.
///
/// `after_token` is false only for the gap at the very start of the file. It is what
/// tells a comment that documents the next declaration from one trailing the previous
/// one on the same line: the latter belongs to the declaration it follows, which `Decl`
/// has nowhere to put, so it is dropped rather than moved somewhere it would document
/// the wrong thing.
fn scan_trivia(gap: &str, after_token: bool) -> Vec<Trivia> {
    let mut out = Vec::new();
    let mut newlines = 0usize;
    let mut rest = gap;
    let mut first = true;

    while let Some(at) = rest.find("//") {
        newlines += rest[..at].matches('\n').count();
        let end = rest[at..].find('\n').map_or(rest.len(), |n| at + n);
        let same_line = first && after_token && newlines == 0;
        if !same_line {
            if newlines > 1 && (after_token || !out.is_empty()) {
                out.push(Trivia::BlankLine);
            }
            let text = rest[at + 2..end].trim_end_matches('\r');
            out.push(Trivia::Comment(text.to_string()));
        }
        first = false;
        newlines = 0;
        rest = &rest[end..];
    }

    newlines += rest.matches('\n').count();
    if newlines > 1 && (after_token || !out.is_empty()) {
        out.push(Trivia::BlankLine);
    }
    out
}

/// A keyword standing where an identifier belongs names the field spelled the
/// same way: `in.b`, `a.in`, `for import in x`. Only the six structural
/// keywords qualify; `null`, `true`, and `false` stay literals.
fn keyword_ident_name(token: &Token) -> Option<&'static str> {
    match token {
        Token::KwPackage => Some("package"),
        Token::KwImport => Some("import"),
        Token::KwFor => Some("for"),
        Token::KwIn => Some("in"),
        Token::KwIf => Some("if"),
        Token::KwLet => Some("let"),
        _ => None,
    }
}

impl<'a> Parser<'a> {
    /// Whether the composite just opened keeps its elements on the delimiter's line.
    ///
    /// The gap between the delimiter and the token after it is the whole test: a newline
    /// there is the author writing a block, its absence is the author writing a line. A
    /// newline deeper in belongs to the composite that holds it, which is why
    /// `{b: {` newline `c: 1` newline `}}` keeps its outer braces on one line.
    ///
    /// Call it with the delimiter's own span, before parsing what it encloses — once the
    /// elements are parsed the position has moved past the gap being measured.
    fn struct_form(&self, delimiter: &Range<usize>) -> StructForm {
        if self.opens_inline(delimiter) {
            StructForm::Inline
        } else {
            StructForm::Block
        }
    }

    fn list_form(&self, delimiter: &Range<usize>) -> ListForm {
        if self.opens_inline(delimiter) {
            ListForm::Inline
        } else {
            ListForm::Block
        }
    }

    fn opens_inline(&self, delimiter: &Range<usize>) -> bool {
        self.tokens.get(self.pos).is_none_or(|(_, next)| {
            !self
                .source
                .get(delimiter.end..next.start)
                .unwrap_or_default()
                .contains('\n')
        })
    }

    pub fn new(source: &'a str) -> Result<Self, ParseError> {
        let mut lexer = Token::lexer(source);
        let mut raw_tokens = Vec::new();

        while let Some(token_res) = lexer.next() {
            let span = lexer.span();
            match token_res {
                Ok(tok) => raw_tokens.push((tok, span)),
                Err(_) => return Err(ParseError::LexerError { span }),
            }
        }

        let mut tokens = Vec::with_capacity(raw_tokens.len() * 2);
        let mut trivia: Vec<Vec<Trivia>> = Vec::with_capacity(tokens.capacity() + 1);
        let mut gap_start = 0usize;
        for i in 0..raw_tokens.len() {
            let (ref tok, ref span) = raw_tokens[i];
            trivia.push(scan_trivia(&source[gap_start..span.start], i > 0));
            tokens.push((tok.clone(), span.clone()));
            gap_start = span.end;

            if i + 1 < raw_tokens.len() {
                let next_span = &raw_tokens[i + 1].1;
                if span.end < next_span.start {
                    let inter_slice = &source[span.end..next_span.start];
                    let next_tok = &raw_tokens[i + 1].0;
                    if inter_slice.contains('\n')
                        && Self::can_end_statement(tok)
                        && next_tok != &Token::Colon
                    {
                        // The synthetic separator stands where the newline was, so it
                        // carries no trivia of its own; the gap belongs to the token the
                        // separator precedes.
                        trivia.push(Vec::new());
                        tokens.push((Token::Comma, span.end..span.end));
                    }
                }
            }
        }
        trivia.push(scan_trivia(&source[gap_start..], !raw_tokens.is_empty()));

        Ok(Self {
            tokens,
            trivia,
            pos: 0,
            source,
            depth: 0,
            language_version: None,
            alias_syntax: AliasSyntax::Any,
        })
    }

    fn can_end_statement(tok: &Token) -> bool {
        matches!(
            tok,
            Token::Ident(_)
                | Token::DefIdent(_)
                | Token::HiddenIdent(_)
                | Token::HiddenDefIdent(_)
                | Token::Number(_)
                | Token::StringLit(_)
                | Token::BytesLit(_)
                | Token::KwTrue
                | Token::KwFalse
                | Token::KwNull
                | Token::Top
                | Token::Bottom
                | Token::RParen
                | Token::RBracket
                | Token::RBrace
                | Token::Question
                | Token::Attribute(_)
                | Token::Ellipsis
        )
    }

    /// A parser for a file at the given options.
    pub fn with_options(source: &'a str, options: &ParseOptions) -> Result<Self, ParseError> {
        let mut parser = Self::new(source)?;
        parser.language_version = options.language_version.clone();
        Ok(parser)
    }

    /// The alias spellings a file with these header declarations may use.
    fn settle_alias_syntax(&mut self, header: &[Decl]) {
        let experiment = header.iter().any(|decl| {
            matches!(decl, Decl::Attribute(attr) if attr.name == "experiment"
                && attr.body.split(',').any(|name| name.trim().eq_ignore_ascii_case("aliasv2")))
        });
        self.alias_syntax = match &self.language_version {
            _ if experiment => AliasSyntax::Postfix,
            Some(version) if version_at_least(version, ALIASV2_STABLE) => AliasSyntax::Postfix,
            Some(_) => AliasSyntax::Prefix,
            None => AliasSyntax::Any,
        };
    }

    /// An `X=` alias at `span`, refused where `aliasv2` is on.
    fn check_prefix_alias(&self, span: Range<usize>) -> Result<(), ParseError> {
        if self.alias_syntax == AliasSyntax::Postfix {
            return Err(ParseError::NotAllowed {
                message: "old-style alias syntax (=) is not allowed with @experiment(aliasv2); use postfix syntax (~X or ~(K,V))".to_string(),
                span,
            });
        }
        Ok(())
    }

    /// A postfix alias at `span`, refused where `aliasv2` is off.
    fn check_postfix_alias(&self, span: Range<usize>) -> Result<(), ParseError> {
        if self.alias_syntax == AliasSyntax::Prefix {
            return Err(ParseError::NotAllowed {
                message: "postfix alias syntax requires @experiment(aliasv2)".to_string(),
                span,
            });
        }
        Ok(())
    }

    /// The span of the token `offset` places ahead.
    fn span_at(&self, offset: usize) -> Range<usize> {
        self.tokens
            .get(self.pos + offset)
            .map_or(self.source.len()..self.source.len(), |(_, span)| {
                span.clone()
            })
    }

    pub fn parse_file(&mut self) -> Result<SourceFile, ParseError> {
        // Whatever stands above `package` — a licence header, typically. It cannot go in
        // `decls`, which the formatter writes after the imports.
        let mut header = Vec::new();
        self.take_trivia(&mut header);
        while header.first() == Some(&Decl::BlankLine) {
            header.remove(0);
        }

        // File-level attributes (`@experiment(...)`) may stand above
        // `package`; they join the header with the licence comments. A
        // newline after one leaves a synthetic separator comma behind.
        while let Some((Token::Attribute(_), _)) = self.tokens.get(self.pos) {
            header.push(self.parse_decl()?);
            while self.match_token(&Token::Comma) {}
        }
        self.settle_alias_syntax(&header);

        let package = self.parse_package_opt()?;
        let imports = self.parse_imports_opt()?;
        let decls = self.parse_decls_until(|p| p.is_eof())?;

        Ok(SourceFile {
            header,
            package,
            imports,
            decls,
        })
    }

    /// Moves whatever the lexer dropped before the current token into `decls`, so a
    /// comment is emitted where it was read. Draining it means a position contributes its
    /// comments once, however many times the parser looks at it.
    fn take_trivia(&mut self, decls: &mut Vec<Decl>) {
        let Some(found) = self.trivia.get_mut(self.pos) else {
            return;
        };
        decls.extend(std::mem::take(found).into_iter().map(Trivia::into_decl));
    }

    /// Reads a `//` comment trailing on the same line after `after_elem`, if no token
    /// precedes it on that line.
    fn trailing_comment_after(&self, after_elem: usize) -> Option<String> {
        let next_start = self
            .tokens
            .get(self.pos)
            .map_or(self.source.len(), |(_, s)| s.start);
        let gap = self.source.get(after_elem..next_start)?;
        let first_line = gap.split('\n').next()?;
        let at = first_line.find("//")?;
        Some(first_line[at + 2..].trim_end_matches('\r').to_string())
    }

    pub fn parse_expr_str(source: &'a str) -> Result<Expr, ParseError> {
        let mut parser = Parser::new(source)?;
        let expr = parser.parse_expr()?;
        if !parser.is_eof() {
            let (tok, span) = parser.peek_token()?;
            return Err(ParseError::UnexpectedToken {
                found: format!("{}", tok),
                expected: "end of expression".to_string(),
                span,
            });
        }
        Ok(expr)
    }

    // --- Helpers ---

    fn is_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos).map(|(t, _)| t)
    }

    fn peek_token(&self) -> Result<(Token, Range<usize>), ParseError> {
        self.tokens
            .get(self.pos)
            .cloned()
            .ok_or(ParseError::UnexpectedEof)
    }

    fn advance(&mut self) -> Result<(Token, Range<usize>), ParseError> {
        let tok = self.peek_token()?;
        self.pos += 1;
        Ok(tok)
    }

    fn match_token(&mut self, expected: &Token) -> bool {
        if let Some(tok) = self.peek()
            && tok == expected
        {
            self.pos += 1;
            return true;
        }
        false
    }

    fn expect(&mut self, expected: Token) -> Result<Range<usize>, ParseError> {
        let (found, span) = self.peek_token()?;
        if found == expected {
            self.pos += 1;
            Ok(span)
        } else {
            Err(ParseError::UnexpectedToken {
                found: format!("{}", found),
                expected: format!("{}", expected),
                span,
            })
        }
    }

    // --- Declarations ---

    fn parse_package_opt(&mut self) -> Result<Option<String>, ParseError> {
        if self.peek() == Some(&Token::KwPackage)
            && let Some((Token::Ident(name), _)) = self.tokens.get(self.pos + 1)
            && !matches!(
                self.tokens.get(self.pos + 2).map(|(t, _)| t),
                Some(Token::Colon | Token::Question | Token::Bang)
            )
        {
            let name = name.clone();
            self.pos += 2;
            self.match_token(&Token::Comma); // optional comma/newline
            return Ok(Some(name));
        }
        Ok(None)
    }

    fn parse_imports_opt(&mut self) -> Result<Vec<ImportDecl>, ParseError> {
        let mut imports = Vec::new();
        while self.peek() == Some(&Token::KwImport) {
            if matches!(
                self.tokens.get(self.pos + 1).map(|(t, _)| t),
                Some(Token::Colon | Token::Question | Token::Bang)
            ) {
                break;
            }
            self.advance()?;
            if self.match_token(&Token::LParen) {
                while !self.match_token(&Token::RParen) && !self.is_eof() {
                    imports.push(self.parse_import_spec()?);
                    self.match_token(&Token::Comma);
                }
            } else {
                imports.push(self.parse_import_spec()?);
                self.match_token(&Token::Comma);
            }
        }
        Ok(imports)
    }

    fn parse_import_spec(&mut self) -> Result<ImportDecl, ParseError> {
        let (tok, span) = self.advance()?;
        match tok {
            Token::StringLit(path) => {
                let decoded = decode_string(path, span.clone())?;
                Ok(ImportDecl {
                    path: crate::import_path::PackagePath::new(decoded).map_err(|error| {
                        ParseError::UnexpectedToken {
                            found: error.to_string(),
                            expected: "non-empty import path".to_string(),
                            span,
                        }
                    })?,
                    alias: None,
                })
            }
            Token::Ident(alias) => {
                let (path_tok, path_span) = self.advance()?;
                if let Token::StringLit(path) = path_tok {
                    let decoded = decode_string(path, path_span.clone())?;
                    Ok(ImportDecl {
                        path: crate::import_path::PackagePath::new(decoded).map_err(|error| {
                            ParseError::UnexpectedToken {
                                found: error.to_string(),
                                expected: "non-empty import path".to_string(),
                                span: path_span,
                            }
                        })?,
                        alias: Some(crate::import_path::ImportAlias::new(alias).map_err(
                            |error| ParseError::UnexpectedToken {
                                found: error.to_string(),
                                expected: "non-empty import alias".to_string(),
                                span,
                            },
                        )?),
                    })
                } else {
                    Err(ParseError::UnexpectedToken {
                        found: format!("{}", path_tok),
                        expected: "import path string".to_string(),
                        span: path_span,
                    })
                }
            }
            _ => Err(ParseError::UnexpectedToken {
                found: format!("{}", tok),
                expected: "import path".to_string(),
                span,
            }),
        }
    }

    fn parse_decls_until<F>(&mut self, until: F) -> Result<Vec<Decl>, ParseError>
    where
        F: Fn(&Parser) -> bool,
    {
        let mut decls = Vec::new();
        while !until(self) && !self.is_eof() {
            self.take_trivia(&mut decls);
            // Optional separator commas
            if self.match_token(&Token::Comma) {
                continue;
            }
            decls.push(self.parse_decl()?);
            self.match_token(&Token::Comma);
        }
        // Whatever stands between the last declaration and the `}` or the end of file.
        self.take_trivia(&mut decls);

        // A blank line at either edge is the separation from the brace or the preamble,
        // which the formatter writes itself.
        while decls.first() == Some(&Decl::BlankLine) {
            decls.remove(0);
        }
        while decls.last() == Some(&Decl::BlankLine) {
            decls.pop();
        }
        Ok(decls)
    }

    fn parse_attr_str(raw: &str) -> Attribute {
        if let Some(open) = raw.find('(') {
            let name = raw[1..open].to_string();
            let body = if raw.ends_with(')') {
                raw[open + 1..raw.len() - 1].to_string()
            } else {
                raw[open + 1..].to_string()
            };
            Attribute { name, body }
        } else {
            let name = raw[1..].to_string();
            Attribute {
                name,
                body: String::new(),
            }
        }
    }

    pub fn parse_decl(&mut self) -> Result<Decl, ParseError> {
        // 0. Standalone attribute: `@test(...)`
        if let Some((Token::Attribute(attr_str), _)) = self.tokens.get(self.pos) {
            let attr = Self::parse_attr_str(attr_str);
            self.pos += 1;
            return Ok(Decl::Attribute(attr));
        }

        // 1. Lookahead for Field: `label: ...`, `x = label: ...`, `package: ...`
        if self.is_label_ahead() {
            return self.parse_field_decl();
        }

        // 2. Let clause: `let x = expr`
        if self.match_token(&Token::KwLet) {
            let (tok, span) = self.advance()?;
            let ident = match tok {
                Token::Ident(id)
                | Token::DefIdent(id)
                | Token::HiddenIdent(id)
                | Token::HiddenDefIdent(id) => id,
                Token::Top => "_".to_string(),
                _ => {
                    return Err(ParseError::UnexpectedToken {
                        found: format!("{}", tok),
                        expected: "identifier after let".to_string(),
                        span,
                    });
                }
            };
            self.expect(Token::Equal)?;
            let expr = self.parse_expr()?;
            return Ok(Decl::Let { ident, expr });
        }

        // 3. Ellipsis: `...` or `...string`
        if self.match_token(&Token::Ellipsis) {
            let val = if self.is_eof()
                || matches!(
                    self.peek(),
                    Some(Token::RBrace | Token::RBracket | Token::Comma)
                ) {
                None
            } else {
                Some(self.parse_expr()?)
            };
            return Ok(Decl::Ellipsis(val));
        }

        // 4. For comprehension: `for k, v in src if cond { ... }`
        if self.match_token(&Token::KwFor) {
            return self.parse_for_comprehension();
        }

        // 5. If clause: `if cond { ... }`
        if self.match_token(&Token::KwIf) {
            let cond = self.parse_expr()?;
            return self.parse_comprehension_clauses(ComprehensionClause::If { condition: cond });
        }

        // 6. Alias or Embedding

        // An alias is: `X = expr` (Ident followed by `=`)
        if let Some((Token::Ident(id), _)) = self.tokens.get(self.pos)
            && self.tokens.get(self.pos + 1).map(|(t, _)| t) == Some(&Token::Equal)
        {
            let id = id.clone();
            self.check_prefix_alias(self.span_at(1))?;
            self.pos += 2; // consume ident and '='
            let expr = self.parse_expr()?;
            return Ok(Decl::Alias { ident: id, expr });
        }

        // Otherwise, it's an embedded expression
        let expr = self.parse_expr()?;
        Ok(Decl::Embedding(expr))
    }

    fn is_label_ahead(&self) -> bool {
        let mut idx = self.pos;
        if idx >= self.tokens.len() {
            return false;
        }

        // Optional prefix alias: `X = ...`
        if matches!(&self.tokens[idx].0, Token::Ident(_) | Token::DefIdent(_))
            && idx + 1 < self.tokens.len()
            && self.tokens[idx + 1].0 == Token::Equal
        {
            idx += 2;
            if idx >= self.tokens.len() {
                return false;
            }
        }

        // Dynamic or pattern label: `[expr]:`
        if self.tokens[idx].0 == Token::LBracket {
            let mut depth = 1;
            idx += 1;
            while idx < self.tokens.len() && depth > 0 {
                match &self.tokens[idx].0 {
                    Token::LBracket => depth += 1,
                    Token::RBracket => depth -= 1,
                    _ => {}
                }
                idx += 1;
            }
            if idx < self.tokens.len() && self.tokens[idx].0 == Token::Tilde {
                idx += 1;
                if idx < self.tokens.len() && self.tokens[idx].0 == Token::LParen {
                    let mut p_depth = 1;
                    idx += 1;
                    while idx < self.tokens.len() && p_depth > 0 {
                        match &self.tokens[idx].0 {
                            Token::LParen => p_depth += 1,
                            Token::RParen => p_depth -= 1,
                            _ => {}
                        }
                        idx += 1;
                    }
                } else if idx < self.tokens.len() && matches!(&self.tokens[idx].0, Token::Ident(_))
                {
                    idx += 1;
                }
            }
            if idx < self.tokens.len() {
                if matches!(self.tokens[idx].0, Token::Question | Token::Bang) {
                    idx += 1;
                }
                return idx < self.tokens.len() && self.tokens[idx].0 == Token::Colon;
            }
            return false;
        }

        // Dynamic evaluated label: `(expr):`
        if self.tokens[idx].0 == Token::LParen {
            let mut depth = 1;
            idx += 1;
            while idx < self.tokens.len() && depth > 0 {
                match &self.tokens[idx].0 {
                    Token::LParen => depth += 1,
                    Token::RParen => depth -= 1,
                    _ => {}
                }
                idx += 1;
            }
            if idx < self.tokens.len() && self.tokens[idx].0 == Token::Tilde {
                idx += 1;
                if idx < self.tokens.len() && self.tokens[idx].0 == Token::LParen {
                    let mut p_depth = 1;
                    idx += 1;
                    while idx < self.tokens.len() && p_depth > 0 {
                        match &self.tokens[idx].0 {
                            Token::LParen => p_depth += 1,
                            Token::RParen => p_depth -= 1,
                            _ => {}
                        }
                        idx += 1;
                    }
                } else if idx < self.tokens.len() && matches!(&self.tokens[idx].0, Token::Ident(_))
                {
                    idx += 1;
                }
            }
            if idx < self.tokens.len() {
                if matches!(self.tokens[idx].0, Token::Question | Token::Bang) {
                    idx += 1;
                }
                return idx < self.tokens.len() && self.tokens[idx].0 == Token::Colon;
            }
            return false;
        }

        // Simple label: ident, string, def_ident, keywords
        match &self.tokens[idx].0 {
            Token::Ident(_)
            | Token::DefIdent(_)
            | Token::HiddenIdent(_)
            | Token::HiddenDefIdent(_)
            | Token::StringLit(_)
            | Token::KwPackage
            | Token::KwImport
            | Token::KwFor
            | Token::KwIn
            | Token::KwIf
            | Token::KwLet
            | Token::KwNull
            | Token::KwTrue
            | Token::KwFalse
            | Token::Top => {
                idx += 1;
                if idx < self.tokens.len() && self.tokens[idx].0 == Token::Tilde {
                    idx += 1;
                    if idx < self.tokens.len() && self.tokens[idx].0 == Token::LParen {
                        let mut p_depth = 1;
                        idx += 1;
                        while idx < self.tokens.len() && p_depth > 0 {
                            match &self.tokens[idx].0 {
                                Token::LParen => p_depth += 1,
                                Token::RParen => p_depth -= 1,
                                _ => {}
                            }
                            idx += 1;
                        }
                    } else if idx < self.tokens.len()
                        && matches!(&self.tokens[idx].0, Token::Ident(_))
                    {
                        idx += 1;
                    }
                }
                if idx < self.tokens.len()
                    && (self.tokens[idx].0 == Token::Question || self.tokens[idx].0 == Token::Bang)
                {
                    idx += 1;
                }
                idx < self.tokens.len() && self.tokens[idx].0 == Token::Colon
            }
            _ => false,
        }
    }

    fn parse_field_decl(&mut self) -> Result<Decl, ParseError> {
        if self.depth >= MAX_PARSE_DEPTH {
            let span = self.peek_token().map(|(_, s)| s).unwrap_or(0..0);
            return Err(ParseError::RecursionDepthExceeded { span });
        }
        self.depth += 1;
        let res = self.parse_field_decl_inner();
        self.depth = self.depth.saturating_sub(1);
        res
    }

    fn parse_field_decl_inner(&mut self) -> Result<Decl, ParseError> {
        // Optional prefix alias: `X = ...`
        let mut alias = None;
        if let Some(Token::Ident(name) | Token::DefIdent(name)) = self.peek()
            && self.tokens.get(self.pos + 1).map(|(t, _)| t) == Some(&Token::Equal)
        {
            alias = Some(name.clone());
            self.check_prefix_alias(self.span_at(1))?;
            self.pos += 2;
        }

        // A pattern's label alias: `[K=string]: ...`
        let mut label_alias = None;
        if self.peek() == Some(&Token::LBracket)
            && let Some((Token::Ident(name), _)) = self.tokens.get(self.pos + 1)
            && self.tokens.get(self.pos + 2).map(|(t, _)| t) == Some(&Token::Equal)
        {
            label_alias = Some(name.clone());
            self.check_prefix_alias(self.span_at(2))?;
            self.pos += 3;
            let expr = self.parse_expr()?;
            self.expect(Token::RBracket)?;
            return self.finish_field_decl(alias, label_alias, false, Label::Pattern(expr));
        }

        let label = self.parse_label()?;
        let mut postfix_alias = false;
        if self.peek() == Some(&Token::Tilde) {
            self.check_postfix_alias(self.span_at(0))?;
            self.pos += 1;
            postfix_alias = true;
            if self.match_token(&Token::LParen) {
                let first = self.parse_alias_name()?;
                if self.match_token(&Token::Comma) {
                    label_alias = first;
                    alias = self.parse_alias_name()?;
                } else {
                    alias = first;
                }
                self.expect(Token::RParen)?;
            } else {
                alias = self.parse_alias_name()?;
            }
        }
        self.finish_field_decl(alias, label_alias, postfix_alias, label)
    }

    /// One name of a postfix alias, `_` for none.
    fn parse_alias_name(&mut self) -> Result<Option<String>, ParseError> {
        match self.advance()? {
            (Token::Ident(name), _) => Ok(Some(name)),
            (Token::Top, _) => Ok(None),
            (tok, span) => Err(ParseError::UnexpectedToken {
                found: format!("{tok}"),
                expected: "alias name".to_string(),
                span,
            }),
        }
    }

    fn finish_field_decl(
        &mut self,
        alias: Option<String>,
        label_alias: Option<String>,
        postfix_alias: bool,
        label: Label,
    ) -> Result<Decl, ParseError> {
        let optional = self.match_token(&Token::Question) || self.match_token(&Token::Bang);
        self.expect(Token::Colon)?;

        // Support label syntactic sugar nesting: `a: b: c: 1`
        let mut value_alias = None;
        let value = if self.is_label_ahead() {
            let inner_field = self.parse_field_decl()?;
            Expr::Struct(StructLit {
                decls: vec![inner_field],
                form: StructForm::Path,
            })
        } else {
            // A value alias: `a: X=expr`.
            if let Some((Token::Ident(name), _)) = self.tokens.get(self.pos)
                && self.tokens.get(self.pos + 1).map(|(t, _)| t) == Some(&Token::Equal)
            {
                value_alias = Some(name.clone());
                self.check_prefix_alias(self.span_at(1))?;
                self.pos += 2;
            }
            self.parse_expr()?
        };

        // Parse optional trailing attributes: @tag(val)
        let mut attrs = Vec::new();
        while let Some((Token::Attribute(raw), _)) = self.tokens.get(self.pos) {
            let raw = raw.clone();
            self.pos += 1;
            let (name, body) = if let Some(open) = raw.find('(') {
                let name = raw[1..open].to_string();
                let body = if raw.ends_with(')') {
                    raw[open + 1..raw.len() - 1].to_string()
                } else {
                    raw[open + 1..].to_string()
                };
                (name, body)
            } else {
                let name = raw[1..].to_string();
                (name, String::new())
            };
            attrs.push(Attribute { name, body });
        }

        Ok(Decl::Field(FieldDecl {
            alias,
            label_alias,
            value_alias,
            postfix_alias,
            label,
            optional,
            value,
            attrs,
        }))
    }

    fn parse_label(&mut self) -> Result<Label, ParseError> {
        if self.match_token(&Token::LBracket) {
            let expr = if self.peek() == Some(&Token::KwFor) || self.peek() == Some(&Token::KwIf) {
                self.parse_list_comprehension_body()?
            } else {
                self.parse_expr()?
            };
            self.expect(Token::RBracket)?;
            return Ok(Label::Pattern(expr));
        }

        if self.match_token(&Token::LParen) {
            let expr = self.parse_expr()?;
            self.expect(Token::RParen)?;
            return Ok(Label::Dynamic(expr));
        }

        let (tok, span) = self.advance()?;
        match tok {
            Token::Ident(s) => Ok(Label::Ident(s)),
            Token::DefIdent(s) => Ok(Label::DefIdent(s)),
            Token::HiddenIdent(s) => Ok(Label::HiddenIdent(s)),
            Token::HiddenDefIdent(s) => Ok(Label::HiddenDefIdent(s)),
            Token::KwPackage => Ok(Label::Ident("package".to_string())),
            Token::KwImport => Ok(Label::Ident("import".to_string())),
            Token::KwFor => Ok(Label::Ident("for".to_string())),
            Token::KwIn => Ok(Label::Ident("in".to_string())),
            Token::KwIf => Ok(Label::Ident("if".to_string())),
            Token::KwLet => Ok(Label::Ident("let".to_string())),
            Token::KwNull => Ok(Label::Ident("null".to_string())),
            Token::KwTrue => Ok(Label::Ident("true".to_string())),
            Token::KwFalse => Ok(Label::Ident("false".to_string())),
            Token::Top => Ok(Label::Ident("_".to_string())),
            Token::StringLit(s) => match Self::parse_string_lit(s, span)? {
                // A label holds a name, so the spelling it was written in is not part of
                // it; `#"a"#` and `"a"` label the same field.
                Expr::String(lit) => Ok(Label::String(lit.value)),
                expr => Ok(Label::Dynamic(expr)),
            },
            _ => Err(ParseError::UnexpectedToken {
                found: format!("{}", tok),
                expected: "field label".to_string(),
                span,
            }),
        }
    }

    fn parse_for_vars(&mut self) -> Result<(Option<String>, String), ParseError> {
        let (first_tok, span) = self.advance()?;
        let k_or_v = match first_tok {
            Token::Ident(s) | Token::DefIdent(s) | Token::HiddenIdent(s) => s,
            tok if keyword_ident_name(&tok).is_some() => tok.to_string(),
            Token::Top => "_".to_string(),
            _ => {
                return Err(ParseError::UnexpectedToken {
                    found: format!("{first_tok}"),
                    expected: "identifier in for-loop".to_string(),
                    span,
                });
            }
        };

        if self.match_token(&Token::Comma) {
            let (val_tok, val_span) = self.advance()?;
            let v = match val_tok {
                Token::Ident(s) | Token::DefIdent(s) | Token::HiddenIdent(s) => s,
                tok if keyword_ident_name(&tok).is_some() => tok.to_string(),
                Token::Top => "_".to_string(),
                _ => {
                    return Err(ParseError::UnexpectedToken {
                        found: format!("{val_tok}"),
                        expected: "value identifier in for-loop".to_string(),
                        span: val_span,
                    });
                }
            };
            Ok((Some(k_or_v), v))
        } else {
            Ok((None, k_or_v))
        }
    }

    fn parse_for_comprehension(&mut self) -> Result<Decl, ParseError> {
        let (key, val) = self.parse_for_vars()?;
        self.expect(Token::KwIn)?;
        let source = self.parse_expr()?;
        self.parse_comprehension_clauses(ComprehensionClause::For {
            key,
            value: val,
            source,
        })
    }

    fn parse_comprehension_clauses(
        &mut self,
        first_clause: ComprehensionClause,
    ) -> Result<Decl, ParseError> {
        let mut clauses = vec![first_clause];

        while !self.is_eof() {
            self.match_token(&Token::Comma);
            if self.peek() == Some(&Token::LBrace) {
                break;
            }
            if self.match_token(&Token::KwFor) {
                let (key, val) = self.parse_for_vars()?;
                self.expect(Token::KwIn)?;
                let source = self.parse_expr()?;
                clauses.push(ComprehensionClause::For {
                    key,
                    value: val,
                    source,
                });
            } else if self.match_token(&Token::KwIf) {
                let condition = self.parse_expr()?;
                clauses.push(ComprehensionClause::If { condition });
            } else if self.match_token(&Token::KwLet) {
                let (tok, span) = self.advance()?;
                let ident = match tok {
                    Token::Ident(id)
                    | Token::DefIdent(id)
                    | Token::HiddenIdent(id)
                    | Token::HiddenDefIdent(id) => id,
                    _ => {
                        return Err(ParseError::UnexpectedToken {
                            found: format!("{tok}"),
                            expected: "identifier after let".to_string(),
                            span,
                        });
                    }
                };
                self.expect(Token::Equal)?;
                let expr = self.parse_expr()?;
                clauses.push(ComprehensionClause::Let { ident, expr });
            } else {
                break;
            }
        }

        self.match_token(&Token::Comma);
        let open = self.expect(Token::LBrace)?;
        let form = self.struct_form(&open);
        let decls = self.parse_decls_until(|p| p.peek() == Some(&Token::RBrace))?;
        self.expect(Token::RBrace)?;

        Ok(Decl::Comprehension(ComprehensionDecl {
            clauses,
            struct_lit: StructLit { decls, form },
        }))
    }

    /// Parse a list comprehension body: `for x in src if x > 1 { x * 10 }`
    pub fn parse_list_comprehension_body(&mut self) -> Result<Expr, ParseError> {
        let mut clauses = Vec::new();

        while self.peek() == Some(&Token::KwFor)
            || self.peek() == Some(&Token::KwIf)
            || self.peek() == Some(&Token::KwLet)
        {
            if self.match_token(&Token::KwFor) {
                let (key, val) = self.parse_for_vars()?;
                self.expect(Token::KwIn)?;
                let source = self.parse_expr()?;
                clauses.push(ComprehensionClause::For {
                    key,
                    value: val,
                    source,
                });
            } else if self.match_token(&Token::KwIf) {
                let condition = self.parse_expr()?;
                clauses.push(ComprehensionClause::If { condition });
            } else if self.match_token(&Token::KwLet) {
                let (tok, span) = self.advance()?;
                let ident = match tok {
                    Token::Ident(id)
                    | Token::DefIdent(id)
                    | Token::HiddenIdent(id)
                    | Token::HiddenDefIdent(id) => id,
                    _ => {
                        return Err(ParseError::UnexpectedToken {
                            found: format!("{tok}"),
                            expected: "identifier after let".to_string(),
                            span,
                        });
                    }
                };
                self.expect(Token::Equal)?;
                let expr = self.parse_expr()?;
                clauses.push(ComprehensionClause::Let { ident, expr });
            } else {
                break;
            }
            self.match_token(&Token::Comma);
        }

        let open = self.peek_token().map(|(_, span)| span).unwrap_or_default();
        let expr = if self.match_token(&Token::LBrace) {
            if self.peek() == Some(&Token::RBrace) {
                // An empty struct body: `[for y in src {}]`.
                self.expect(Token::RBrace)?;
                Expr::Struct(StructLit {
                    decls: Vec::new(),
                    form: self.struct_form(&open),
                })
            } else if self.is_label_ahead() || self.peek() == Some(&Token::KwLet) {
                // A `let` opens declarations too, but `name = ...` has no
                // colon for `is_label_ahead` to find.
                let form = self.struct_form(&open);
                let decls = self.parse_decls_until(|p| p.peek() == Some(&Token::RBrace))?;
                self.expect(Token::RBrace)?;
                Expr::Struct(StructLit { decls, form })
            } else {
                let inner_expr = self.parse_expr()?;
                self.match_token(&Token::Comma);
                self.expect(Token::RBrace)?;
                inner_expr
            }
        } else {
            self.parse_expr()?
        };

        Ok(Expr::ListComp(ListComprehension {
            clauses,
            expr: Box::new(expr),
        }))
    }

    // --- Expressions (Pratt Precedence) ---

    pub fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        if self.depth >= MAX_PARSE_DEPTH {
            let span = self.peek_token().map(|(_, s)| s).unwrap_or(0..0);
            return Err(ParseError::RecursionDepthExceeded { span });
        }
        self.depth += 1;
        let res = self.parse_disjunction();
        self.depth = self.depth.saturating_sub(1);
        res
    }

    /// `*` is a unary operator like any other, binding tighter than `&`, so
    /// `*a & b | c` is `(*a & b) | c`. A branch that is itself marked (`*a`,
    /// `*(a | b)`) is a default, which takes one mark off it; a mark anywhere
    /// else stays in the tree, where upstream's compiler rejects it.
    fn parse_disjunction(&mut self) -> Result<Expr, ParseError> {
        let mut branches = Vec::new();
        let mut on_new_line = false;

        loop {
            let expr = self.parse_unification()?;
            branches.push(DisjunctionBranch {
                default: false,
                expr,
                on_new_line,
            });

            let Some((Token::Pipe, pipe)) = self.tokens.get(self.pos).cloned() else {
                break;
            };
            self.pos += 1;
            on_new_line = !self.opens_inline(&pipe);
        }

        if branches.len() == 1 {
            return Ok(branches.pop().unwrap().expr);
        }
        for branch in &mut branches {
            (branch.expr, branch.default) = match std::mem::replace(&mut branch.expr, Expr::Top) {
                Expr::Unary {
                    op: UnaryOp::Default,
                    expr,
                } => (*expr, true),
                expr => (expr, false),
            };
        }
        Ok(Expr::Disjunction { branches })
    }

    fn parse_unification(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_logical_or()?;
        while self.match_token(&Token::Ampersand) {
            let right = self.parse_logical_or()?;
            left = Expr::Binary {
                op: BinaryOp::Unify,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    // The ladder is the spec's, loosest first: `|`, `&`, `||`, `&&`, the comparisons, `+ -`,
    // `* /`, then the unary operators. The two logical operators bind tighter than
    // unification, so `true || false & false` is `(true || false) & false` — a conflict
    // upstream — and not the `true` that putting them at the top of the ladder made of it.
    fn parse_logical_or(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_logical_and()?;
        while self.match_token(&Token::PipePipe) {
            let right = self.parse_logical_and()?;
            left = Expr::Binary {
                op: BinaryOp::LogicalOr,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_logical_and(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_comparison()?;
        while self.match_token(&Token::AndAnd) {
            let right = self.parse_comparison()?;
            left = Expr::Binary {
                op: BinaryOp::LogicalAnd,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_addition()?;

        while let Some(op) = self.peek_cmp_op() {
            self.pos += 1; // consume op
            let right = self.parse_addition()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn peek_cmp_op(&self) -> Option<BinaryOp> {
        match self.peek()? {
            Token::EqualEqual => Some(BinaryOp::Equal),
            Token::NotEqual => Some(BinaryOp::NotEqual),
            Token::Less => Some(BinaryOp::Less),
            Token::LessEqual => Some(BinaryOp::LessEqual),
            Token::Greater => Some(BinaryOp::Greater),
            Token::GreaterEqual => Some(BinaryOp::GreaterEqual),
            Token::RegexMatch => Some(BinaryOp::RegexMatch),
            Token::RegexNotMatch => Some(BinaryOp::RegexNotMatch),
            _ => None,
        }
    }

    fn parse_addition(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_multiplication()?;
        while let Some(tok) = self.peek() {
            let op = match tok {
                Token::Plus => BinaryOp::Add,
                Token::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_multiplication()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplication(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_unary()?;
        while let Some(tok) = self.peek() {
            let op = match tok {
                Token::Star => BinaryOp::Mul,
                Token::Slash => BinaryOp::Div,
                _ => break,
            };
            self.pos += 1;
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        if let Some(tok) = self.peek() {
            let unary_op = match tok {
                Token::Plus => Some(UnaryOp::Pos),
                Token::Minus => Some(UnaryOp::Neg),
                Token::Bang => Some(UnaryOp::Not),
                Token::Star => Some(UnaryOp::Default),
                Token::Less => Some(UnaryOp::Less),
                Token::LessEqual => Some(UnaryOp::LessEqual),
                Token::Greater => Some(UnaryOp::Greater),
                Token::GreaterEqual => Some(UnaryOp::GreaterEqual),
                Token::EqualEqual => Some(UnaryOp::Equal),
                Token::NotEqual => Some(UnaryOp::NotEqual),
                Token::RegexMatch => Some(UnaryOp::RegexMatch),
                Token::RegexNotMatch => Some(UnaryOp::RegexNotMatch),
                _ => None,
            };

            if let Some(op) = unary_op {
                self.pos += 1;
                let expr = self.parse_unary()?;
                return Ok(Expr::Unary {
                    op,
                    expr: Box::new(expr),
                });
            }
        }

        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;

        loop {
            if self.match_token(&Token::Dot) {
                // Selector
                let (tok, span) = self.advance()?;
                let field = match &tok {
                    Token::Ident(field) => Some(SelectorField::Ident(field.clone())),
                    Token::DefIdent(field) => Some(SelectorField::DefIdent(field.clone())),
                    Token::HiddenIdent(field) => Some(SelectorField::HiddenIdent(field.clone())),
                    Token::HiddenDefIdent(field) => {
                        Some(SelectorField::HiddenDefIdent(field.clone()))
                    }
                    // Quoted, the name is a regular field whatever it spells.
                    Token::StringLit(field) => Some(SelectorField::String(decode_string(
                        field.clone(),
                        span.clone(),
                    )?)),
                    tok => keyword_ident_name(tok).map(|_| SelectorField::Ident(tok.to_string())),
                };
                match field {
                    Some(field) => {
                        expr = Expr::Selector {
                            expr: Box::new(expr),
                            field,
                        };
                    }
                    _ => {
                        return Err(ParseError::UnexpectedToken {
                            found: format!("{}", tok),
                            expected: "field selector name".to_string(),
                            span,
                        });
                    }
                }
            } else if self.match_token(&Token::LBracket) {
                // Index or Slice
                let low = if self.peek() == Some(&Token::Colon) {
                    None
                } else {
                    Some(Box::new(self.parse_expr()?))
                };

                if self.match_token(&Token::Colon) {
                    let high = if self.peek() == Some(&Token::RBracket) {
                        None
                    } else {
                        Some(Box::new(self.parse_expr()?))
                    };
                    self.expect(Token::RBracket)?;
                    expr = Expr::Slice {
                        expr: Box::new(expr),
                        low,
                        high,
                    };
                } else {
                    self.expect(Token::RBracket)?;
                    expr = Expr::Index {
                        expr: Box::new(expr),
                        index: low.unwrap(),
                    };
                }
            } else if self.match_token(&Token::LParen) {
                // Function call
                let mut args = Vec::new();
                while !self.match_token(&Token::RParen) && !self.is_eof() {
                    args.push(self.parse_expr()?);
                    self.match_token(&Token::Comma);
                }
                expr = Expr::Call {
                    func: Box::new(expr),
                    args,
                };
            } else if self.peek() == Some(&Token::Ellipsis) {
                // Postfix spread `expr...`. Only inline: an `...` on its own
                // line is the struct openness marker, parsed as a Decl.
                let inline = match (
                    self.tokens.get(self.pos.saturating_sub(1)),
                    self.peek_token(),
                ) {
                    (Some((_, prev)), Ok((_, span))) => !self
                        .source
                        .get(prev.end..span.start)
                        .unwrap_or_default()
                        .contains('\n'),
                    _ => true,
                };
                if !inline {
                    break;
                }
                self.pos += 1;
                expr = Expr::Spread {
                    expr: Box::new(expr),
                };
            } else {
                break;
            }
        }

        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let (tok, span) = self.advance()?;
        match tok {
            Token::Bottom => Ok(Expr::Bottom),
            Token::Top => Ok(Expr::Top),
            Token::KwNull => Ok(Expr::Null),
            Token::KwTrue => Ok(Expr::Bool(true)),
            Token::KwFalse => Ok(Expr::Bool(false)),
            Token::Number(n) => Ok(Expr::Number(crate::number::NumberLit::parse(n).map_err(
                |error| ParseError::UnexpectedToken {
                    found: error.to_string(),
                    expected: "numeric literal".to_string(),
                    span,
                },
            )?)),
            Token::StringLit(s) => Self::parse_string_lit(s, span),
            // Bytes hold octets, not text; cue-rs does not interpolate them, and
            // `Decoder::escape` says so rather than dropping the `\(` silently.
            Token::BytesLit(raw) => {
                let decoder = Decoder::new(&raw, span, '\'');
                let text = decoder.layout_stripped(&raw)?;
                Ok(Expr::Bytes(BytesLit {
                    value: decoder.unescape_bytes(&text, 0)?,
                    form: raw.form,
                }))
            }
            Token::Ident(id) => Ok(Expr::Ident(id)),
            Token::DefIdent(id) => Ok(Expr::DefIdent(id)),
            Token::HiddenIdent(id) => Ok(Expr::HiddenIdent(id)),
            Token::HiddenDefIdent(id) => Ok(Expr::HiddenDefIdent(id)),
            tok if keyword_ident_name(&tok).is_some() => Ok(Expr::Ident(tok.to_string())),
            Token::LBrace => {
                let form = self.struct_form(&span);
                let decls = self.parse_decls_until(|p| p.peek() == Some(&Token::RBrace))?;
                self.expect(Token::RBrace)?;
                Ok(Expr::Struct(StructLit { decls, form }))
            }
            Token::LBracket => {
                let form = self.list_form(&span);
                let mut elements = Vec::new();
                let mut element_trivia = Vec::new();
                let mut trailing_trivia = Vec::new();
                let mut ellipsis = None;
                let mut open = false;
                let mut pending = Vec::new();

                while self.peek() != Some(&Token::RBracket) && !self.is_eof() {
                    self.take_trivia(&mut pending);
                    if self.match_token(&Token::Comma) {
                        continue;
                    }
                    if self.peek() == Some(&Token::RBracket) || self.is_eof() {
                        break;
                    }
                    if self.match_token(&Token::Ellipsis) {
                        trailing_trivia.append(&mut pending);
                        let elem_type = if self.peek() == Some(&Token::RBracket) {
                            None
                        } else {
                            Some(Box::new(self.parse_expr()?))
                        };
                        ellipsis = elem_type;
                        open = true;
                        while self.match_token(&Token::Comma) {}
                        break;
                    }
                    let elem = if self.peek() == Some(&Token::KwFor)
                        || self.peek() == Some(&Token::KwIf)
                    {
                        self.parse_list_comprehension_body()?
                    } else {
                        self.parse_expr()?
                    };
                    let mut after_elem = self.tokens[self.pos - 1].1.end;
                    while self.match_token(&Token::Comma) {
                        let comma_span = &self.tokens[self.pos - 1].1;
                        if comma_span.start < comma_span.end {
                            after_elem = comma_span.end;
                        }
                    }
                    let trailing = self.trailing_comment_after(after_elem);
                    if elements.is_empty() {
                        while pending.first() == Some(&Decl::BlankLine) {
                            pending.remove(0);
                        }
                    }
                    elements.push(elem);
                    element_trivia.push(ListElementTrivia {
                        leading: std::mem::take(&mut pending),
                        trailing,
                    });
                }
                self.take_trivia(&mut pending);
                trailing_trivia.append(&mut pending);
                if elements.is_empty() {
                    while trailing_trivia.first() == Some(&Decl::BlankLine) {
                        trailing_trivia.remove(0);
                    }
                }
                while trailing_trivia.last() == Some(&Decl::BlankLine) {
                    trailing_trivia.pop();
                }
                self.expect(Token::RBracket)?;
                // A comprehension is always an element of its list, even when it is the
                // only one: `[[for x in s {x}]]` is a list holding one list, and the
                // comprehension's yields are spliced into the brackets around it, never
                // into an enclosing list.
                Ok(Expr::List(ListLit {
                    elements,
                    ellipsis,
                    open,
                    form,
                    element_trivia,
                    trailing_trivia,
                }))
            }
            Token::LParen => {
                let expr = self.parse_expr()?;
                self.expect(Token::RParen)?;
                Ok(expr)
            }
            _ => Err(ParseError::UnexpectedToken {
                found: format!("{}", tok),
                expected: "primary expression (literal, identifier, struct, or list)".to_string(),
                span,
            }),
        }
    }

    /// Turns a literal as it was written into the expression it denotes.
    ///
    /// Three decisions, in the order CUE applies them: a block literal loses its layout,
    /// escapes are resolved under whatever guard the form declares, and `\(…)` splits the
    /// result into interpolation parts. The form travels into the AST so the formatter
    /// can write the literal back in the spelling it was read in.
    fn parse_string_lit(
        raw: crate::token::RawString,
        span: Range<usize>,
    ) -> Result<Expr, ParseError> {
        let decoder = Decoder::new(&raw, span, '"');
        let text = decoder.layout_stripped(&raw)?;
        match decoder.split(&text)? {
            Some(parts) => Ok(Expr::Interpolation {
                parts,
                form: raw.form,
            }),
            None => Ok(Expr::String(StringLit {
                value: decoder.unescape(&text, 0)?,
                form: raw.form,
            })),
        }
    }
}

/// Decodes one literal: the escape rules it is read under, and where to point when one of
/// them is broken.
///
/// The rules differ by delimiter — `\"` is a string escape and `\'` a bytes one, and the
/// byte-oriented `\xHH` and `\OOO` are bytes-only — so the quote is part of the decoder
/// rather than a parameter threaded through every call.
struct Decoder {
    hashes: usize,
    block: bool,
    quote: char,
    at: LiteralAt,
}

/// Maps an offset inside a literal's text back to a position in the source.
struct LiteralAt {
    /// Where the literal's text begins, when its offsets still line up with the source. A
    /// block literal has had its indentation stripped, so they no longer do, and the
    /// whole literal is pointed at instead.
    body: Option<usize>,
    whole: Range<usize>,
}

impl LiteralAt {
    fn at(&self, offset: usize, len: usize) -> Range<usize> {
        match self.body {
            Some(body) => body + offset..body + offset + len,
            None => self.whole.clone(),
        }
    }
}

impl Decoder {
    fn new(raw: &crate::token::RawString, span: Range<usize>, quote: char) -> Self {
        let block = raw.form.is_block();
        // `#`* then one quote, or three of them for a block literal.
        let opener = raw.form.hashes() + if block { 3 } else { 1 };
        Self {
            hashes: raw.form.hashes(),
            block,
            quote,
            at: LiteralAt {
                body: (!block).then_some(span.start + opener),
                whole: span,
            },
        }
    }

    /// The literal's text with a block literal's layout removed — and a refusal for a
    /// single-line literal that runs past the end of its line, which is how upstream
    /// reads one whose closing delimiter is missing.
    fn layout_stripped(&self, raw: &crate::token::RawString) -> Result<String, ParseError> {
        if self.block {
            return Ok(dedent_block(&raw.text));
        }
        match crate::token::breaks_line(&raw.text, self.hashes) {
            true => Err(ParseError::UnterminatedString {
                span: self.at.whole.clone(),
            }),
            false => Ok(raw.text.clone()),
        }
    }

    /// Resolves escape sequences under the form's guard.
    ///
    /// With no guard this is the ordinary `"…"` escape set. With one, an escape is spelled
    /// `\#n`, so a bare `\n` stays two characters — which is what makes `#"C:\new"#` the
    /// path it looks like rather than one with a newline in it.
    ///
    /// `base` is where `s` begins within the literal's text, so a fragment taken from
    /// between two interpolations still reports the right position.
    fn unescape(&self, s: &str, base: usize) -> Result<String, ParseError> {
        // Text escapes produce Unicode scalars; byte-only escapes are rejected
        // by escape() for a double-quoted literal.
        Ok(String::from_utf8(self.unescape_bytes(s, base)?).expect("text escapes preserve UTF-8"))
    }

    fn unescape_bytes(&self, s: &str, base: usize) -> Result<Vec<u8>, ParseError> {
        let guard = "#".repeat(self.hashes);
        let mut out = Vec::with_capacity(s.len());
        let mut rest = s;
        let mut consumed = 0usize;

        while let Some(found) = rest.find('\\') {
            out.extend_from_slice(&rest.as_bytes()[..found]);
            let after = &rest[found + 1..];
            let Some(body) = after.strip_prefix(guard.as_str()) else {
                // A backslash not carrying the guard is text, and does not consume what
                // follows it.
                out.push(b'\\');
                consumed += found + 1;
                rest = after;
                continue;
            };
            let (decoded, width) = self.escape(body, base + consumed + found)?;
            if self.quote == '\'' && matches!(body.as_bytes().first(), Some(b'x' | b'0'..=b'7')) {
                out.push(decoded as u8);
            } else {
                let mut bytes = [0; 4];
                out.extend_from_slice(decoded.encode_utf8(&mut bytes).as_bytes());
            }
            consumed += found + 1 + guard.len() + width;
            rest = &body[width..];
        }
        out.extend_from_slice(rest.as_bytes());
        Ok(out)
    }

    /// One escape sequence, given the text after the backslash and its guard: the
    /// character it denotes, and how much of that text it used.
    ///
    /// The set is CUE's, confirmed against upstream v0.16.1 on 2026-09-22: `\a \b \f \n
    /// \r \t \v \\ \/`, the delimiter's own quote, and `\uHHHH` / `\UHHHHHHHH` in either
    /// kind of literal; `\xHH` and `\OOO` in a bytes literal only. There is no `\0` — a
    /// digit opens an octal escape, which takes three.
    fn escape(&self, body: &str, at: usize) -> Result<(char, usize), ParseError> {
        let bytes = self.quote == '\'';
        let one = |c: char| Ok((c, 1));
        match body.chars().next() {
            Some('a') => one('\u{7}'),
            Some('b') => one('\u{8}'),
            Some('f') => one('\u{c}'),
            Some('n') => one('\n'),
            Some('r') => one('\r'),
            Some('t') => one('\t'),
            Some('v') => one('\u{b}'),
            Some('\\') => one('\\'),
            Some('/') => one('/'),
            Some(q) if q == self.quote => one(q),
            Some('u') => self.code_point(body, 4, at),
            Some('U') => self.code_point(body, 8, at),
            Some('x') if bytes => self.code_point(body, 2, at),
            Some(d) if bytes && d.is_digit(8) => self.octal(body, at),
            // Reached only where a literal cannot hold interpolation — a bytes literal,
            // an import path, a selector. `split` takes it out of a string first.
            Some('(') => Err(ParseError::InterpolationUnsupported {
                span: self.at.at(at, 2 + self.hashes),
            }),
            _ => Err(self.unknown(body, at)),
        }
    }

    /// `\uHHHH`, `\UHHHHHHHH` or `\xHH`: the marker, then exactly that many hex digits.
    fn code_point(
        &self,
        body: &str,
        digits: usize,
        at: usize,
    ) -> Result<(char, usize), ParseError> {
        body.get(1..1 + digits)
            .filter(|h| h.chars().all(|c| c.is_ascii_hexdigit()))
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .and_then(char::from_u32)
            .map(|c| (c, 1 + digits))
            .ok_or_else(|| self.malformed(body, 1 + digits, at))
    }

    /// `\OOO`: exactly three octal digits, one byte.
    fn octal(&self, body: &str, at: usize) -> Result<(char, usize), ParseError> {
        body.get(..3)
            .filter(|d| d.chars().all(|c| c.is_digit(8)))
            .and_then(|d| u8::from_str_radix(d, 8).ok())
            .map(|b| (char::from(b), 3))
            .ok_or_else(|| self.malformed(body, 3, at))
    }

    /// An escape whose marker is right and whose digits are not.
    fn malformed(&self, body: &str, width: usize, at: usize) -> ParseError {
        self.rejected(body.get(..width).unwrap_or(body), at)
    }

    fn unknown(&self, body: &str, at: usize) -> ParseError {
        let width = body.chars().next().map_or(0, char::len_utf8);
        self.rejected(&body[..width], at)
    }

    fn rejected(&self, tail: &str, at: usize) -> ParseError {
        let sequence = format!("\\{}{tail}", "#".repeat(self.hashes));
        let len = sequence.chars().count();
        ParseError::UnknownEscape {
            sequence,
            span: self.at.at(at, len),
        }
    }

    /// Splits a literal into its literal and `\(…)` parts, or `None` when it holds no
    /// interpolation at all.
    ///
    /// The scan steps over escapes rather than searching for `\(`, so `"a\\(b"` is the two
    /// characters `a\` followed by `(b` and not an interpolation — a distinction the
    /// previous `contains(r"\(")` test could not make, and which made it emit the prefix
    /// three times over.
    fn split(&self, text: &str) -> Result<Option<Vec<InterpolationPart>>, ParseError> {
        let guard = "#".repeat(self.hashes);
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut lit_at = 0usize;
        let mut rest = text;
        let mut consumed = 0usize;

        while let Some(found) = rest.find('\\') {
            lit.push_str(&rest[..found]);
            let after = &rest[found + 1..];
            let Some(body) = after.strip_prefix(guard.as_str()) else {
                lit.push('\\');
                consumed += found + 1;
                rest = after;
                continue;
            };
            if !body.starts_with('(') {
                // An escape, carried through as written: `unescape` resolves it — or
                // rejects it — once the literal run is complete.
                let width = body.chars().next().map_or(0, char::len_utf8);
                lit.push('\\');
                lit.push_str(&guard);
                lit.push_str(&body[..width]);
                consumed += found + 1 + guard.len() + width;
                rest = &body[width..];
                continue;
            }

            if !lit.is_empty() {
                parts.push(InterpolationPart::Lit(self.unescape(&lit, lit_at)?));
                lit.clear();
            }
            let inner = &body[1..];
            let close = crate::token::interpolation_end(inner).ok_or(ParseError::UnexpectedEof)?;
            parts.push(InterpolationPart::Expr(Box::new(Parser::parse_expr_str(
                &inner[..close],
            )?)));
            consumed += found + 1 + guard.len() + 1 + close + 1;
            lit_at = consumed;
            rest = &inner[close + 1..];
        }
        lit.push_str(rest);

        if parts.is_empty() {
            return Ok(None);
        }
        if !lit.is_empty() {
            parts.push(InterpolationPart::Lit(self.unescape(&lit, lit_at)?));
        }
        Ok(Some(parts))
    }
}

/// Decodes a literal to the value it denotes, keeping the spelling it was written in.
fn decode_lit(
    raw: crate::token::RawString,
    span: Range<usize>,
    quote: char,
) -> Result<StringLit, ParseError> {
    let decoder = Decoder::new(&raw, span, quote);
    let text = decoder.layout_stripped(&raw)?;
    Ok(StringLit {
        value: decoder.unescape(&text, 0)?,
        form: raw.form,
    })
}

/// The value alone, for a position that holds a name rather than a literal — an import
/// path, a quoted selector, a field label. `#"a"#` and `"a"` name the same thing.
fn decode_string(raw: crate::token::RawString, span: Range<usize>) -> Result<String, ParseError> {
    Ok(decode_lit(raw, span, '"')?.value)
}

/// Strips a block literal's layout: the newline that follows the opening delimiter, the
/// indentation carried by the line the closing delimiter sits on, and the newline before
/// that line.
///
/// This is what makes `"""` usable for configuration — the value is what was written, not
/// what the surrounding code happened to be indented by. Not doing it is why every
/// `shellHook` and every `files:` entry in an enve project evaluated with a leading blank
/// line and a tab on every line.
fn dedent_block(text: &str) -> String {
    let Some(last) = text.rfind('\n') else {
        return text.to_string();
    };
    let indent = &text[last + 1..];
    let body = text[..last].strip_prefix('\n').unwrap_or(&text[..last]);

    // `split` rather than `lines`, so a value ending in a blank line keeps it.
    body.split('\n')
        .map(|line| line.strip_prefix(indent).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}
