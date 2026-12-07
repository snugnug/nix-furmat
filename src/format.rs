use std::fmt;

use nixon::{Element, Node, SyntaxKind, TokenNode};

use crate::config::{ArgsStyle, FormatterConfig, Indent};

#[derive(Debug)]
pub enum FormatError {
    /// The input could not be parsed at all (too large).
    Input(String),
    /// The input has syntax errors, one message per error.
    Syntax(Vec<String>),
    /// The formatted output does not have the same tokens as the input.
    /// This is a bug in the formatter, the output must not be used.
    Internal(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(message) => write!(f, "{message}"),
            Self::Syntax(messages) => write!(f, "{}", messages.join("\n")),
            Self::Internal(message) => {
                write!(f, "formatter bug, refusing to output: {message}")
            }
        }
    }
}

/// Formats Nix source code. Fails without producing anything if the source
/// does not parse.
pub fn format_source(source: &str, config: &FormatterConfig) -> Result<String, FormatError> {
    let document = nixon::parse_syntax(source).map_err(|e| FormatError::Input(e.to_string()))?;
    if !document.is_valid() {
        let messages = document
            .diagnostics()
            .iter()
            .map(|d| {
                let (line, column) = line_column(source, d.range().start().get() as usize);
                format!("{line}:{column}: {d}")
            })
            .collect();
        return Err(FormatError::Syntax(messages));
    }

    let mut formatter = Formatter::new(source, config);
    formatter.node(document.root());
    let output = formatter.finish();

    // Safety net: formatting may only ever move whitespace around.
    let reparsed =
        nixon::parse_syntax(&output).map_err(|e| FormatError::Internal(e.to_string()))?;
    if !reparsed.is_valid() {
        return Err(FormatError::Internal("output does not parse".into()));
    }
    let (before, after) = (significant(document.root()), significant(reparsed.root()));
    if let Some(index) = (0..before.len().max(after.len())).find(|&i| before.get(i) != after.get(i))
    {
        return Err(FormatError::Internal(format!(
            "token {index} changed from {:?} to {:?}",
            before.get(index),
            after.get(index)
        )));
    }

    Ok(output)
}

fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let before = &source[..offset.min(source.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, column)
}

/// Everything in the tree that is not whitespace. String contents are
/// compared without their spaces, because indented strings get re-indented.
fn significant(root: Node) -> Vec<(SyntaxKind, String)> {
    fn collect(node: Node, tokens: &mut Vec<(SyntaxKind, String)>) {
        for child in node.children() {
            match child {
                Element::Node(node) => collect(node, tokens),
                Element::Token(token) => match token.kind() {
                    SyntaxKind::Whitespace | SyntaxKind::Eof => {}
                    SyntaxKind::StringFragment => {
                        let text = token.text().replace([' ', '\n'], "");
                        match tokens.last_mut() {
                            Some((SyntaxKind::StringFragment, last)) => last.push_str(&text),
                            _ => tokens.push((SyntaxKind::StringFragment, text)),
                        }
                    }
                    kind => tokens.push((kind, token.text().to_owned())),
                },
            }
        }
    }
    let mut tokens = Vec::new();
    collect(root, &mut tokens);
    tokens
}

/// The whitespace that goes in front of the next token. It is decided by the
/// node being formatted but only written once the next token shows up, so
/// that comments (which can sit anywhere) can still be put in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gap {
    None,
    Space,
    /// A line break if the source has one here (keeping one blank line),
    /// otherwise a space or nothing.
    Soft {
        space: bool,
    },
    /// Whatever the source has here: a line break, a space or nothing.
    Keep,
    Line,
    /// A line break, keeping one blank line if the source has any.
    Lines,
}

const SOFT: Gap = Gap::Soft { space: true };
const SOFT_TIGHT: Gap = Gap::Soft { space: false };

struct Formatter<'a> {
    source: &'a str,
    config: &'a FormatterConfig,
    output: String,
    gap: Gap,
    /// Set after a line comment, the next token must go on a new line.
    force_line: bool,
    /// Indentation level used by the next line break.
    indent: usize,
    /// Indentation level of the line currently being written.
    line_indent: usize,
    /// Whitespace seen in the source since the last thing that was written.
    source_newlines: usize,
    source_space: bool,
    /// One slot per node being formatted: the indentation level of the line
    /// its first token was written on.
    anchors: Vec<Option<usize>>,
    /// Whether the last token written was the first one on its line.
    fresh_line: bool,
    /// Level of the `if` chain the next `if` belongs to, see `if_then_else`.
    else_if_level: Option<usize>,
}

