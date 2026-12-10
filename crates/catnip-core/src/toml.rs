//! A strict subset of TOML 1.0 (DESIGN.md, Configuration system, Parser).
//!
//! Supported: tables, arrays of tables, dotted keys, basic and literal
//! strings (single- and multi-line), integers (decimal, hex, octal, binary),
//! floats, booleans, arrays and inline tables. Dates and times are not:
//! write them as strings. Everything else follows TOML 1.0, including its
//! rules on which tables may be defined or extended where.
//!
//! This is the first of two passes: text to a tree in which every key and
//! value keeps its line and column, so that the second pass
//! ([`crate::config`]) can point at a value it rejects. The parser stops at
//! the first syntax error, and hands back what it read before it.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::diag::Pos;

/// Arrays, inline tables, header paths and dotted keys may each nest this
/// deep. It bounds recursion, which a crafted file could otherwise use to
/// overflow the firmware's small stack.
pub const MAX_DEPTH: usize = 32;

/// A value and where it starts. A table's position is that of its header
/// (or of its first dotted key).
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub pos: Pos,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    String(String),
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Array(Array),
    Table(Table),
}

impl Kind {
    /// `a string`, `an integer`…, for messages like "expected a string,
    /// found an integer".
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::String(_) => "a string",
            Self::Integer(_) => "an integer",
            Self::Float(_) => "a float",
            Self::Boolean(_) => "a boolean",
            Self::Array(_) => "an array",
            Self::Table(_) => "a table",
        }
    }
}

/// An array: `[1, 2]`, or the tables of `[[name]]` headers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Array {
    pub items: Vec<Value>,
    /// Made by `[[name]]` headers, which may append to it; an array
    /// written as a value is closed.
    of_tables: bool,
}

/// A table, its keys in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub items: Vec<Item>,
    how: How,
}

/// How a table came to be, which decides how it may still be extended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// A parent named in a header path, `a` in `[a.b]`: a later `[a]`
    /// header may still define it, once.
    Implicit,
    /// Defined by its own `[header]`.
    Header,
    /// Made by a dotted key, `a` in `a.b = 1`: more dotted keys in the same
    /// section may add to it; a header may not redefine it.
    Dotted,
    /// `{ … }`: complete as written.
    Inline,
    /// One table of an array of tables.
    Element,
}

/// One `key = value`.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub key: String,
    pub key_pos: Pos,
    pub value: Value,
}

impl Table {
    fn new(how: How) -> Self {
        Self { items: Vec::new(), how }
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.items.iter().find(|item| item.key == key).map(|item| &item.value)
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|item| item.key == key)
    }

    fn push(&mut self, key: &str, key_pos: Pos, value: Value) -> usize {
        self.items.push(Item { key: key.to_string(), key_pos, value });
        self.items.len() - 1
    }
}

impl Default for Table {
    fn default() -> Self {
        Self::new(How::Header)
    }
}

/// A syntax error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub pos: Pos,
    pub message: String,
}

/// A failed parse: the error, and the tree as it stood when the parser hit
/// it, holding everything above the error.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub error: Error,
    pub partial: Table,
}

/// Parses a whole document.
pub fn parse(text: &str) -> Result<Table, Failure> {
    let mut parser = Parser { src: text, i: 0, line: 1, col: 1, root: Table::new(How::Header), current: Vec::new() };
    match parser.document() {
        Ok(()) => Ok(parser.root),
        Err(error) => Err(Failure { error, partial: parser.root }),
    }
}

/// A key as written: its parts and their positions.
type KeyPath = Vec<(String, Pos)>;

#[derive(Clone, Copy)]
struct Mark {
    i: usize,
    line: u32,
    col: u32,
}

struct Parser<'a> {
    src: &'a str,
    i: usize,
    line: u32,
    col: u32,
    root: Table,
    /// The header path of the section being read; empty for the root.
    current: Vec<String>,
}

type Result<T, E = Error> = core::result::Result<T, E>;

fn error<T>(pos: Pos, message: impl Into<String>) -> Result<T> {
    Err(Error { pos, message: message.into() })
}

fn is_control(c: char) -> bool {
    (c < ' ' && c != '\t') || c == '\u{7f}'
}

fn is_bare_key(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Characters of an unquoted value: numbers, booleans, `inf`, `nan`, and
/// enough of a date to recognise one and say it needs quotes.
fn is_bare_value(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '.' | ':')
}

/// How a character is named in messages.
fn describe(c: char) -> String {
    match c {
        '\n' | '\r' => "the end of the line".to_string(),
        c if is_control(c) => format!("control character U+{:04X}", u32::from(c)),
        c => format!("`{c}`"),
    }
}

