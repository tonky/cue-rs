use serde::{Deserialize, Serialize};

/// Which of CUE's four spellings a string or bytes literal was written in.
///
/// The value alone does not say: a value containing a newline may have been written as a
/// block string or as a `\n` escape, and a value containing a backslash may have been
/// written raw or escaped. Re-emitting therefore needs the spelling, and the parser is the
/// only place that still knows it — which is why the formatter used to turn every block
/// string into an unterminated `"…"` and every `\\.` into the invalid escape `\.`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StringForm {
    /// `"…"` — escapes interpreted.
    Quoted,
    /// `"""` … `"""` — escapes interpreted, and the indentation of the closing delimiter
    /// is stripped from every line, as is the newline after the opening delimiter and the
    /// one before the closing line.
    Block,
    /// `#"…"#` — no escapes, `hashes` of them on each side.
    Raw { hashes: usize },
    /// `#"""` … `"""#` — no escapes, indentation stripped as for [`StringForm::Block`].
    RawBlock { hashes: usize },
}

impl StringForm {
    /// Whether a bare backslash starts an escape.
    ///
    /// A raw form guards its escapes with the same number of `#` as its delimiter, so in
    /// `#"…"#` the two characters `\n` are text and only `\#n` is a newline. That guard
    /// is the whole point of the form: it is how a Windows path or a regex is written
    /// without doubling every backslash.
    pub fn is_raw(self) -> bool {
        matches!(self, Self::Raw { .. } | Self::RawBlock { .. })
    }

    /// Whether the value spans lines and had its indentation stripped.
    pub fn is_block(self) -> bool {
        matches!(self, Self::Block | Self::RawBlock { .. })
    }

    /// How many `#` guard the delimiters.
    pub fn hashes(self) -> usize {
        match self {
            Self::Quoted | Self::Block => 0,
            Self::Raw { hashes } | Self::RawBlock { hashes } => hashes,
        }
    }
}

/// A Unicode string literal: what it means, and how it was written.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StringLit {
    /// The decoded value — escapes resolved, block indentation stripped. This is what
    /// evaluation sees, and it is the same whichever spelling produced it.
    pub value: String,
    pub form: StringForm,
}

impl StringLit {
    /// A plain `"…"` literal holding `value`.
    pub fn quoted(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            form: StringForm::Quoted,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }
}

impl AsRef<str> for StringLit {
    fn as_ref(&self) -> &str {
        &self.value
    }
}