impl<'a> Formatter<'a> {
    fn new(source: &'a str, config: &'a FormatterConfig) -> Self {
        Self {
            source,
            config,
            output: String::with_capacity(source.len()),
            gap: Gap::Lines,
            force_line: false,
            indent: 0,
            line_indent: 0,
            source_newlines: 0,
            source_space: false,
            anchors: Vec::new(),
            fresh_line: true,
            else_if_level: None,
        }
    }

    fn finish(mut self) -> String {
        let length = self.output.trim_end().len();
        self.output.truncate(length);
        self.output.push('\n');
        self.output
    }

    // ---- output ----

    fn push_indent(&mut self, level: usize) {
        match self.config.indent {
            Indent::Tabs => self.output.extend(std::iter::repeat_n('\t', level)),
            Indent::Spaces(width) => self.output.extend(std::iter::repeat_n(' ', level * width)),
        }
    }

    fn newline(&mut self, blank: bool) {
        if self.output.is_empty() {
            return;
        }
        self.output.push('\n');
        if blank {
            self.output.push('\n');
        }
        self.push_indent(self.indent);
        self.line_indent = self.indent;
    }

    fn flush(&mut self) {
        let has_newline = self.source_newlines > 0;
        match self.gap {
            Gap::Lines => self.newline(self.source_newlines > 1),
            Gap::Line => self.newline(false),
            _ if self.force_line => self.newline(false),
            Gap::Soft { .. } if has_newline => self.newline(self.source_newlines > 1),
            Gap::Keep if has_newline => self.newline(false),
            Gap::Space | Gap::Soft { space: true } => self.output.push(' '),
            Gap::Keep if self.source_space => self.output.push(' '),
            _ => {}
        }
        self.gap = Gap::None;
        self.force_line = false;
        self.source_newlines = 0;
        self.source_space = false;
    }

    /// Writes one piece of code, with the pending gap in front of it.
    fn write(&mut self, text: &str) {
        self.flush();
        for anchor in self.anchors.iter_mut().rev() {
            if anchor.is_some() {
                break;
            }
            *anchor = Some(self.line_indent);
        }
        self.fresh_line = self
            .output
            .rsplit('\n')
            .next()
            .is_none_or(|line| line.trim().is_empty());
        self.output.push_str(text);
    }

    /// Indentation level of the line the current node started on.
    fn anchor(&self) -> usize {
        self.anchors
            .last()
            .copied()
            .flatten()
            .unwrap_or(self.line_indent)
    }

    fn comment(&mut self, token: TokenNode) {
        let line_comment = token.kind() == SyntaxKind::LineComment;
        let own_line = self.source_newlines > 0 || self.output.is_empty();
        if own_line {
            let previous = self.gap;
            if previous != Gap::Lines {
                self.gap = Gap::Line;
            }
            self.flush();
            self.output.push_str(token.text());
            // A block comment directly in front of code stays in front of it.
            let rest = &self.source[token.range().end().get() as usize..];
            let ends_line = rest
                .trim_start_matches([' ', '\t'])
                .starts_with(['\n', '\r']);
            self.gap = match previous {
                _ if !line_comment && !ends_line => Gap::Space,
                Gap::Lines => Gap::Lines,
                _ => Gap::Line,
            };
        } else {
            // Trailing comment, it stays on the line it was on.
            self.output.push(' ');
            self.output.push_str(token.text());
            if self.gap == Gap::None {
                self.gap = Gap::Space;
            }
            self.source_newlines = 0;
            self.source_space = false;
        }
        self.force_line = line_comment;
    }

    // ---- tree walking ----

    fn element(&mut self, element: Element) {
        match element {
            Element::Node(node) => self.node(node),
            Element::Token(token) => self.token(token),
        }
    }

    fn token(&mut self, token: TokenNode) {
        match token.kind() {
            SyntaxKind::Eof => {}
            SyntaxKind::Whitespace => {
                self.source_newlines += token.text().matches('\n').count();
                self.source_space = true;
            }
            SyntaxKind::LineComment | SyntaxKind::BlockComment | SyntaxKind::DocComment => {
                self.comment(token)
            }
            _ => self.write(token.text()),
        }
    }