impl Parser<'_> {
    // --- Cursor -----------------------------------------------------------

    fn peek(&self) -> Option<char> {
        self.src[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn starts_with(&self, s: &str) -> bool {
        self.src[self.i..].starts_with(s)
    }

    fn pos(&self) -> Pos {
        Pos::new(self.line, self.col)
    }

    fn mark(&self) -> Mark {
        Mark { i: self.i, line: self.line, col: self.col }
    }

    fn reset(&mut self, mark: Mark) {
        self.i = mark.i;
        self.line = mark.line;
        self.col = mark.col;
    }

    // --- Lines ------------------------------------------------------------

    fn document(&mut self) -> Result<()> {
        self.eat('\u{feff}');
        loop {
            self.skip_spaces();
            match self.peek() {
                None => return Ok(()),
                Some('[') => {
                    self.header()?;
                    self.end_of_line("the table header")?;
                }
                Some('#' | '\n' | '\r') => self.end_of_line("")?,
                Some(_) => {
                    self.key_value()?;
                    self.end_of_line("the value")?;
                }
            }
        }
    }

    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }

    /// A comment, from `#` to the end of the line (not included).
    fn comment(&mut self) -> Result<()> {
        self.bump();
        while let Some(c) = self.peek() {
            if c == '\n' || c == '\r' {
                break;
            }
            if is_control(c) {
                return error(self.pos(), format!("{} in a comment", describe(c)));
            }
            self.bump();
        }
        Ok(())
    }

    /// A line break, `\n` or `\r\n`, if one is next.
    fn newline(&mut self) -> Result<bool> {
        match self.peek() {
            Some('\n') => {
                self.bump();
                Ok(true)
            }
            Some('\r') => {
                let pos = self.pos();
                self.bump();
                if self.eat('\n') { Ok(true) } else { error(pos, "a carriage return must be followed by a line feed") }
            }
            _ => Ok(false),
        }
    }

    /// Spaces, an optional comment, then a line break or the end of the file.
    fn end_of_line(&mut self, after: &str) -> Result<()> {
        self.skip_spaces();
        if self.peek() == Some('#') {
            self.comment()?;
        }
        if self.peek().is_none() || self.newline()? {
            return Ok(());
        }
        let found = self.peek().map(describe).unwrap_or_default();
        error(self.pos(), format!("expected the end of the line after {after}, found {found}"))
    }

    /// Spaces, comments and line breaks, as allowed inside arrays.
    fn skip_blank(&mut self) -> Result<()> {
        loop {
            self.skip_spaces();
            if self.peek() == Some('#') {
                self.comment()?;
            }
            if !self.newline()? {
                return Ok(());
            }
        }
    }

    // --- Tables -----------------------------------------------------------

    fn header(&mut self) -> Result<()> {
        let pos = self.pos();
        self.bump();
        let array = self.eat('[');
        self.skip_spaces();
        let keys = self.key_path()?;
        self.skip_spaces();
        let close = if array { "]]" } else { "]" };
        if !self.starts_with(close) {
            let found = self.peek().map_or_else(|| "the end of the file".to_string(), describe);
            return error(self.pos(), format!("expected `{close}` to close the table header, found {found}"));
        }
        for _ in 0..close.len() {
            self.bump();
        }
        open_table(&mut self.root, &keys, array, pos)?;
        self.current = keys.into_iter().map(|(name, _)| name).collect();
        Ok(())
    }

    /// The table that `key = value` lines go to: the one the last header
    /// named, or the last table of an array of tables.
    fn current_table(&mut self) -> Result<&mut Table> {
        let mut table = &mut self.root;
        for name in &self.current {
            let index = table.position(name);
            let Some(item) = index.map(|index| &mut table.items[index]) else {
                return error(Pos::new(0, 0), "internal error: the current table vanished");
            };
            table = match &mut item.value.kind {
                Kind::Table(sub) => sub,
                Kind::Array(array) => match array.items.last_mut() {
                    Some(Value { kind: Kind::Table(sub), .. }) => sub,
                    _ => return error(Pos::new(0, 0), "internal error: the current table vanished"),
                },
                _ => return error(Pos::new(0, 0), "internal error: the current table vanished"),
            };
        }
        Ok(table)
    }

    fn key_value(&mut self) -> Result<()> {
        let keys = self.key_path()?;
        self.equals(&keys)?;
        let value = self.value(0)?;
        let table = self.current_table()?;
        insert(table, &keys, value)
    }

    /// The `=` after a key, with spaces around it.
    fn equals(&mut self, keys: &KeyPath) -> Result<()> {
        self.skip_spaces();
        if !self.eat('=') {
            let name = join(keys);
            let found = self.peek().map_or_else(|| "the end of the file".to_string(), describe);
            return error(self.pos(), format!("expected `=` after `{name}`, found {found}"));
        }
        self.skip_spaces();
        Ok(())
    }

    // --- Keys -------------------------------------------------------------

    fn key_path(&mut self) -> Result<KeyPath> {
        let mut keys = Vec::new();
        keys.push(self.simple_key()?);
        loop {
            let mark = self.mark();
            self.skip_spaces();
            if !self.eat('.') {
                self.reset(mark);
                return Ok(keys);
            }
            self.skip_spaces();
            if keys.len() >= MAX_DEPTH {
                return error(self.pos(), format!("keys may have at most {MAX_DEPTH} parts"));
            }
            keys.push(self.simple_key()?);
        }
    }

    fn simple_key(&mut self) -> Result<(String, Pos)> {
        let pos = self.pos();
        let name = match self.peek() {
            Some('"') if self.starts_with("\"\"\"") => return error(pos, "a key cannot be a multi-line string"),
            Some('\'') if self.starts_with("'''") => return error(pos, "a key cannot be a multi-line string"),
            Some('"') => self.basic_string()?,
            Some('\'') => self.literal_string()?,
            Some(c) if is_bare_key(c) => {
                let start = self.i;
                while self.peek().is_some_and(is_bare_key) {
                    self.bump();
                }
                self.src[start..self.i].to_string()
            }
            Some(c) => {
                return error(pos, format!("expected a key, found {}", describe(c)));
            }
            None => return error(pos, "expected a key, found the end of the file"),
        };
        Ok((name, pos))
    }

    // --- Values -----------------------------------------------------------

    fn value(&mut self, depth: usize) -> Result<Value> {
        let pos = self.pos();
        if depth > MAX_DEPTH {
            return error(pos, format!("values may nest at most {MAX_DEPTH} deep"));
        }
        let kind = match self.peek() {
            Some('"') => Kind::String(self.basic_string()?),
            Some('\'') => Kind::String(self.literal_string()?),
            Some('[') => Kind::Array(self.array(depth + 1)?),
            Some('{') => Kind::Table(self.inline_table(depth + 1)?),
            Some(c) if is_bare_value(c) => self.bare_value()?,
            Some(c) => return error(pos, format!("expected a value, found {}", describe(c))),
            None => return error(pos, "expected a value, found the end of the file"),
        };
        Ok(Value { pos, kind })
    }

    fn array(&mut self, depth: usize) -> Result<Array> {
        let open = self.pos();
        self.bump();
        let mut items = Vec::new();
        loop {
            self.skip_blank()?;
            if self.eat(']') {
                break;
            }
            if self.peek().is_none() {
                return error(open, "this array is never closed with `]`");
            }
            items.push(self.value(depth)?);
            self.skip_blank()?;
            if self.eat(',') {
                continue;
            }
            if self.eat(']') {
                break;
            }
            return match self.peek() {
                None => error(open, "this array is never closed with `]`"),
                Some(c) => error(self.pos(), format!("expected `,` or `]` in the array, found {}", describe(c))),
            };
        }
        Ok(Array { items, of_tables: false })
    }

    fn inline_table(&mut self, depth: usize) -> Result<Table> {
        self.bump();
        let mut table = Table::new(How::Inline);
        self.skip_spaces();
        if self.eat('}') {
            return Ok(table);
        }
        loop {
            self.skip_spaces();
            if self.peek() == Some('}') {
                return error(self.pos(), "an inline table cannot end with a comma");
            }
            let keys = self.key_path()?;
            self.equals(&keys)?;
            let value = self.value(depth)?;
            insert(&mut table, &keys, value)?;
            self.skip_spaces();
            if self.eat(',') {
                continue;
            }
            if self.eat('}') {
                return Ok(table);
            }
            return match self.peek() {
                Some('\n' | '\r') | None => {
                    error(self.pos(), "an inline table must be closed with `}` on the same line")
                }
                Some(c) => {
                    error(self.pos(), format!("expected `,` or `}}` in the inline table, found {}", describe(c)))
                }
            };
        }
    }

    /// Booleans, numbers, `inf` and `nan`.
    fn bare_value(&mut self) -> Result<Kind> {
        let pos = self.pos();
        let start = self.i;
        while self.peek().is_some_and(is_bare_value) {
            self.bump();
        }
        let token = &self.src[start..self.i];
        Ok(match token {
            "true" => Kind::Boolean(true),
            "false" => Kind::Boolean(false),
            "inf" | "+inf" => Kind::Float(f64::INFINITY),
            "-inf" => Kind::Float(f64::NEG_INFINITY),
            "nan" | "+nan" | "-nan" => Kind::Float(f64::NAN),
            _ if looks_like_date(token) => {
                return error(pos, format!("dates and times are not supported; write it as a string: \"{token}\""));
            }
            _ => match number(token) {
                Ok(kind) => kind,
                Err(Some(message)) => return error(pos, message),
                Err(None) if token.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                    return error(pos, format!("expected a value, found `{token}`; strings need quotes"));
                }
                Err(None) => return error(pos, format!("`{token}` is not a valid number")),
            },
        })
    }

    // --- Strings ----------------------------------------------------------

    fn basic_string(&mut self) -> Result<String> {
        if self.starts_with("\"\"\"") {
            return self.multiline_basic_string();
        }
        let open = self.pos();
        self.bump();
        let mut out = String::new();
        loop {
            let pos = self.pos();
            match self.peek() {
                None | Some('\n' | '\r') => return error(open, "this string is never closed with `\"`"),
                Some('"') => {
                    self.bump();
                    return Ok(out);
                }
                Some('\\') => {
                    self.bump();
                    self.escape(&mut out, pos)?;
                }
                Some(c) if is_control(c) => {
                    return error(pos, format!("{} in a string; write it as an escape", describe(c)));
                }
                Some(c) => {
                    self.bump();
                    out.push(c);
                }
            }
        }
    }

    fn multiline_basic_string(&mut self) -> Result<String> {
        let open = self.pos();
        for _ in 0..3 {
            self.bump();
        }
        self.newline()?;
        let mut out = String::new();
        loop {
            let pos = self.pos();
            match self.peek() {
                None => return error(open, "this string is never closed with `\"\"\"`"),
                Some('"') => {
                    if self.closing_quotes('"', &mut out, pos)? {
                        return Ok(out);
                    }
                }
                Some('\\') => {
                    self.bump();
                    // A backslash ending a line trims the line break and
                    // every space and line break after it.
                    let mark = self.mark();
                    self.skip_spaces();
                    if matches!(self.peek(), Some('\n' | '\r')) {
                        while self.newline()? {
                            self.skip_spaces();
                        }
                    } else {
                        self.reset(mark);
                        self.escape(&mut out, pos)?;
                    }
                }
                Some('\n' | '\r') => {
                    self.newline()?;
                    out.push('\n');
                }
                Some(c) if is_control(c) => {
                    return error(pos, format!("{} in a string; write it as an escape", describe(c)));
                }
                Some(c) => {
                    self.bump();
                    out.push(c);
                }
            }
        }
    }

    /// At a quote inside a multi-line string: either the closing delimiter
    /// (with up to two quotes of content before it) or quotes that belong to
    /// the content. Returns whether the string ended.
    fn closing_quotes(&mut self, quote: char, out: &mut String, pos: Pos) -> Result<bool> {
        let mut count = 0;
        while self.peek() == Some(quote) {
            self.bump();
            count += 1;
        }
        if count >= 3 {
            if count > 5 {
                return error(
                    pos,
                    "too many quotes: a multi-line string may end with at most two before its delimiter",
                );
            }
            out.extend(core::iter::repeat_n(quote, count - 3));
            return Ok(true);
        }
        out.extend(core::iter::repeat_n(quote, count));
        Ok(false)
    }

    /// After a backslash at `pos`: one escape sequence.
    fn escape(&mut self, out: &mut String, pos: Pos) -> Result<()> {
        let c = match self.bump() {
            Some('b') => '\u{8}',
            Some('t') => '\t',
            Some('n') => '\n',
            Some('f') => '\u{c}',
            Some('r') => '\r',
            Some('"') => '"',
            Some('\\') => '\\',
            Some(u @ ('u' | 'U')) => {
                let digits = if u == 'u' { 4 } else { 8 };
                let mut code: u32 = 0;
                for _ in 0..digits {
                    match self.peek().and_then(|c| c.to_digit(16)) {
                        Some(digit) => {
                            self.bump();
                            code = (code << 4) | digit;
                        }
                        None => return error(pos, format!("`\\{u}` needs {digits} hex digits")),
                    }
                }
                match char::from_u32(code) {
                    Some(c) => c,
                    None => return error(pos, format!("U+{code:X} is not a Unicode scalar value")),
                }
            }
            Some(c) if c == '\n' || c == '\r' || is_control(c) => {
                return error(pos, "a backslash must be followed by an escape character");
            }
            Some(c) => return error(pos, format!("unknown escape `\\{c}`; write `\\\\` for a backslash")),
            None => return error(pos, "a backslash must be followed by an escape character"),
        };
        out.push(c);
        Ok(())
    }

    fn literal_string(&mut self) -> Result<String> {
        if self.starts_with("'''") {
            return self.multiline_literal_string();
        }
        let open = self.pos();
        self.bump();
        let start = self.i;
        loop {
            match self.peek() {
                None | Some('\n' | '\r') => return error(open, "this string is never closed with `'`"),
                Some('\'') => {
                    let text = self.src[start..self.i].to_string();
                    self.bump();
                    return Ok(text);
                }
                Some(c) if is_control(c) => return error(self.pos(), format!("{} in a string", describe(c))),
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    fn multiline_literal_string(&mut self) -> Result<String> {
        let open = self.pos();
        for _ in 0..3 {
            self.bump();
        }
        self.newline()?;
        let mut out = String::new();
        loop {
            let pos = self.pos();
            match self.peek() {
                None => return error(open, "this string is never closed with `'''`"),
                Some('\'') => {
                    if self.closing_quotes('\'', &mut out, pos)? {
                        return Ok(out);
                    }
                }
                Some('\n' | '\r') => {
                    self.newline()?;
                    out.push('\n');
                }
                Some(c) if is_control(c) => return error(pos, format!("{} in a string", describe(c))),
                Some(c) => {
                    self.bump();
                    out.push(c);
                }
            }
        }
    }
}

/// Defines the table a `[header]` or `[[header]]` names.
fn open_table(root: &mut Table, keys: &KeyPath, array: bool, pos: Pos) -> Result<()> {
    let Some(((last, last_pos), parents)) = keys.split_last() else {
        return error(pos, "expected a key");
    };
    let mut table = root;
    for (i, (name, name_pos)) in parents.iter().enumerate() {
        table = header_parent(table, name, *name_pos, || join(&keys[..=i]))?;
    }
    match table.position(last) {
        None if array => {
            let element = Value { pos, kind: Kind::Table(Table::new(How::Element)) };
            let value = Value { pos, kind: Kind::Array(Array { items: alloc::vec![element], of_tables: true }) };
            table.push(last, *last_pos, value);
        }
        None => {
            table.push(last, *last_pos, Value { pos, kind: Kind::Table(Table::new(How::Header)) });
        }
        Some(index) => {
            let item = &mut table.items[index];
            let first = item.key_pos;
            match &mut item.value.kind {
                Kind::Table(existing) if !array && existing.how == How::Implicit => {
                    existing.how = How::Header;
                    item.value.pos = pos;
                }
                Kind::Array(existing) if array && existing.of_tables => {
                    existing.items.push(Value { pos, kind: Kind::Table(Table::new(How::Element)) });
                }
                Kind::Array(_) if array => {
                    return error(
                        *last_pos,
                        format!("`{}` is an array written at {first}; `[[…]]` cannot add to it", join(keys)),
                    );
                }
                _ => return error(*last_pos, format!("`{}` is already defined at {first}", join(keys))),
            }
        }
    }
    Ok(())
}

/// Steps into `name` on the way to a header's table, creating it if needed.
fn header_parent<'t>(table: &'t mut Table, name: &str, pos: Pos, path: impl Fn() -> String) -> Result<&'t mut Table> {
    let index = match table.position(name) {
        Some(index) => index,
        None => table.push(name, pos, Value { pos, kind: Kind::Table(Table::new(How::Implicit)) }),
    };
    let first = table.items[index].key_pos;
    // Check with a shared borrow first: the borrow checker cannot yet end a
    // mutable one that is returned on one arm and not on another.
    match &table.items[index].value.kind {
        Kind::Table(sub) if sub.how == How::Inline => {
            return error(pos, format!("`{}` is an inline table (at {first}) and cannot be extended", path()));
        }
        Kind::Table(_) => {}
        Kind::Array(array) if array.of_tables => {}
        other => return error(pos, format!("`{}` is {} (at {first}), not a table", path(), other.type_name())),
    }
    match &mut table.items[index].value.kind {
        Kind::Table(sub) => Ok(sub),
        Kind::Array(array) => match array.items.last_mut() {
            Some(Value { kind: Kind::Table(sub), .. }) => Ok(sub),
            _ => error(pos, format!("`{}` is an empty array of tables", path())),
        },
        _ => error(pos, "internal error: the table vanished"),
    }
}

