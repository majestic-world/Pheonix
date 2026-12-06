use std::mem;

use serde_json::Value;

use super::{Event, Wire, string};

// Per-block assistant snapshots lack indexes and may precede sibling snapshots.
// The tool-use id survives both the streaming and final encodings.
pub(super) fn key(block: &Value, message: &str, index: u64) -> String {
    match block["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => format!("claude:code:{id}"),
        None => super::block_key(message, index),
    }
}

#[derive(Clone, Copy)]
pub(super) enum CodeTool {
    Write,
    Edit,
}

impl CodeTool {
    pub(super) fn from_block(block: &Value) -> Option<Self> {
        if string(block, "type") != "tool_use" {
            return None;
        }
        match string(block, "name") {
            "Write" => Some(Self::Write),
            "Edit" => Some(Self::Edit),
            _ => None,
        }
    }

    fn field(self, name: &str) -> Field {
        match (self, name) {
            (_, "file_path") => Field::Path,
            (Self::Edit, "old_string") => Field::Lines('-'),
            (Self::Write, "content") | (Self::Edit, "new_string") => Field::Lines('+'),
            _ => Field::Ignore,
        }
    }

    pub(super) fn snapshot(self, key: String, mut input: Value, done: bool, io: &mut Wire) -> bool {
        let mut lines = Lines::default();
        let mut text = String::new();
        let fields: &[(&str, char)] = match self {
            Self::Write => &[("content", '+')],
            Self::Edit => &[("old_string", '-'), ("new_string", '+')],
        };
        for &(name, sign) in fields {
            for c in string(&input, name).chars() {
                lines.push(sign, c, &mut text);
            }
        }
        let path = match input.get_mut("file_path").map(Value::take) {
            Some(Value::String(path)) => Some(path),
            _ => None,
        };
        let had_text = !text.is_empty();
        io.emit(Event::Code { key, path, text, append: false, done });
        had_text
    }
}

#[derive(Default)]
struct Lines {
    // None at the start of a line (including the very first one).
    open: Option<char>,
}

impl Lines {
    fn push(&mut self, sign: char, c: char, out: &mut String) {
        if self.open != Some(sign) {
            if self.open.is_some() {
                out.push('\n'); // Separate old/new text even when the old text had no final LF.
            }
            out.push(sign);
        }
        out.push(c);
        self.open = (c != '\n').then_some(sign);
    }
}

#[derive(Clone, Copy)]
enum Field {
    MemberName,
    Path,
    Lines(char),
    Ignore,
}

// partial_json is a sequence of fragments of ONE object, not freestanding JSON.
// Track only top-level string members; nested values and other scalar types are
// irrelevant. Never retain source bytes after delivering their decoded characters.
pub(super) struct CodeInput {
    tool: CodeTool,
    depth: usize,
    field: Field,
    quoted: Option<Field>,
    escape: Escape,
    token: String, // Only a member name or an unfinished path, never the source.
    lines: Lines,
    replace_first_text: bool,
    invalid: bool,
}

impl CodeInput {
    pub(super) fn new(tool: CodeTool, replace_first_text: bool) -> Self {
        Self {
            tool,
            depth: 0,
            field: Field::MemberName,
            quoted: None,
            escape: Escape::Plain,
            token: String::new(),
            lines: Lines::default(),
            replace_first_text,
            invalid: false,
        }
    }

    pub(super) fn fragment(&mut self, key: &str, fragment: &str, io: &mut Wire) {
        if self.invalid {
            return;
        }
        let mut path = None;
        let mut text = String::new();
        for c in fragment.chars() {
            if let Some(target) = self.quoted {
                match self.escape.decode(c) {
                    Some(Piece::Pending) => {}
                    Some(Piece::Char(c)) => match target {
                        Field::MemberName | Field::Path => self.token.push(c),
                        Field::Lines(sign) => self.lines.push(sign, c, &mut text),
                        Field::Ignore => {}
                    },
                    Some(Piece::End) => {
                        self.quoted = None;
                        match target {
                            Field::MemberName => {
                                self.field = self.tool.field(&self.token);
                                self.token.clear();
                            }
                            Field::Path => path = Some(mem::take(&mut self.token)),
                            _ => {}
                        }
                    }
                    None => {
                        self.invalid = true; // Do not invent text; a final snapshot can still reconcile.
                        break;
                    }
                }
            } else {
                match c {
                    '{' | '[' => self.depth += 1,
                    '}' | ']' => self.depth = self.depth.saturating_sub(1),
                    ',' if self.depth == 1 => self.field = Field::MemberName,
                    '"' => {
                        self.quoted = Some(if self.depth == 1 { self.field } else { Field::Ignore });
                    }
                    _ => {}
                }
            }
        }
        if path.is_some() || !text.is_empty() {
            let replace = !text.is_empty() && mem::take(&mut self.replace_first_text);
            io.emit(Event::Code { key: key.to_owned(), path, text, append: !replace, done: false });
        }
    }
}

enum Piece {
    Pending,
    End,
    Char(char),
}

#[derive(Clone, Copy)]
enum Escape {
    Plain,
    Slash,
    Hex { value: u16, digits: u8, high: Option<u16> },
    PairSlash(u16),
    PairU(u16),
}

impl Escape {
    // The stream can stop between any two characters of an escape, including
    // between the two UTF-16 units of a supplementary Unicode scalar.
    fn decode(&mut self, c: char) -> Option<Piece> {
        match *self {
            Self::Plain => match c {
                '"' => return Some(Piece::End),
                '\\' => *self = Self::Slash,
                '\0'..='\x1f' => return None,
                _ => return Some(Piece::Char(c)),
            },
            Self::Slash if c == 'u' => *self = Self::hex(None),
            Self::Slash => {
                *self = Self::Plain;
                return Some(Piece::Char(match c {
                    '\\' | '"' | '/' => c,
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    _ => return None,
                }));
            }
            Self::Hex { value, digits, high } => {
                let value = (value << 4) | c.to_digit(16)? as u16;
                if digits < 3 {
                    *self = Self::Hex { value, digits: digits + 1, high };
                } else if let Some(high) = high {
                    if !(0xdc00..=0xdfff).contains(&value) {
                        return None;
                    }
                    let scalar = 0x10000 + (u32::from(high - 0xd800) << 10) + u32::from(value - 0xdc00);
                    *self = Self::Plain;
                    return char::from_u32(scalar).map(Piece::Char);
                } else if (0xd800..=0xdbff).contains(&value) {
                    *self = Self::PairSlash(value);
                } else {
                    *self = Self::Plain;
                    return char::from_u32(value.into()).map(Piece::Char);
                }
            }
            Self::PairSlash(high) if c == '\\' => *self = Self::PairU(high),
            Self::PairU(high) if c == 'u' => *self = Self::hex(Some(high)),
            Self::PairSlash(_) | Self::PairU(_) => return None,
        }
        Some(Piece::Pending)
    }

    fn hex(high: Option<u16>) -> Self {
        Self::Hex { value: 0, digits: 0, high }
    }
}