    /// Handles `element` if it is whitespace or a comment.
    fn trivia(&mut self, element: Element) -> bool {
        match element {
            Element::Token(token) if token.kind().is_trivia() => {
                self.token(token);
                true
            }
            _ => false,
        }
    }

    fn node(&mut self, node: Node) {
        let indent = self.indent;
        self.anchors.push(None);
        match node.kind() {
            SyntaxKind::Root
            | SyntaxKind::Literal
            | SyntaxKind::AttributePath
            | SyntaxKind::UnaryOperation
            | SyntaxKind::Interpolation => self.tight(node),
            SyntaxKind::String => self.string(node),
            SyntaxKind::PathExpression => self.raw(node, &mut false),
            SyntaxKind::List | SyntaxKind::AttributeSet | SyntaxKind::FormalSet => {
                self.container(node)
            }
            SyntaxKind::Binding => self.binding(node),
            SyntaxKind::Inherit => self.inherit(node),
            SyntaxKind::Formal => self.spaced_around(node, SyntaxKind::Question),
            SyntaxKind::HasAttribute => self.spaced_around(node, SyntaxKind::Question),
            SyntaxKind::Select => self.spaced_around(node, SyntaxKind::OrKeyword),
            SyntaxKind::LetIn => self.let_in(node),
            SyntaxKind::IfThenElse => self.if_then_else(node),
            SyntaxKind::With | SyntaxKind::Assert => self.with(node),
            SyntaxKind::Lambda => self.lambda(node),
            SyntaxKind::Apply => self.apply(node),
            SyntaxKind::BinaryOperation => self.binary_operation(node),
            SyntaxKind::Parenthesized => self.parenthesized(node),
            _ => self.keep(node),
        }
        self.anchors.pop();
        self.indent = indent;
    }

    /// Everything glued together without whitespace.
    fn tight(&mut self, node: Node) {
        for child in node.children() {
            self.element(child);
        }
    }

