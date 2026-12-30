//! Reads NPC files: `place <tab> type <tab> name <tab> details`.

use std::sync::Arc;

use crate::compile::{Names, Program, compile};
use crate::lex::{Lexer, SyntaxError, Token};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub map: String,
    pub x: u16,
    pub y: u16,
    /// Facing direction of an NPC.
    pub dir: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShopKind {
    Zeny,
    Cash,
    Item,
    Point,
    Market,
    /// Items for items.
    Barter,
}

/// Something in a shop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ware {
    pub item: u32,
    /// -1 means the price in the item database.
    pub price: i64,
    /// How many there are, or -1.
    pub amount: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shop {
    pub kind: ShopKind,
    pub wares: Vec<Ware>,
    /// The item or variable that it takes instead of zeny.
    pub currency: String,
    /// Whether merchants pay less.
    pub discount: bool,
}

#[derive(Debug)]
pub enum Entry {
    Function {
        name: String,
        program: Arc<Program>,
    },
    Script {
        /// `None` for scripts without a place.
        place: Option<Place>,
        name: String,
        sprite: String,
        touch: Option<(u16, u16)>,
        disabled: bool,
        program: Arc<Program>,
    },
    Duplicate {
        place: Option<Place>,
        name: String,
        source: String,
        sprite: String,
        touch: Option<(u16, u16)>,
    },
    Shop {
        place: Option<Place>,
        name: String,
        sprite: String,
        shop: Arc<Shop>,
    },
    Warp {
        place: Place,
        name: String,
        span: (u16, u16),
        to: Place,
    },
    Monster {
        place: Place,
        span: (u16, u16),
        name: String,
        level: Option<u16>,
        /// An id or a database name.
        monster: String,
        count: u32,
        delay_ms: u64,
        random_ms: u64,
        event: Option<String>,
        boss: bool,
    },
    MapFlag {
        map: String,
        flag: String,
        value: String,
    },
}

/// Everything that could be read, and what could not.
pub fn parse(file: &str, text: &str, names: &Names) -> (Vec<Entry>, Vec<SyntaxError>) {
    let (mut entries, mut errors) = (Vec::new(), Vec::new());
    let mut line = 1;
    let mut rest = text;
    loop {
        let mut lexer = Lexer::new(rest, line);
        if let Err(e) = lexer.skip_space() {
            errors.push(e);
            break;
        }
        rest = &rest[lexer.position()..];
        line = lexer.line;
        if rest.is_empty() {
            break;
        }
        let end = rest.find('\n').unwrap_or(rest.len());
        let header = &rest[..end];
        let kind = header.split('\t').nth(1).unwrap_or("").trim();
        let word = kind.split(['(', ' ']).next().unwrap_or("").to_ascii_lowercase();
        let mut used = end;
        let mut body = None;
        if word == "script" {
            match body_of(rest, line) {
                Ok((start, stop)) => {
                    let first = line + rest[..start].matches('\n').count() as u32;
                    body = Some((&rest[start..stop], first));
                    used = stop + 1;
                }
                Err(e) => {
                    errors.push(e);
                    break;
                }
            }
        }
        // Only scripts may contain braces and quotes; elsewhere the rest may be a comment.
        let header = if body.is_some() {
            header
        } else {
            header.split("//").next().unwrap_or("").split("/*").next().unwrap_or("")
        };
        match entry(file, header, &word, body, names) {
            Ok(new) => entries.extend(new),
            Err(message) => match message {
                Failure::Syntax(e) => errors.push(e),
                Failure::Header(message) => errors.push(SyntaxError { line, message }),
            },
        }
        line += rest[..used].matches('\n').count() as u32;
        rest = &rest[used..];
    }
    (entries, errors)
}

/// Finds the outer braces, ignoring those in text and comments.
fn body_of(text: &str, line: u32) -> Result<(usize, usize), SyntaxError> {
    let header_end = text.find('\n').unwrap_or(text.len());
    // The name may contain anything, so only look after it.
    let details = text[..header_end].match_indices('\t').nth(2).map_or(header_end, |(at, _)| at);
    let Some(open) = text[details..].find('{').map(|at| details + at) else {
        return Err(SyntaxError { line, message: "the script has no body".into() });
    };
    let first_line = line + text[..open].matches('\n').count() as u32;
    let mut lexer = Lexer::new(&text[open..], first_line);
    let mut depth = 0;
    loop {
        match lexer.token()?.token {
            Token::Sym("{") => depth += 1,
            Token::Sym("}") => {
                depth -= 1;
                if depth == 0 {
                    return Ok((open + 1, open + lexer.position() - 1));
                }
            }
            Token::End => return Err(SyntaxError { line, message: "the script body is not closed".into() }),
            _ => {}
        }
    }
}

enum Failure {
    Syntax(SyntaxError),
    Header(String),
}

impl From<SyntaxError> for Failure {
    fn from(e: SyntaxError) -> Self {
        Self::Syntax(e)
    }
}

fn bad(message: impl Into<String>) -> Failure {
    Failure::Header(message.into())
}

fn number<T: std::str::FromStr>(text: Option<&str>) -> Option<T> {
    text?.trim().parse().ok()
}

/// `map,x,y,dir`, or `-` for none.
fn place(text: &str) -> Result<Option<Place>, Failure> {
    let text = text.trim();
    if text == "-" || text.starts_with("-,") || text.eq_ignore_ascii_case("floating") {
        return Ok(None);
    }
    let mut parts = text.split(',');
    let map = parts.next().unwrap_or("").trim().to_owned();
    let (Some(x), Some(y)) = (number(parts.next()), number(parts.next())) else {
        return Err(bad(format!("{text:?} is not a place")));
    };
    Ok(Some(Place { map, x, y, dir: number(parts.next()).unwrap_or(0) }))
}

