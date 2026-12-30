//! Reads the subset of YAML that rAthena's tables use: nested maps and lists
//! by indentation, plain and quoted values, and `|` and `>` text blocks. Much
//! faster than a full parser, which matters for a million lines.

use anyhow::{Context, bail};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Node {
    #[default]
    Null,
    Text(String),
    Map(Vec<(String, Node)>),
    List(Vec<Node>),
}

impl Node {
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries().iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn entries(&self) -> &[(String, Node)] {
        if let Node::Map(entries) = self { entries } else { &[] }
    }

    pub fn list(&self) -> &[Node] {
        if let Node::List(items) = self { items } else { &[] }
    }

    pub fn items(&self, key: &str) -> &[Node] {
        self.get(key).map_or(&[], Node::list)
    }

    pub fn as_text(&self) -> Option<&str> {
        if let Node::Text(text) = self { Some(text) } else { None }
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_text()
    }

    pub fn number<T: std::str::FromStr>(&self, key: &str) -> Option<T> {
        self.text(key)?.parse().ok()
    }

    pub fn flag(&self, key: &str) -> Option<bool> {
        self.text(key).map(|v| v.eq_ignore_ascii_case("true"))
    }

    /// Names set to true, as in `Jobs:`.
    pub fn flags(&self, key: &str) -> impl Iterator<Item = (&str, bool)> {
        let entries = self.get(key).map_or(&[][..], Node::entries);
        entries.iter().map(|(name, on)| (name.as_str(), on.as_text().is_some_and(|v| v.eq_ignore_ascii_case("true"))))
    }

    /// Later tables may repeat an entry to change some of its fields.
    pub fn merge(&mut self, newer: Node) {
        match (self, newer) {
            (Node::Map(old), Node::Map(new)) => {
                for (key, value) in new {
                    match old.iter_mut().find(|(k, _)| *k == key) {
                        Some((_, Node::List(drops))) if matches!(&*key, "Drops" | "MvpDrops") => {
                            merge_drops(drops, value);
                        }
                        Some((_, slot)) => slot.merge(value),
                        None => old.push((key, value)),
                    }
                }
            }
            (old, new) => *old = new,
        }
    }
}

/// Drops are added to the old ones, or replace the one at `Index`, counted
/// from 0; `Rate: 0` there takes it away.
fn merge_drops(old: &mut Vec<Node>, new: Node) {
    let Node::List(new) = new else {
        return old.clear();
    };
    for drop in new {
        match drop.number::<usize>("Index") {
            Some(index) if index < old.len() => old[index] = drop,
            _ => old.push(drop),
        }
    }
}

struct Line<'a> {
    number: usize,
    indent: usize,
    text: &'a str,
}

struct Parser<'a> {
    source: Vec<&'a str>,
    at: usize,
}

pub fn parse(text: &str) -> anyhow::Result<Node> {
    let mut parser = Parser { source: text.lines().collect(), at: 0 };
    let node = match parser.peek() {
        Some(line) => parser.block(line.indent)?,
        None => Node::Null,
    };
    if let Some(line) = parser.peek() {
        bail!("line {}: unexpected indentation", line.number);
    }
    Ok(node)
}

/// Cuts a comment that starts after white space, outside quotes.
fn without_comment(text: &str) -> &str {
    let mut quote = None;
    let mut before = b' ';
    for (at, c) in text.bytes().enumerate() {
        match (c, quote) {
            (b'"' | b'\'', None) if matches!(before, b' ' | b':') => quote = Some(c),
            (c, Some(q)) if c == q => quote = None,
            (b'#', None) if matches!(before, b' ' | b'\t') => return text[..at].trim_end(),
            _ => {}
        }
        before = c;
    }
    text.trim_end()
}

fn scalar(text: &str) -> Node {
    for quote in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            return Node::Text(inner.replace("\\\"", "\"").replace("''", "'"));
        }
    }
    if matches!(text, "" | "null" | "~") { Node::Null } else { Node::Text(text.into()) }
}

fn key_of(text: &str) -> Option<(&str, &str)> {
    let (key, value) = match text.find(": ") {
        Some(at) => (&text[..at], text[at + 2..].trim_start()),
        None => (text.strip_suffix(':')?, ""),
    };
    let key = key.trim();
    Some((key.strip_prefix('"').and_then(|k| k.strip_suffix('"')).unwrap_or(key), value))
}