/// Inserts `keys = value` into `table`, creating the tables of a dotted key.
fn insert(table: &mut Table, keys: &KeyPath, value: Value) -> Result<()> {
    let Some(((last, last_pos), parents)) = keys.split_last() else {
        return error(value.pos, "expected a key");
    };
    let mut table = table;
    for (i, (name, pos)) in parents.iter().enumerate() {
        let index = match table.position(name) {
            Some(index) => index,
            None => table.push(name, *pos, Value { pos: *pos, kind: Kind::Table(Table::new(How::Dotted)) }),
        };
        let first = table.items[index].key_pos;
        match &table.items[index].value.kind {
            Kind::Table(sub) if sub.how == How::Dotted => {}
            Kind::Table(_) => {
                return error(
                    *pos,
                    format!("`{}` is a table defined at {first}; a dotted key cannot add to it", join(&keys[..=i])),
                );
            }
            other => {
                return error(
                    *pos,
                    format!("`{}` is {} (at {first}), not a table", join(&keys[..=i]), other.type_name()),
                );
            }
        }
        table = match &mut table.items[index].value.kind {
            Kind::Table(sub) => sub,
            _ => return error(*pos, "internal error: the table vanished"),
        };
    }
    if let Some(index) = table.position(last) {
        let first = table.items[index].key_pos;
        return error(*last_pos, format!("`{}` is already defined at {first}", join(keys)));
    }
    table.push(last, *last_pos, value);
    Ok(())
}

