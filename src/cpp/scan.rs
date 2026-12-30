//! `sscanf`, as far as the rules use it.

/// What one conversion reads and how much of it fits.
#[derive(Debug, PartialEq)]
pub(crate) enum Scanned {
    Int(i64),
    Float(f64),
    Text(String),
}

struct Conversion {
    skipped: bool,
    width: usize,
    size: String,
    kind: char,
    /// For `%[…]`: the letters, and whether they are those that end it.
    set: Option<(Vec<(char, char)>, bool)>,
}

fn conversion(format: &[char], at: &mut usize) -> Option<Conversion> {
    let mut next = || {
        *at += 1;
        format.get(*at - 1).copied()
    };
    let mut c = next()?;
    let skipped = c == '*';
    if skipped {
        c = next()?;
    }
    let mut width = 0;
    while let Some(digit) = c.to_digit(10) {
        width = width * 10 + digit as usize;
        c = next()?;
    }
    let mut size = String::new();
    while matches!(c, 'h' | 'l' | 'z' | 'j') {
        size.push(c);
        c = next()?;
    }
    let mut set = None;
    if c == '[' {
        let mut letters = Vec::new();
        let mut letter = next()?;
        let ends = letter == '^';
        if ends {
            letter = next()?;
        }
        while letter != ']' || letters.is_empty() {
            letters.push(letter);
            letter = next()?;
        }
        let mut ranges = Vec::new();
        let mut i = 0;
        while i < letters.len() {
            let is_range = i + 2 < letters.len() && letters[i + 1] == '-';
            ranges.push((letters[i], letters[if is_range { i + 2 } else { i }]));
            i += if is_range { 3 } else { 1 };
        }
        set = Some((ranges, ends));
    }
    Some(Conversion { skipped, width: if width == 0 { usize::MAX } else { width }, size, kind: c, set })
}

fn whole(text: &[char], c: &Conversion) -> Option<(i64, usize)> {
    let mut at = 0;
    let negative = matches!(text.first(), Some('-'));
    if matches!(text.first(), Some('-' | '+')) {
        at = 1;
    }
    let prefix = |at: usize| text.get(at) == Some(&'0') && matches!(text.get(at + 1), Some('x' | 'X'));
    let radix = match c.kind {
        'x' | 'X' => 16,
        'o' => 8,
        'i' if prefix(at) => 16,
        _ => 10,
    };
    if radix == 16 && prefix(at) && text.get(at + 2).is_some_and(|d| d.is_ascii_hexdigit()) {
        at += 2;
    }
    let (start, mut value) = (at, 0i128);
    while let Some(digit) = text.get(at).filter(|_| at < c.width).and_then(|d| d.to_digit(radix)) {
        value = (value * i128::from(radix) + i128::from(digit)).min(u64::MAX.into());
        at += 1;
    }
    if at == start {
        return None;
    }
    let value = if negative { -value } else { value };
    let unsigned = matches!(c.kind, 'u' | 'x' | 'X' | 'o');
    // What does not fit in 64 bits becomes the nearest that does.
    let value = if unsigned { value as i64 } else { value.clamp(i64::MIN.into(), i64::MAX.into()) as i64 };
    Some((
        match (&*c.size, unsigned) {
            ("h", false) => i64::from(value as i16),
            ("h", true) => i64::from(value as u16),
            ("hh", false) => i64::from(value as i8),
            ("hh", true) => i64::from(value as u8),
            ("", false) => i64::from(value as i32),
            ("", true) => i64::from(value as u32),
            _ => value,
        },
        at,
    ))
}

fn fraction(text: &[char], width: usize) -> Option<(f64, usize)> {
    let most = text.len().min(width);
    let fits = |c: &char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E');
    let end = text[..most].iter().position(|c| !fits(c)).unwrap_or(most);
    (1..=end).rev().find_map(|end| Some((text[..end].iter().collect::<String>().parse().ok()?, end)))
}

/// What C counts as space, which is less than Unicode does.
pub(crate) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}