/// A bytes literal can contain arbitrary octets, including invalid UTF-8.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BytesLit {
    pub value: Vec<u8>,
    pub form: StringForm,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceFile {
    /// Comments and blank lines above `package` — a licence header, typically. They
    /// cannot live in `decls`, which comes after the imports, so they have their own
    /// field, shared with file-level attributes (`@experiment(...)`) that also
    /// stand above `package`.
    #[serde(default)]
    pub header: Vec<Decl>,
    pub package: Option<String>,
    pub imports: Vec<ImportDecl>,
    pub decls: Vec<Decl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImportDecl {
    pub path: crate::import_path::PackagePath,
    pub alias: Option<crate::import_path::ImportAlias>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Decl {
    Field(FieldDecl),
    Alias {
        ident: String,
        expr: Expr,
    },
    Let {
        ident: String,
        expr: Expr,
    },
    Embedding(Expr),
    Ellipsis(Option<Expr>),
    Comprehension(ComprehensionDecl),
    Attribute(Attribute),
    /// A `//` comment, carrying the text after the slashes verbatim.
    ///
    /// Comments travel in `decls` (and in [`ListLit`]'s trivia) in source order rather
    /// than hanging off every AST node. Comments between an expression's operands or
    /// trailing a struct declaration on the same line are dropped; `comment_positions.rs`
    /// names each position and its fate.
    Comment(String),
    /// One blank line between declarations. A run of them collapses to this.
    BlankLine,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FieldDecl {
    /// The field alias, `X=label: value` or `label~X: value` (`label~(K,X)`): a
    /// name for this field within the enclosing literal, whatever form the
    /// label takes.
    #[serde(default)]
    pub alias: Option<String>,
    /// The label alias, `label~(K,V): value` or `[K=pattern]: value`: the
    /// field's label as a string.
    #[serde(default)]
    pub label_alias: Option<String>,
    /// The value alias, `label: X=value`: a name for this field within its
    /// own value.
    #[serde(default)]
    pub value_alias: Option<String>,
    /// The aliases were written in postfix form (`~`, `@experiment(aliasv2)`)
    /// rather than with `=`.
    #[serde(default)]
    pub postfix_alias: bool,
    pub label: Label,
    pub optional: bool,
    pub value: Expr,
    pub attrs: Vec<Attribute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Label {
    Ident(String),
    DefIdent(String),
    HiddenIdent(String),
    HiddenDefIdent(String),
    String(String),
    Pattern(Expr),
    Dynamic(Expr),
}

impl Label {
    pub fn name(&self) -> Option<&str> {
        match self {
            Label::Ident(s)
            | Label::DefIdent(s)
            | Label::HiddenIdent(s)
            | Label::HiddenDefIdent(s)
            | Label::String(s) => Some(s.as_str()),
            Label::Pattern(_) | Label::Dynamic(_) => None,
        }
    }

    /// The name an identifier can refer to the field by. Only an identifier label
    /// declares one: a quoted label (`"a": 1`), a dynamic one (`(k): 1`) and a
    /// pattern name a field no reference reaches, upstream as here.
    pub fn ident_name(&self) -> Option<&str> {
        match self {
            Label::Ident(s)
            | Label::DefIdent(s)
            | Label::HiddenIdent(s)
            | Label::HiddenDefIdent(s) => Some(s.as_str()),
            Label::String(_) | Label::Pattern(_) | Label::Dynamic(_) => None,
        }
    }

    pub fn is_definition(&self) -> bool {
        matches!(self, Label::DefIdent(_) | Label::HiddenDefIdent(_))
    }

    pub fn is_hidden(&self) -> bool {
        matches!(self, Label::HiddenIdent(_) | Label::HiddenDefIdent(_))
    }
}

/// The field a selector names, as it was spelled: `a.#e` is the definition
/// and `a."#e"` the regular field named `#e`, as for a field's [`Label`]. A
/// keyword after the dot (`a.if`) is an identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SelectorField {
    Ident(String),
    DefIdent(String),
    HiddenIdent(String),
    HiddenDefIdent(String),
    /// Quoted: a regular field whatever the text spells.
    String(String),
}

impl SelectorField {
    pub fn name(&self) -> &str {
        match self {
            SelectorField::Ident(s)
            | SelectorField::DefIdent(s)
            | SelectorField::HiddenIdent(s)
            | SelectorField::HiddenDefIdent(s)
            | SelectorField::String(s) => s,
        }
    }

    /// `#a` and `_#a`, which live with the definitions.
    pub fn is_definition(&self) -> bool {
        matches!(
            self,
            SelectorField::DefIdent(_) | SelectorField::HiddenDefIdent(_)
        )
    }

    /// `_a`, which lives with the hidden fields.
    pub fn is_hidden(&self) -> bool {
        matches!(self, SelectorField::HiddenIdent(_))
    }
}

/// The field as a diagnostic names it: bare when that spelling selects it,
/// quoted otherwise (`undefined field: "#e"`, as upstream words it).
impl std::fmt::Display for SelectorField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.name();
        let bare = |name: &str| {
            name.starts_with(|c: char| c.is_alphabetic() || c == '$')
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        };
        match self {
            SelectorField::String(name) if !bare(name) => {
                write!(f, "\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
            }
            _ => f.write_str(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComprehensionDecl {
    pub clauses: Vec<ComprehensionClause>,
    pub struct_lit: StructLit,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComprehensionClause {
    For {
        key: Option<String>,
        value: String,
        source: Expr,
    },
    If {
        condition: Expr,
    },
    Let {
        ident: String,
        expr: Expr,
    },
}

/// How a struct was written, so a format can give back the file it read.
///
/// The braces a file shows are not the braces its value has: `a: b: 1`, `a: {b: 1}` and
/// the same field spelled over three lines are one struct. The value cannot say which was
/// written and the parser is the only place that still knows, which is why this is
/// recorded rather than guessed — the same reason [`StringForm`] exists.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StructForm {
    /// `{`, a declaration to a line, `}`. What a synthesised struct takes.
    #[default]
    Block,
    /// `{a: 1, b: 2}` — every declaration on the line the brace opened.
    Inline,
    /// `a: b: 1` — the braces the author never wrote. Always exactly one declaration,
    /// and only honoured while that declaration is a field that can carry the chain.
    Path,
}

/// How a list was written. A list has no path spelling, so it has two forms, not three.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ListForm {
    /// `[`, an element to a line with a trailing comma, `]`.
    #[default]
    Block,
    /// `[1, 2, 3]` — every element on the line the bracket opened.
    Inline,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StructLit {
    pub decls: Vec<Decl>,
    #[serde(default)]
    pub form: StructForm,
}

/// Comments and blank lines before a list element, plus any `//` comment trailing its line.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListElementTrivia {
    /// Comments (`Decl::Comment`) and blank lines (`Decl::BlankLine`) on the lines
    /// above this element.
    #[serde(default)]
    pub leading: Vec<Decl>,
    /// A `//` comment on the same line as the element (after the element or its comma),
    /// carrying the text after `//` verbatim.
    #[serde(default)]
    pub trailing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListLit {
    pub elements: Vec<Expr>,
    /// The type the elements past the written ones take: the `int` of `[...int]`.
    ///
    /// `None` alongside `open` is the bare `[...]`, which is why the two are separate
    /// fields. Folding them into one lost the difference between a list open to anything
    /// and a list closed at nothing, and `[...]` was written back as `[]` — a different
    /// value, in a file the formatter had been asked only to lay out.
    pub ellipsis: Option<Box<Expr>>,
    /// Whether `...` was written at all.
    #[serde(default)]
    pub open: bool,
    #[serde(default)]
    pub form: ListForm,
    /// Per-element comments and blank lines, indexed in lockstep with `elements`.
    #[serde(default)]
    pub element_trivia: Vec<ListElementTrivia>,
    /// Comments and blank lines after the last element (before `...` or `]`).
    #[serde(default)]
    pub trailing_trivia: Vec<Decl>,
}

impl ListLit {
    /// Whether any comment or blank line was recorded inside the brackets.
    pub fn has_trivia(&self) -> bool {
        !self.trailing_trivia.is_empty()
            || self
                .element_trivia
                .iter()
                .any(|t| !t.leading.is_empty() || t.trailing.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisjunctionBranch {
    pub default: bool,
    pub expr: Expr,
    /// Whether the author put this branch on a line of its own.
    ///
    /// A disjunction of seven named constants is the CUE idiom for an enum, and it is
    /// written wrapped because one line of it is 150 characters. Nothing in the value
    /// says so, so the break is recorded where it is read, like every other shape.
    #[serde(default)]
    pub on_new_line: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Expr {
    Bottom,
    Top,
    Null,
    Bool(bool),
    Number(crate::number::NumberLit),
    String(StringLit),
    Bytes(BytesLit),
    Ident(String),
    DefIdent(String),
    HiddenIdent(String),
    HiddenDefIdent(String),
    Struct(StructLit),
    List(ListLit),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Disjunction {
        branches: Vec<DisjunctionBranch>,
    },
    Selector {
        expr: Box<Expr>,
        field: SelectorField,
    },
    Index {
        expr: Box<Expr>,
        index: Box<Expr>,
    },
    Slice {
        expr: Box<Expr>,
        low: Option<Box<Expr>>,
        high: Option<Box<Expr>>,
    },
    Call {
        func: Box<Expr>,
        args: Vec<Expr>,
    },
    /// Postfix `...` spread (explicit open): opens a closed struct for the
    /// merge around it. Anything else passes through.
    Spread {
        expr: Box<Expr>,
    },
    Interpolation {
        parts: Vec<InterpolationPart>,
        /// The spelling the interpolation was written in, so a `"""`-quoted one is not
        /// re-emitted as a single line.
        form: StringForm,
    },
    /// A comprehension element of a list literal (`[1, for x in s {x}]`). It
    /// yields zero or more elements into the `Expr::List` that holds it and is
    /// never a value of its own: `[for x in s {x}]` is a list with one such
    /// element, so a nested `[[for x in s {x}]]` stays a list of lists.
    ListComp(ListComprehension),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListComprehension {
    pub clauses: Vec<ComprehensionClause>,
    pub expr: Box<Expr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InterpolationPart {
    Lit(String),
    Expr(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnaryOp {
    Pos,
    Neg,
    Not,
    Default,
    // Bound operators in unary position (e.g. `> 0`, `<= 100`, `=~ "pattern"`)
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    RegexMatch,
    RegexNotMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BinaryOp {
    Unify,         // &
    Disjoin,       // |
    LogicalAnd,    // &&
    LogicalOr,     // ||
    Add,           // +
    Sub,           // -
    Mul,           // *
    Div,           // /
    Equal,         // ==
    NotEqual,      // !=
    Less,          // <
    LessEqual,     // <=
    Greater,       // >
    GreaterEqual,  // >=
    RegexMatch,    // =~
    RegexNotMatch, // !~
}