/// `a.b.c`, quoting parts that are not bare keys.
fn join(keys: &[(String, Pos)]) -> String {
    let mut out = String::new();
    for (i, (name, _)) in keys.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        if !name.is_empty() && name.chars().all(is_bare_key) {
            out.push_str(name);
        } else {
            out.push_str(&format!("{name:?}"));
        }
    }
    out
}

/// `1979-05-27…` or `07:32…`.
fn looks_like_date(token: &str) -> bool {
    let b = token.as_bytes();
    let digits = |range: core::ops::Range<usize>| b.get(range).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    (digits(0..4) && b.get(4) == Some(&b'-') && digits(5..7) && b.get(7) == Some(&b'-'))
        || (digits(0..2) && b.get(2) == Some(&b':') && digits(3..5))
}

/// An integer or a float. `Err(None)` means "not a number at all"; `Err(Some(_))`
/// explains why a number is malformed.
fn number(token: &str) -> core::result::Result<Kind, Option<String>> {
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(body) = token.strip_prefix(prefix) {
            let digits = digits(body, radix).ok_or_else(|| Some(format!("`{token}` is not a valid number")))?;
            return i64::from_str_radix(&digits, radix)
                .map(Kind::Integer)
                .map_err(|_| Some(format!("`{token}` does not fit in a 64-bit integer")));
        }
    }
    let (sign, body) = match token.as_bytes().first() {
        Some(b'+') => ("", &token[1..]),
        Some(b'-') => ("-", &token[1..]),
        _ => ("", token),
    };
    if !body.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(None);
    }
    let malformed = || Some(format!("`{token}` is not a valid number"));
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(at) => (&body[..at], Some(&body[at + 1..])),
        None => (body, None),
    };
    let (int, frac) = match mantissa.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (mantissa, None),
    };
    let int_digits = digits(int, 10).ok_or_else(malformed)?;
    if int_digits.len() > 1 && int_digits.starts_with('0') {
        return Err(Some(format!("`{token}`: leading zeros are not allowed")));
    }
    if frac.is_none() && exponent.is_none() {
        return format!("{sign}{int_digits}")
            .parse::<i64>()
            .map(Kind::Integer)
            .map_err(|_| Some(format!("`{token}` does not fit in a 64-bit integer")));
    }
    let mut text = format!("{sign}{int_digits}");
    if let Some(frac) = frac {
        text.push('.');
        text.push_str(&digits(frac, 10).ok_or_else(malformed)?);
    }
    if let Some(exponent) = exponent {
        let (exp_sign, exp_digits) = match exponent.as_bytes().first() {
            Some(b'+') => ("", &exponent[1..]),
            Some(b'-') => ("-", &exponent[1..]),
            _ => ("", exponent),
        };
        text.push('e');
        text.push_str(exp_sign);
        text.push_str(&digits(exp_digits, 10).ok_or_else(malformed)?);
    }
    text.parse::<f64>().map(Kind::Float).map_err(|_| malformed())
}