/// `sprite,x,y` with an optional touch area.
fn looks(text: &str) -> (String, Option<(u16, u16)>) {
    let mut parts = text.split(',').map(|p| p.trim().trim_end_matches('{').trim());
    let sprite = parts.next().unwrap_or("").to_owned();
    let touch = number(parts.next()).zip(number(parts.next()));
    (sprite, touch)
}

fn entry(
    file: &str,
    header: &str,
    word: &str,
    body: Option<(&str, u32)>,
    names: &Names,
) -> Result<Option<Entry>, Failure> {
    let columns: Vec<&str> = header.splitn(4, '\t').collect();
    if let [map, _, flag, rest @ ..] = &columns[..]
        && word == "mapflag"
    {
        let value = rest.first().map_or("", |v| v.trim()).to_owned();
        return Ok(Some(Entry::MapFlag { map: map.trim().into(), flag: flag.trim().to_ascii_lowercase(), value }));
    }
    let kind = columns.get(1).copied().unwrap_or("").trim();
    // Blanks at the start belong to the name; scripts repeat them.
    let name = columns.get(2).copied().unwrap_or("").trim_end().to_owned();
    if let Some((body, line)) = body {
        let title = format!("{file} {name}");
        let program = Arc::new(compile(&title, body, line, names)?);
        if columns[0].trim().eq_ignore_ascii_case("function") {
            return Ok(Some(Entry::Function { name, program }));
        }
        let (sprite, touch) = looks(columns.get(3).copied().unwrap_or(""));
        let disabled = kind.to_ascii_uppercase().contains("DISABLED");
        return Ok(Some(Entry::Script { place: place(columns[0])?, name, sprite, touch, disabled, program }));
    }
    let details = columns.get(3).copied().unwrap_or("").trim();
    if columns.len() < 4 {
        return Err(bad(format!("unknown line {:?}", header.chars().take(60).collect::<String>())));
    }
    let mut parts = details.split(',');
    Ok(Some(match word {
        "duplicate" => {
            let source = kind.split_once('(').and_then(|(_, s)| s.rsplit_once(')')).map(|(s, _)| s.trim().to_owned());
            let source = source.ok_or_else(|| bad("duplicate() needs a name"))?;
            let (sprite, touch) = looks(details);
            Entry::Duplicate { place: place(columns[0])?, name, source, sprite, touch }
        }
        "warp" | "warp2" => {
            let from = place(columns[0])?.ok_or_else(|| bad("a warp needs a place"))?;
            let span = number(parts.next()).zip(number(parts.next()));
            let to = parts.next().map(|m| m.trim().to_owned()).zip(number(parts.next()).zip(number(parts.next())));
            let (Some(span), Some((map, (x, y)))) = (span, to) else {
                return Err(bad(format!("{details:?} is not a destination")));
            };
            Entry::Warp { place: from, name, span, to: Place { map, x, y, dir: 0 } }
        }
        "shop" | "cashshop" | "itemshop" | "pointshop" | "marketshop" => {
            let sprite = parts.next().unwrap_or("").trim().to_owned();
            let kind = match word {
                "shop" => ShopKind::Zeny,
                "cashshop" => ShopKind::Cash,
                "itemshop" => ShopKind::Item,
                "pointshop" => ShopKind::Point,
                _ => ShopKind::Market,
            };
            let mut shop = Shop { kind, wares: Vec::new(), currency: String::new(), discount: kind == ShopKind::Zeny };
            if let ShopKind::Item | ShopKind::Point = kind {
                let (currency, discount) =
                    parts.next().map(|p| p.split_once(':').unwrap_or((p, ""))).unwrap_or_default();
                shop.currency = currency.trim().to_owned();
                shop.discount = number(Some(discount)).is_some_and(|d: i64| d > 0);
            }
            for part in parts {
                let mut pair = part.trim().split(':');
                match number(pair.next()) {
                    Some(item) => shop.wares.push(Ware {
                        item,
                        price: number(pair.next()).unwrap_or(-1),
                        amount: number(pair.next()).unwrap_or(-1).max(-1),
                    }),
                    // Before the first item: whether discounts apply.
                    None => shop.discount = !part.trim().eq_ignore_ascii_case("no"),
                }
            }
            Entry::Shop { place: place(columns[0])?, name, sprite, shop: shop.into() }
        }
        "monster" | "boss_monster" => {
            let mut at = columns[0].split(',');
            let map = at.next().unwrap_or("").trim().to_owned();
            let [x, y, sx, sy] = [(); 4].map(|()| number(at.next()).unwrap_or(0));
            let (name, level) = match name.rsplit_once(',') {
                Some((name, level)) => (name.trim().to_owned(), number(Some(level))),
                None => (name, None),
            };
            let monster = parts.next().unwrap_or("").trim().to_owned();
            let count = number(parts.next()).ok_or_else(|| bad("a monster needs a count"))?;
            let delay_ms = number(parts.next()).unwrap_or(0);
            let random_ms = number(parts.next()).unwrap_or(0);
            let event = parts.next().map(str::trim).filter(|e| e.contains("::")).map(str::to_owned);
            let place = Place { map, x, y, dir: 0 };
            let boss = word == "boss_monster";
            Entry::Monster { place, span: (sx, sy), name, level, monster, count, delay_ms, random_ms, event, boss }
        }
        other => return Err(bad(format!("unknown type {other:?}"))),
    }))
}