/// The values of all conversions, one entry each, or `None` for the count if
/// the text ended before the first.
pub(crate) fn scan(text: &str, format: &str) -> (Option<usize>, Vec<Scanned>) {
    let (text, format): (Vec<char>, Vec<char>) = (text.chars().collect(), format.chars().collect());
    let (mut at, mut f) = (0, 0);
    let mut found = Vec::new();
    let skip = |at: &mut usize| {
        while text.get(*at).is_some_and(|c| is_space(*c)) {
            *at += 1;
        }
    };
    let mut ended = false;
    let mut count = 0;
    while f < format.len() {
        let c = format[f];
        f += 1;
        if is_space(c) {
            skip(&mut at);
            continue;
        }
        if c != '%' || format.get(f) == Some(&'%') {
            if c == '%' {
                f += 1;
                skip(&mut at);
            }
            if text.get(at) != Some(&c) {
                ended = at >= text.len();
                break;
            }
            at += 1;
            continue;
        }
        let Some(c) = conversion(&format, &mut f) else { break };
        if !matches!(c.kind, 'c' | '[' | 'n') {
            skip(&mut at);
        }
        let rest = &text[at.min(text.len())..];
        // Tells how far it came and counts for nothing.
        if c.kind == 'n' {
            if !c.skipped {
                found.push(Scanned::Int(at as i64));
            }
            continue;
        }
        if rest.is_empty() {
            ended = true;
            break;
        }
        let take = |fits: &dyn Fn(char) -> bool| {
            let end = rest.iter().take(c.width).take_while(|l| fits(**l)).count();
            (end > 0).then(|| (Scanned::Text(rest[..end].iter().collect()), end))
        };
        let value = match (&c.set, c.kind) {
            (Some((letters, ends)), _) => {
                take(&|l| letters.iter().any(|(low, high)| (*low..=*high).contains(&l)) != *ends)
            }
            (_, 's') => take(&|l| !is_space(l)),
            (_, 'c') => Some((Scanned::Int(rest[0] as i64), 1)),
            (_, 'f' | 'g' | 'e') => fraction(rest, c.width).map(|(v, n)| (Scanned::Float(v), n)),
            _ => whole(rest, &c).map(|(v, n)| (Scanned::Int(v), n)),
        };
        let Some((value, length)) = value else { break };
        at += length;
        if !c.skipped {
            count += 1;
            found.push(value);
        }
    }
    (if count == 0 && ended { None } else { Some(count) }, found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, format: &str) -> String {
        let (count, found) = scan(text, format);
        let found: Vec<String> = found
            .into_iter()
            .map(|f| match f {
                Scanned::Int(v) => v.to_string(),
                Scanned::Float(v) => v.to_string(),
                Scanned::Text(t) => format!("'{t}'"),
            })
            .collect();
        format!("{} {}", count.map_or(-1, |c| c as i64), found.join(" ")).trim_end().to_owned()
    }

    #[test]
    fn reads_like_c() {
        assert_eq!(read("prontera 150 -20", "%15s %6hd %6hd"), "3 'prontera' 150 -20");
        assert_eq!(read("prontera,150,20", "%15[^,],%6hd,%6hd"), "3 'prontera' 150 20");
        assert_eq!(read("\"Old Blue Box\" 5", "\"%99[^\"]\" %11d %11d"), "2 'Old Blue Box' 5");
        assert_eq!(read("Red_Potion 5", "\"%99[^\"]\" %11d"), "0");
        assert_eq!(read("", "%23[^\n]"), "-1");
        assert_eq!(read("Big Bob  ", "%23[^\n]"), "1 'Big Bob  '");
        assert_eq!(read("ff8800 hello you", "%20lx %199[^\n]"), "2 16746496 'hello you'");
        assert_eq!(read("abcdef", "%3s%2s"), "2 'abc' 'de'");
        assert_eq!(read("70000 x", "%6hu %6hu"), "1 4464");
        assert_eq!(read("1.5 -2 3e1", "%f %f %f"), "3 1.5 -2 30");
        assert_eq!(read("$@list[12]", "%31[^[][%u]"), "2 '$@list' 12");
        assert_eq!(read("a_b1/c!", "%1023[A-Za-z0-9/_]"), "1 'a_b1/c'");
        assert_eq!(read("5 6", "%*d %d"), "1 6");
        assert_eq!(read("x", "%d"), "0");
        assert_eq!(read("5000", "%11d%n"), "1 5000 4");
        assert_eq!(read("duplicate(x)", "duplicate%n"), "0 9");
        assert_eq!(read("dup", "duplicate%n"), "-1");
        assert_eq!(read("5", "%*d %d"), "-1");
        assert_eq!(read("ffffffffffffffff", "%16lx"), "1 -1");
        assert_eq!(read("99999999999999999999", "%d"), "1 -1");
        assert_eq!(read("-99999999999999999999", "%lld"), "1 -9223372036854775808");
        assert_eq!(read(",501:-1,502:7", ",%u:%11d"), "2 501 -1");
        assert_eq!(read("5,6,Poring", "%*[^,],%6hd,%6hd"), "1 6");
        assert_eq!(read("a: b c\r\n", "%63[^:]: %1023[^\r\n]"), "2 'a' 'b c'");
        assert_eq!(read("1,2", "%6hd,%6hd,%15[^,],%6hd"), "2 1 2");
    }
}