/// `s` without its underscores, if it is digits of `radix` with each
/// underscore between two digits.
fn digits(s: &str, radix: u32) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut previous_digit = false;
    for c in s.chars() {
        if c == '_' {
            if !previous_digit {
                return None;
            }
            previous_digit = false;
        } else if c.is_digit(radix) {
            out.push(c);
            previous_digit = true;
        } else {
            return None;
        }
    }
    (previous_digit).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn ok(text: &str) -> Table {
        match parse(text) {
            Ok(table) => table,
            Err(failure) => panic!("{text:?}: {}: {}", failure.error.pos, failure.error.message),
        }
    }

    fn err(text: &str) -> Error {
        match parse(text) {
            Ok(table) => panic!("{text:?} parsed: {table:?}"),
            Err(failure) => failure.error,
        }
    }

    fn at(text: &str, line: u32, col: u32) -> String {
        let error = err(text);
        assert_eq!(error.pos, Pos::new(line, col), "{text:?}: {}", error.message);
        error.message
    }

    fn kind<'t>(table: &'t Table, path: &str) -> &'t Kind {
        let mut kind = None;
        let mut table = table;
        for part in path.split('.') {
            let value = table.get(part).unwrap_or_else(|| panic!("no {part} in {path}"));
            if let Kind::Table(sub) = &value.kind {
                table = sub;
            }
            kind = Some(&value.kind);
        }
        kind.unwrap()
    }

    fn string(table: &Table, path: &str) -> String {
        match kind(table, path) {
            Kind::String(s) => s.clone(),
            other => panic!("{path} is {other:?}"),
        }
    }

    fn int(table: &Table, path: &str) -> i64 {
        match kind(table, path) {
            Kind::Integer(n) => *n,
            other => panic!("{path} is {other:?}"),
        }
    }

    fn float(table: &Table, path: &str) -> f64 {
        match kind(table, path) {
            Kind::Float(n) => *n,
            other => panic!("{path} is {other:?}"),
        }
    }

    #[test]
    fn design_example_parses() {
        let text = r##"
# /EFI/catnip/catnip.toml
version = 1                    # config format version, for future migrations

[boot]
timeout = 5                    # seconds; 0 = boot default at once; -1 = wait forever
default = "@saved"             # an entry id, "@saved" (last booted) or "@first"
menu = "visible"

[theme_overrides]
palette.accent = "#89b4fa"

[editor]
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]