    /// Fallback: only normalizes indentation.
    fn keep(&mut self, node: Node) {
        let mut first = true;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            if !first {
                self.gap = Gap::Keep;
                self.indent = self.anchor() + 1;
            }
            first = false;
            self.element(child);
        }
    }

    /// Glued together, except for spaces around `separator`.
    fn spaced_around(&mut self, node: Node, separator: SyntaxKind) {
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            if child.kind() == separator {
                self.gap = Gap::Space;
                self.element(child);
                self.gap = Gap::Space;
            } else {
                self.element(child);
            }
        }
    }

    /// Writes the node exactly like it is in the source, apart from the
    /// whitespace and comments in front of it.
    fn raw(&mut self, node: Node, started: &mut bool) {
        for child in node.children() {
            match child {
                Element::Node(node) => self.raw(node, started),
                Element::Token(token) if *started => self.output.push_str(token.text()),
                Element::Token(token) => {
                    *started = !token.kind().is_trivia();
                    self.token(token);
                }
            }
        }
    }

    fn string(&mut self, node: Node) {
        let mut children = node.children().peekable();
        while let Some(&child) = children.peek() {
            if !self.trivia(child) {
                break;
            }
            children.next();
        }
        let Some(lines) = self.indented_string_lines(node) else {
            let mut started = false;
            for child in children {
                match child {
                    Element::Node(node) => self.raw(node, &mut started),
                    Element::Token(token) if started => self.output.push_str(token.text()),
                    Element::Token(token) => {
                        started = true;
                        self.token(token);
                    }
                }
            }
            return;
        };

        // Nix removes the smallest indentation shared by all lines, so the
        // lines can be moved around freely as long as they move together.
        let (last, body) = lines.split_last().expect("at least one line");
        let blank = |line: &str| line.bytes().all(|b| b == b' ');
        let leading = |line: &str| line.len() - line.trim_start_matches(' ').len();
        let shared = lines
            .iter()
            .filter(|line| !blank(line))
            .map(|line| leading(line))
            .min()
            .unwrap_or(usize::MAX);

        self.write("''");
        let level = self.line_indent;
        for line in body {
            self.output.push('\n');
            if !blank(line) {
                self.push_indent(level + 1);
                self.output.push_str(&line[shared..]);
            } else if line.len() > shared {
                // Spaces past the shared indentation are part of the string.
                self.push_indent(level + 1);
                self.output.push_str(&line[shared..]);
            }
        }
        self.output.push('\n');
        if blank(last) {
            self.push_indent(level);
        } else {
            self.push_indent(level + 1);
            self.output.push_str(&last[shared..]);
        }
        self.output.push_str("''");
    }

    /// The lines of a multi-line `''` string, without the first (empty) one,
    /// or `None` if the string is not safe to re-indent.
    fn indented_string_lines(&self, node: Node) -> Option<Vec<&'a str>> {
        // Nix only strips spaces, tabs would end up inside the string.
        if self.config.indent == Indent::Tabs {
            return None;
        }
        let open = node.token(SyntaxKind::IndentedQuote)?;
        let start = open.range().end().get() as usize;
        let end = node.range().end().get() as usize;
        let inner = self.source.get(start..end)?.strip_suffix("''")?;
        if inner.contains('\r') {
            return None;
        }
        // Lines inside of an interpolation are code, not string content.
        let multiline_code = node
            .child_nodes()
            .any(|child| child.kind() == SyntaxKind::Interpolation && child.text().contains('\n'));
        if multiline_code {
            return None;
        }
        let (first, rest) = inner.split_once('\n')?;
        if !first.bytes().all(|b| b == b' ') {
            return None;
        }
        Some(rest.split('\n').collect())
    }

    // ---- lists, attrsets and function arguments ----

    fn item_count(&self, node: Node) -> usize {
        match node.kind() {
            SyntaxKind::FormalSet => {
                let ellipsis = node.token(SyntaxKind::Ellipsis).is_some() as usize;
                node.child_nodes().count() + ellipsis
            }
            _ => node.child_nodes().count(),
        }
    }

    fn over_limit(&self, node: Node) -> bool {
        let limit = match node.kind() {
            SyntaxKind::List => self.config.max_inline_array_items,
            SyntaxKind::AttributeSet => self.config.max_inline_attrs,
            SyntaxKind::FormalSet => {
                return self.config.args_style == ArgsStyle::Nixpkgs && self.item_count(node) > 1
            }
            _ => return false,
        };
        dbg!(self.item_count(node));
        self.item_count(node) > limit
    }

    /// decide if whatever's inside `node` can be written on a single line
    fn can_be_one_line(&self, node: Node) -> bool {
        node.kind() == SyntaxKind::LetIn
            || self.over_limit(node)
            || node.children().any(|child| match child {
                Element::Node(node) => self.can_be_one_line(node),
                Element::Token(token) => token.kind() == SyntaxKind::LineComment,
            })
    }

    fn container(&mut self, node: Node) {
        let (open, close, padded) = match node.kind() {
            SyntaxKind::List => (
                SyntaxKind::LeftBracket,
                SyntaxKind::RightBracket,
                self.config.space_on_array_elements,
            ),
            _ => (SyntaxKind::LeftBrace, SyntaxKind::RightBrace, true),
        };
        let empty = self.item_count(node) == 0;

        // decide if we need to expand closure or not
        let expand = node
            .token(open)
            .is_some_and(|open| self.can_be_one_line(node));

        // An empty container only breaks if it holds a comment.
        let edge = match (empty, expand, padded) {
            (true, ..) => Gap::None,
            (_, true, _) => Gap::Line,
            (_, false, true) => Gap::Space,
            (_, false, false) => Gap::None,
        };
        let between = if expand { Gap::Lines } else { Gap::Space };
        let mut level = 0;

        println!("----");
        dbg!(open, close, padded, empty, expand, edge, between, level);
        println!("----");
        dbg!(node);
        dbg!(node.text());
        println!("----");

        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::RecKeyword => {
                    self.element(child);
                    self.gap = Gap::Space;
                }
                kind if kind == open => {
                    self.element(child);
                    level = self.line_indent;
                    self.indent = level + 1;
                    self.gap = edge;
                }
                kind if kind == close => {
                    self.indent = level;
                    if !empty {
                        self.gap = edge;
                    }
                    self.element(child);
                }
                SyntaxKind::Comma => {
                    self.gap = Gap::None;
                    self.element(child);
                    self.gap = between;
                }
                _ => {
                    self.element(child);
                    self.gap = between;
                }
            }
        }
    }

    fn binding(&mut self, node: Node) {
        let indent = self.indent;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::Assign => {
                    self.gap = Gap::Space;
                    self.element(child);
                    self.indent = self.anchor() + 1;
                    self.gap = SOFT;
                }
                SyntaxKind::Semicolon => {
                    self.indent = indent;
                    self.element(child);
                }
                _ => self.element(child),
            }
        }
    }

    fn inherit(&mut self, node: Node) {
        let mut in_parens = false;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::InheritKeyword => {
                    self.element(child);
                    self.indent = self.anchor() + 1;
                }
                SyntaxKind::LeftParen => {
                    self.gap = Gap::Space;
                    self.element(child);
                    in_parens = true;
                }
                SyntaxKind::RightParen => {
                    self.element(child);
                    in_parens = false;
                }
                SyntaxKind::Semicolon => self.element(child),
                _ => {
                    if !in_parens {
                        self.gap = SOFT;
                    }
                    self.element(child);
                }
            }
        }
    }

    // ---- other expressions ----
    //
    // These keep the line breaks of the source and fix the indentation.

    fn let_in(&mut self, node: Node) {
        let mut level = 0;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::LetKeyword => {
                    self.element(child);
                    level = self.line_indent;
                    self.indent = level + 1;
                    self.gap = Gap::Line;
                }
                SyntaxKind::InKeyword => {
                    self.indent = level;
                    self.gap = Gap::Line;
                    self.element(child);
                    self.gap = SOFT;
                }
                SyntaxKind::Binding | SyntaxKind::Inherit => {
                    self.element(child);
                    self.gap = Gap::Lines;
                }
                _ => self.element(child),
            }
        }
    }

    fn if_then_else(&mut self, node: Node) {
        let mut level = 0;
        let mut else_branch = false;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::IfKeyword => {
                    let chained = self.else_if_level.take();
                    self.element(child);
                    // `then` and `else` line up with an `if` that starts a
                    // line, and are indented below one that does not.
                    level = match chained {
                        Some(level) if !self.fresh_line => level,
                        _ if self.fresh_line => self.line_indent,
                        _ => self.line_indent + 1,
                    };
                    self.gap = Gap::Space;
                    self.indent = level + 1;
                }
                SyntaxKind::ThenKeyword | SyntaxKind::ElseKeyword => {
                    self.indent = level;
                    self.gap = SOFT;
                    self.element(child);
                    self.gap = SOFT;
                    self.indent = level + 1;
                    else_branch = child.kind() == SyntaxKind::ElseKeyword;
                }
                SyntaxKind::IfThenElse if else_branch => {
                    // `else if` continues the chain at the same level
                    self.else_if_level = Some(level);
                    self.element(child);
                    self.else_if_level = None;
                }
                _ => self.element(child),
            }
        }
    }

    /// `with a; b` and `assert a; b`.
    fn with(&mut self, node: Node) {
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::WithKeyword | SyntaxKind::AssertKeyword => {
                    self.element(child);
                    self.gap = Gap::Space;
                }
                SyntaxKind::Semicolon => {
                    self.element(child);
                    self.gap = SOFT;
                }
                _ => self.element(child),
            }
        }
    }

    fn lambda(&mut self, node: Node) {
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            self.element(child);
            if child.kind() == SyntaxKind::Colon {
                self.gap = SOFT;
            }
        }
    }

    fn apply(&mut self, node: Node) {
        let mut first = true;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            if !first {
                self.indent = self.anchor() + 1;
                self.gap = SOFT;
            }
            first = false;
            self.element(child);
        }
    }

    fn binary_operation(&mut self, node: Node) {
        // A chain of operators is indented once, not once per operator.
        let chained = node
            .parent()
            .is_some_and(|parent| parent.kind() == SyntaxKind::BinaryOperation);
        let mut first = true;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            if !first {
                if !chained {
                    self.indent = self.anchor() + 1;
                }
                self.gap = SOFT;
            }
            first = false;
            self.element(child);
        }
    }

    fn parenthesized(&mut self, node: Node) {
        let mut level = 0;
        for child in node.children() {
            if self.trivia(child) {
                continue;
            }
            match child.kind() {
                SyntaxKind::LeftParen => {
                    self.element(child);
                    level = self.line_indent;
                    self.indent = level + 1;
                    self.gap = SOFT_TIGHT;
                }
                SyntaxKind::RightParen => {
                    self.indent = level;
                    if self.gap == Gap::None {
                        self.gap = SOFT_TIGHT;
                    }
                    self.element(child);
                }
                _ => self.element(child),
            }
        }
    }
}