impl<'a> Parser<'a> {
    /// The next line that is neither empty nor a comment.
    fn peek(&mut self) -> Option<Line<'a>> {
        while let Some(raw) = self.source.get(self.at) {
            let trimmed = raw.trim_start_matches(' ');
            if trimmed.trim().is_empty() || trimmed.starts_with(['#', '\u{feff}']) || trimmed.starts_with("---") {
                self.at += 1;
                continue;
            }
            let text = without_comment(trimmed);
            return Some(Line { number: self.at + 1, indent: raw.len() - trimmed.len(), text });
        }
        None
    }

    fn block(&mut self, indent: usize) -> anyhow::Result<Node> {
        let first = self.peek().context("a block is empty")?;
        if first.text.starts_with("- ") || first.text == "-" { self.sequence(indent) } else { self.map(indent) }
    }

    fn sequence(&mut self, indent: usize) -> anyhow::Result<Node> {
        let mut items = Vec::new();
        while let Some(line) = self.peek().filter(|l| l.indent == indent && l.text.starts_with('-')) {
            let rest = line.text[1..].trim_start();
            if rest.is_empty() {
                self.at += 1;
                let next = self.peek().filter(|l| l.indent > indent).map(|l| l.indent);
                items.push(next.map_or(Ok(Node::Null), |i| self.block(i))?);
            } else if key_of(rest).is_some() && !rest.starts_with(['"', '\'']) {
                items.push(self.map_after(line.indent + line.text.len() - rest.len(), Some((line.number, rest)))?);
            } else {
                self.at += 1;
                items.push(scalar(rest));
            }
        }
        Ok(Node::List(items))
    }

    fn map(&mut self, indent: usize) -> anyhow::Result<Node> {
        self.map_after(indent, None)
    }

    /// A map whose first line may share its line with the `-` of a list.
    fn map_after(&mut self, indent: usize, mut first: Option<(usize, &'a str)>) -> anyhow::Result<Node> {
        let mut entries: Vec<(String, Node)> = Vec::new();
        loop {
            let (number, text) = match first.take() {
                Some(line) => line,
                None => match self.peek().filter(|l| l.indent == indent && !l.text.starts_with("- ")) {
                    Some(line) => (line.number, line.text),
                    None => break,
                },
            };
            let (key, value) = key_of(text).with_context(|| format!("line {number}: {text:?} has no key"))?;
            self.at += 1;
            let node = match value {
                "" => match self.peek() {
                    Some(l) if l.indent > indent || (l.indent == indent && l.text.starts_with("- ")) => {
                        self.block(l.indent)?
                    }
                    _ => Node::Null,
                },
                "|" | "|-" | "|+" => Node::Text(self.literal(indent, "\n")),
                ">" | ">-" => Node::Text(self.literal(indent, " ")),
                _ => scalar(value),
            };
            entries.push((key.into(), node));
        }
        Ok(Node::Map(entries))
    }

    fn literal(&mut self, indent: usize, glue: &str) -> String {
        let mut lines = Vec::new();
        while let Some(raw) = self.source.get(self.at) {
            let depth = raw.len() - raw.trim_start_matches(' ').len();
            if !raw.trim().is_empty() && depth <= indent {
                break;
            }
            lines.push(raw.trim());
            self.at += 1;
        }
        lines.join(glue).trim_end().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_forms_rathena_uses() {
        let text = "# c\nHeader:\n  Type: X\nBody:\n  - Id: 1   # one\n    Name: \"A #1: b\"\n    Jobs:\n      All: true\n    Script: |\n      if (a) { # x\n        b;\n      }\n    Drops:\n      - Item: P\n        Rate: 5\n  - Id: 2\n    Text: >\n      a\n      b\n";
        let node = parse(text).unwrap();
        let body = node.items("Body");
        assert_eq!(body.len(), 2);
        assert_eq!(body[0].text("Name"), Some("A #1: b"));
        assert_eq!(body[0].number("Id"), Some(1));
        assert_eq!(body[0].flags("Jobs").collect::<Vec<_>>(), [("All", true)]);
        assert_eq!(body[0].text("Script"), Some("if (a) { # x\nb;\n}"));
        assert_eq!(body[0].items("Drops")[0].number("Rate"), Some(5));
        assert_eq!(body[1].text("Text"), Some("a b"));
        assert!(parse("a:\n    b: 1\n  c: 2\n").is_err());
    }
}