[discovery]
bls = true
hide = ["auto-efi-*shell*"]    # glob on entry ids

[[entry]]
id = "arch"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=… rw rootflags=subvol=@ quiet"

[[entry]]
id = "arch-fallback"
parent = "arch"
"##;
        let root = ok(text);
        assert_eq!(int(&root, "version"), 1);
        assert_eq!(int(&root, "boot.timeout"), 5);
        assert_eq!(string(&root, "boot.default"), "@saved");
        assert_eq!(string(&root, "theme_overrides.palette.accent"), "#89b4fa");
        assert!(matches!(kind(&root, "discovery.bls"), Kind::Boolean(true)));
        let Kind::Array(entries) = kind(&root, "entry") else { panic!() };
        assert_eq!(entries.items.len(), 2);
        let Kind::Table(second) = &entries.items[1].kind else { panic!() };
        assert_eq!(string(second, "parent"), "arch");
        assert_eq!(entries.items[1].pos, Pos::new(25, 1));
        assert_eq!(root.get("boot").unwrap().pos, Pos::new(5, 1));
        let timeout = root.get("boot").and_then(|b| if let Kind::Table(t) = &b.kind { t.get("timeout") } else { None });
        assert_eq!(timeout.unwrap().pos, Pos::new(6, 11));
    }

    #[test]
    fn positions_count_characters() {
        let root = ok("title = \"Ärch\"  \nnext = 1");
        assert_eq!(root.items[1].key_pos, Pos::new(2, 1));
        assert_eq!(root.items[1].value.pos, Pos::new(2, 8));
        assert_eq!(at("ä = 1", 1, 1), "expected a key, found `ä`");
        assert_eq!(at("\"ä\" = ?", 1, 7), "expected a value, found `?`");
    }

    #[test]
    fn strings() {
        let root = ok(concat!(
            "a = \"tab\\tnewline\\nquote\\\"back\\\\slash\\u00e9\\U0001F431\"\n",
            "b = 'C:\\Users\\nodejs'\n",
            "c = \"\"\"\nRoses\r\nViolets\"\"\"\n",
            "d = \"\"\"\\\n    The quick \\\n\n    brown fox.\"\"\"\n",
            "e = '''\nfirst\n  second'''\n",
            "f = \"\"\"\"quoted\"\"\"\"\n",
            "g = '''two''quotes'''''\n",
            "h = \"\"\n",
        ));
        assert_eq!(string(&root, "a"), "tab\tnewline\nquote\"back\\slash\u{e9}\u{1F431}");
        assert_eq!(string(&root, "b"), r"C:\Users\nodejs");
        assert_eq!(string(&root, "c"), "Roses\nViolets");
        assert_eq!(string(&root, "d"), "The quick brown fox.");
        assert_eq!(string(&root, "e"), "first\n  second");
        assert_eq!(string(&root, "f"), "\"quoted\"");
        assert_eq!(string(&root, "g"), "two''quotes''");
        assert_eq!(string(&root, "h"), "");
    }

    #[test]
    fn string_errors() {
        assert_eq!(at("a = \"open\nb = 1", 1, 5), "this string is never closed with `\"`");
        assert_eq!(at("a = 'open", 1, 5), "this string is never closed with `'`");
        assert_eq!(at("a = \"\"\"open\n\n", 1, 5), "this string is never closed with `\"\"\"`");
        assert_eq!(at("a = \"bad \\q\"", 1, 10), "unknown escape `\\q`; write `\\\\` for a backslash");
        assert_eq!(at("a = \"\\u12\"", 1, 6), "`\\u` needs 4 hex digits");
        assert_eq!(at("a = \"\\uD800\"", 1, 6), "U+D800 is not a Unicode scalar value");
        assert_eq!(at("a = \"x\u{1}\"", 1, 7), "control character U+0001 in a string; write it as an escape");
        assert_eq!(
            at("a = \"\"\"x\"\"\"\"\"\"", 1, 9),
            "too many quotes: a multi-line string may end with at most two before its delimiter"
        );
        assert_eq!(at("# bell \u{7}\n", 1, 8), "control character U+0007 in a comment");
        assert_eq!(at("\"\"\"k\"\"\" = 1", 1, 1), "a key cannot be a multi-line string");
    }

    #[test]
    fn numbers() {
        let root = ok(concat!(
            "a = +99\nb = -17\nc = 0\nd = 1_000_000\ne = 0xDEAD_beef\nf = 0o755\ng = 0b1101\n",
            "h = 9223372036854775807\ni = -9223372036854775808\n",
            "j = 2.75\nk = -0.01\nl = 5e+22\nm = 1E6\nn = 6.626e-34\no = 9_224_617.445_991\n",
            "p = inf\nq = -inf\nr = nan\n",
        ));
        assert_eq!(int(&root, "a"), 99);
        assert_eq!(int(&root, "b"), -17);
        assert_eq!(int(&root, "c"), 0);
        assert_eq!(int(&root, "d"), 1_000_000);
        assert_eq!(int(&root, "e"), 0xdead_beef);
        assert_eq!(int(&root, "f"), 0o755);
        assert_eq!(int(&root, "g"), 0b1101);
        assert_eq!(int(&root, "h"), i64::MAX);
        assert_eq!(int(&root, "i"), i64::MIN);
        assert_eq!(float(&root, "j"), 2.75);
        assert_eq!(float(&root, "k"), -0.01);
        assert_eq!(float(&root, "l"), 5e22);
        assert_eq!(float(&root, "m"), 1e6);
        assert_eq!(float(&root, "n"), 6.626e-34);
        assert_eq!(float(&root, "o"), 9_224_617.445_991);
        assert_eq!(float(&root, "p"), f64::INFINITY);
        assert_eq!(float(&root, "q"), f64::NEG_INFINITY);
        assert!(float(&root, "r").is_nan());
    }

    #[test]
    fn number_errors() {
        assert_eq!(at("a = 01", 1, 5), "`01`: leading zeros are not allowed");
        assert_eq!(at("a = 1__0", 1, 5), "`1__0` is not a valid number");
        assert_eq!(at("a = _1", 1, 5), "`_1` is not a valid number");
        assert_eq!(at("a = 1_", 1, 5), "`1_` is not a valid number");
        assert_eq!(at("a = 9223372036854775808", 1, 5), "`9223372036854775808` does not fit in a 64-bit integer");
        assert_eq!(at("a = 0x", 1, 5), "`0x` is not a valid number");
        assert_eq!(at("a = -0x1", 1, 5), "`-0x1` is not a valid number");
        assert_eq!(at("a = 1.", 1, 5), "`1.` is not a valid number");
        assert_eq!(at("a = .5", 1, 5), "`.5` is not a valid number");
        assert_eq!(at("a = 1e", 1, 5), "`1e` is not a valid number");
        assert_eq!(at("a = yes", 1, 5), "expected a value, found `yes`; strings need quotes");
        assert_eq!(
            at("a = 1979-05-27", 1, 5),
            "dates and times are not supported; write it as a string: \"1979-05-27\""
        );
        assert_eq!(at("a = 07:32:00", 1, 5), "dates and times are not supported; write it as a string: \"07:32:00\"");
        assert_eq!(at("a = 1 2", 1, 7), "expected the end of the line after the value, found `2`");
    }

    #[test]
    fn arrays() {
        let root = ok("a = [ 1, 2, ]\nb = [\n  'x', # comment\n  [\"y\"],\n  { z = 1 },\n]\nc = []");
        let Kind::Array(a) = kind(&root, "a") else { panic!() };
        assert_eq!(a.items.len(), 2);
        let Kind::Array(b) = kind(&root, "b") else { panic!() };
        assert_eq!(b.items.len(), 3);
        assert_eq!(b.items[2].pos, Pos::new(5, 3));
        let Kind::Array(c) = kind(&root, "c") else { panic!() };
        assert!(c.items.is_empty());
        assert_eq!(at("a = [1 2]", 1, 8), "expected `,` or `]` in the array, found `2`");
        assert_eq!(at("a = [,]", 1, 6), "expected a value, found `,`");
        assert_eq!(at("a = [1,\n2", 1, 5), "this array is never closed with `]`");
    }

    #[test]
    fn inline_tables() {
        let root = ok("point = { x = 1, y.z = 2 }\nempty = {}");
        assert_eq!(int(&root, "point.x"), 1);
        assert_eq!(int(&root, "point.y.z"), 2);
        assert_eq!(at("a = { x = 1, }", 1, 14), "an inline table cannot end with a comma");
        assert_eq!(at("a = { x = 1\n}", 1, 12), "an inline table must be closed with `}` on the same line");
        assert_eq!(at("a = { x = 1 y = 2 }", 1, 13), "expected `,` or `}` in the inline table, found `y`");
        assert_eq!(at("a = { x = 1, x = 2 }", 1, 14), "`x` is already defined at 1:7");
        assert_eq!(at("a = {}\na.b = 1", 2, 1), "`a` is a table defined at 1:1; a dotted key cannot add to it");
        assert_eq!(at("a = {}\n[a.b]", 2, 2), "`a` is an inline table (at 1:1) and cannot be extended");
        assert_eq!(at("[a]\nb = {}\n[a.b]", 3, 4), "`a.b` is already defined at 2:1");
    }

    #[test]
    fn tables_and_headers() {
        let root = ok("[a.b.c]\nx = 1\n[a]\ny = 2\n[ 'quoted key' . \"ü\" ]\nz = 3\n[a.b.d]\n");
        assert_eq!(int(&root, "a.b.c.x"), 1);
        assert_eq!(int(&root, "a.y"), 2);
        let Kind::Table(quoted) = kind(&root, "quoted key") else { panic!() };
        assert_eq!(int(quoted, "ü.z"), 3);
        assert_eq!(at("[a]\n[a]", 2, 2), "`a` is already defined at 1:2");
        assert_eq!(at("[a]\nb = 1\n[a.b]", 3, 4), "`a.b` is already defined at 2:1");
        assert_eq!(at("a = 1\n[a.b]", 2, 2), "`a` is an integer (at 1:1), not a table");
        assert_eq!(at("[a", 1, 3), "expected `]` to close the table header, found the end of the file");
        assert_eq!(at("[[a]", 1, 4), "expected `]]` to close the table header, found `]`");
        assert_eq!(at("[a] b = 1", 1, 5), "expected the end of the line after the table header, found `b`");
        assert_eq!(at("[]", 1, 2), "expected a key, found `]`");
    }

    #[test]
    fn dotted_keys() {
        let root = ok("[fruit]\napple.color = 'red'\napple.taste.sweet = true\n[fruit.apple.texture]\nsmooth = true");
        assert_eq!(string(&root, "fruit.apple.color"), "red");
        assert!(matches!(kind(&root, "fruit.apple.taste.sweet"), Kind::Boolean(true)));
        assert!(matches!(kind(&root, "fruit.apple.texture.smooth"), Kind::Boolean(true)));
        assert_eq!(at("[fruit]\napple.color = 'red'\n[fruit.apple]", 3, 8), "`fruit.apple` is already defined at 2:1");
        assert_eq!(
            at("[a.b.c]\nz = 9\n[a]\nb.c.t = 1", 4, 1),
            "`b` is a table defined at 1:4; a dotted key cannot add to it"
        );
        assert_eq!(at("a = 1\na.b = 2", 2, 1), "`a` is an integer (at 1:1), not a table");
        assert_eq!(at("a.b = 1\na.b = 2", 2, 3), "`a.b` is already defined at 1:3");
        let root = ok("3.14159 = 'pi'\n\"a.b\" = 1");
        assert_eq!(string(&root, "3.14159"), "pi");
        assert_eq!(root.items[1].key, "a.b");
    }

    #[test]
    fn arrays_of_tables() {
        let root = ok(
            "[[fruits]]\nname = 'apple'\n[fruits.physical]\ncolor = 'red'\n[[fruits.varieties]]\nname = 'red delicious'\n[[fruits.varieties]]\nname = 'granny smith'\n[[fruits]]\nname = 'banana'",
        );
        let Kind::Array(fruits) = kind(&root, "fruits") else { panic!() };
        assert_eq!(fruits.items.len(), 2);
        let Kind::Table(apple) = &fruits.items[0].kind else { panic!() };
        assert_eq!(string(apple, "physical.color"), "red");
        let Kind::Array(varieties) = kind(apple, "varieties") else { panic!() };
        assert_eq!(varieties.items.len(), 2);
        assert_eq!(
            at("fruits = []\n[[fruits]]", 2, 3),
            "`fruits` is an array written at 1:1; `[[…]]` cannot add to it"
        );
        assert_eq!(at("[[a]]\n[a]", 2, 2), "`a` is already defined at 1:3");
        assert_eq!(at("[a]\n[[a]]", 2, 3), "`a` is already defined at 1:2");
    }

    #[test]
    fn line_endings_bom_and_blank_lines() {
        let root = ok("\u{feff}a = 1\r\n\r\n  # comment\r\n\tb = 2 # trailing");
        assert_eq!(int(&root, "b"), 2);
        assert_eq!(root.items[1].key_pos, Pos::new(4, 2));
        assert_eq!(at("a = 1\rb = 2", 1, 6), "a carriage return must be followed by a line feed");
        assert!(ok("").items.is_empty());
        assert!(ok("\n\n# only comments\n").items.is_empty());
    }

    #[test]
    fn key_errors() {
        assert_eq!(at("a", 1, 2), "expected `=` after `a`, found the end of the file");
        assert_eq!(at("a b = 1", 1, 3), "expected `=` after `a`, found `b`");
        assert_eq!(at("a =", 1, 4), "expected a value, found the end of the file");
        assert_eq!(at("a =\nb = 1", 1, 4), "expected a value, found the end of the line");
        assert_eq!(at("a. = 1", 1, 4), "expected a key, found `=`");
        assert_eq!(at("= 1", 1, 1), "expected a key, found `=`");
        assert_eq!(at("a = 1\na = 2", 2, 1), "`a` is already defined at 1:1");
    }

    #[test]
    fn errors_keep_what_came_before() {
        let Err(failure) = parse("[debug]\nserial = true\n[boot]\ntimeout = \n") else { panic!() };
        assert_eq!(failure.error.pos, Pos::new(4, 11));
        assert!(matches!(kind(&failure.partial, "debug.serial"), Kind::Boolean(true)));
    }

    #[test]
    fn depth_is_bounded() {
        let deep = format!("a = {}{}", "[".repeat(100), "]".repeat(100));
        assert_eq!(at(&deep, 1, 38), "values may nest at most 32 deep");
        let header = format!("[{}]", vec!["a"; 40].join("."));
        assert_eq!(at(&header, 1, 66), "keys may have at most 32 parts");
        let ok_depth = format!("a = {}{}", "[".repeat(32), "]".repeat(32));
        ok(&ok_depth);
    }

    #[test]
    fn type_names() {
        assert_eq!(Kind::Integer(1).type_name(), "an integer");
        assert_eq!(Kind::Table(Table::default()).type_name(), "a table");
    }
}
