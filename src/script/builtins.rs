//! Commands that need nothing from the game: numbers, text, arrays, time.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

use chrono::{Datelike, Local, Timelike};
use rand::RngExt;

use crate::value::{Scope, Symbol, Value, VarRef, parse_int};
use crate::vm::{Args, Flow, Host, Thread};

macro_rules! builtins {
    ($($name:ident $(= $alias:literal)*),* $(,)?) => {
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy)]
        enum Kind { $($name),* }

        static KINDS: LazyLock<HashMap<Symbol, Kind>> = LazyLock::new(|| {
            HashMap::from([$((Symbol::new(stringify!($name)), Kind::$name) $(, (Symbol::new($alias), Kind::$name))*),*])
        });
    };
}

builtins! {
    goto, callsub, callfunc, getarg, getargcount, set, setd, getd, freeloop,
    setarray, cleararray, copyarray, getarraysize, deletearray, getelementofarray, inarray, countinarray,
    rand, max = "maximum", min = "minimum", cap_value, pow, sqrt, distance, log10,
    getstrlen, charisalpha, charisupper, charislower, charat, setchar, insertchar, delchar,
    strtoupper, strtolower, ucfirst, lcfirst, ucwords, substr, explode, implode, sprintf, sscanf, strcmp, compare, strpos,
    replacestr, countstr, atoi, axtoi, strtol, swap,
    gettimetick, gettime, gettimestr,
}

/// Names of every command in this module.
pub fn names() -> impl Iterator<Item = Symbol> {
    KINDS.keys().copied()
}

pub(crate) fn find<H: Host>(name: Symbol) -> Option<impl Fn(&mut Thread, &mut H, Args) -> Result<Flow, String>> {
    let kind = *KINDS.get(&name)?;
    Some(move |t: &mut Thread, h: &mut H, args: Args| run(kind, t, h, args))
}

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
const MAX_ELEMENTS: i64 = 100_000;

fn index(v: i64) -> Result<u32, String> {
    u32::try_from(v).ok().filter(|v| *v <= i32::MAX as u32).ok_or_else(|| format!("index {v} is out of range"))
}

fn run<H: Host>(kind: Kind, t: &mut Thread, h: &mut H, args: Args) -> Result<Flow, String> {
    use Kind::*;
    let value = match kind {
        goto => {
            let Some(Value::Label(pc)) = args.raw(0) else {
                return Err("the label does not exist".into());
            };
            t.jump(*pc);
            Value::Int(0)
        }
        callsub => {
            let Some(Value::Label(pc)) = args.raw(0) else {
                return Err("the label does not exist".into());
            };
            let program = t.program.clone();
            t.enter(h, program, *pc, args.0[1..].to_vec())?;
            return Ok(Flow::Call);
        }
        callfunc => {
            let name = t.text(h, &args, 0)?;
            let program = h.function(Symbol::new(&name)).ok_or_else(|| format!("function {name} does not exist"))?;
            t.enter(h, program, 0, args.0[1..].to_vec())?;
            return Ok(Flow::Call);
        }
        getarg => {
            let n = t.int(h, &args, 0)?;
            let arg = usize::try_from(n).ok().and_then(|n| t.call_args().get(n)).cloned();
            arg.or_else(|| args.raw(1).cloned()).ok_or_else(|| format!("argument {n} was not given"))?
        }
        getargcount => Value::Int(t.call_args().len() as i64),
        set => {
            let var = args.var(0)?;
            let value = args.raw(1).cloned().ok_or("a value is missing")?;
            write_for(t, h, &args, var, value)?;
            Value::Ref(var)
        }
        getd | setd => {
            let name = t.text(h, &args, 0)?;
            let var = dynamic(t, &name)?;
            if let Some(value) = args.raw(1).filter(|_| matches!(kind, setd)).cloned() {
                write_for(t, h, &args, var, value)?;
            }
            Value::Ref(var)
        }
        freeloop => {
            t.limited = t.int_or(h, &args, 0, 1)? == 0;
            Value::Int((!t.limited).into())
        }

        setarray => {
            let var = args.var(0)?;
            for (i, value) in args.0[1..].iter().enumerate() {
                t.write(h, var.at(var.index + i as u32), value.clone())?;
            }
            Value::Int(0)
        }
        cleararray => {
            let var = args.var(0)?;
            let value = t.value(h, &args.0.get(1).cloned().ok_or("a value is missing")?)?;
            for i in 0..t.int(h, &args, 2)?.clamp(0, MAX_ELEMENTS) as u32 {
                t.write(h, var.at(var.index + i), value.clone())?;
            }
            Value::Int(0)
        }
        copyarray => {
            let (to, from) = (args.var(0)?, args.var(1)?);
            let available = t.array_len(h, from).saturating_sub(from.index);
            let count = (t.int(h, &args, 2)?.clamp(0, MAX_ELEMENTS) as u32).min(available);
            let values: Vec<_> = (0..count).map(|i| t.read(h, from.at(from.index + i))).collect::<Result<_, _>>()?;
            for (i, value) in values.into_iter().enumerate() {
                t.write(h, to.at(to.index + i as u32), value)?;
            }
            Value::Int(0)
        }
        getarraysize => Value::Int(t.array_len(h, args.var(0)?).into()),
        deletearray => {
            let var = args.var(0)?;
            let end = t.array_len(h, var);
            let count = match args.len() {
                1 => end,
                _ => t.int(h, &args, 1)?.clamp(0, end.into()) as u32,
            };
            for i in var.index..end {
                let next = i.saturating_add(count);
                let value = if next < end { t.read(h, var.at(next))? } else { var.empty() };
                t.write(h, var.at(i), value)?;
            }
            Value::Int(0)
        }
        getelementofarray => Value::Ref(args.var(0)?.at(index(t.int(h, &args, 1)?)?)),
        inarray => {
            let var = args.var(0)?;
            let wanted = t.value(h, args.raw(1).ok_or("a value is missing")?)?;
            let same =
                |v: Value| if var.text { v.as_text() == wanted.as_text() } else { v.as_int() == wanted.as_int() };
            let mut found = -1;
            for i in 0..t.array_len(h, var) {
                if same(t.read(h, var.at(i))?) {
                    found = i.into();
                    break;
                }
            }
            Value::Int(found)
        }
        countinarray => {
            let (a, b) = (args.var(0)?, args.var(1)?);
            let read = |t: &Thread, h: &mut H, v: VarRef| {
                (v.index..t.array_len(h, v)).map(|i| t.read(h, v.at(i))).collect::<Result<Vec<_>, _>>()
            };
            let (x, y) = (read(t, h, a)?, read(t, h, b)?);
            if x.len().saturating_mul(y.len()) > 1_000_000 {
                return Err("the arrays are too large".into());
            }
            Value::Int(x.iter().map(|v| y.iter().filter(|w| *w == v).count() as i64).sum())
        }

        rand => {
            let (low, high) = match args.len() {
                1 => (0, t.int(h, &args, 0)?.saturating_sub(1)),
                _ => {
                    let (a, b) = (t.int(h, &args, 0)?, t.int(h, &args, 1)?);
                    (a.min(b), a.max(b))
                }
            };
            Value::Int(if high <= low { low } else { ::rand::rng().random_range(low..=high) })
        }
        max | min => {
            let mut all = Vec::new();
            for (n, raw) in args.0.iter().enumerate() {
                match raw {
                    Value::Ref(var) if t.array_len(h, *var) > 1 && var.index == 0 => {
                        for i in 0..t.array_len(h, *var) {
                            all.push(t.read(h, var.at(i))?.as_int());
                        }
                    }
                    _ => all.push(t.int(h, &args, n)?),
                }
            }
            let found = if matches!(kind, max) { all.iter().max() } else { all.iter().min() };
            Value::Int(*found.ok_or("a value is missing")?)
        }
        cap_value => {
            let (v, low, high) = (t.int(h, &args, 0)?, t.int(h, &args, 1)?, t.int(h, &args, 2)?);
            Value::Int(v.min(high).max(low))
        }
        pow => Value::Int((t.int(h, &args, 0)? as f64).powf(t.int(h, &args, 1)? as f64) as i64),
        sqrt => Value::Int((t.int(h, &args, 0)?.max(0) as f64).sqrt() as i64),
        log10 => Value::Int((t.int(h, &args, 0)?.max(1) as f64).log10() as i64),
        distance => {
            let [x0, y0, x1, y1] = [0, 1, 2, 3].map(|n| t.int(h, &args, n));
            Value::Int(x0?.abs_diff(x1?).max(y0?.abs_diff(y1?)) as i64)
        }

        getstrlen => Value::Int(t.text(h, &args, 0)?.len() as i64),
        charisalpha | charisupper | charislower | charat => {
            let (text, at) = (t.text(h, &args, 0)?, t.int_or(h, &args, 1, 0)?);
            let c = usize::try_from(at).ok().and_then(|at| text.as_bytes().get(at)).copied();
            match kind {
                charisalpha => c.is_some_and(|c| c.is_ascii_alphabetic()).into(),
                charisupper => c.is_some_and(|c| c.is_ascii_uppercase()).into(),
                charislower => c.is_some_and(|c| c.is_ascii_lowercase()).into(),
                _ => Value::text(c.map(|c| char::from(c).to_string()).unwrap_or_default()),
            }
        }
        setchar | insertchar => {
            let (mut text, new) = (t.text(h, &args, 0)?.as_bytes().to_vec(), t.text(h, &args, 1)?);
            let at = t.int(h, &args, 2)?;
            if let Some(c) = new.bytes().next() {
                if matches!(kind, insertchar) {
                    text.insert(at.clamp(0, text.len() as i64) as usize, c);
                } else if let Some(old) = usize::try_from(at).ok().and_then(|at| text.get_mut(at)) {
                    *old = c;
                }
            }
            Value::text(String::from_utf8_lossy(&text))
        }
        delchar => {
            let (mut text, at) = (t.text(h, &args, 0)?.as_bytes().to_vec(), t.int(h, &args, 1)?);
            if let Some(at) = usize::try_from(at).ok().filter(|at| *at < text.len()) {
                text.remove(at);
            }
            Value::text(String::from_utf8_lossy(&text))
        }
        strtoupper => Value::text(t.text(h, &args, 0)?.to_ascii_uppercase()),
        strtolower => Value::text(t.text(h, &args, 0)?.to_ascii_lowercase()),
        ucfirst | lcfirst | ucwords => {
            let text = t.text(h, &args, 0)?;
            let mut start = true;
            let changed = text.chars().map(|c| {
                let change = std::mem::replace(&mut start, matches!(kind, ucwords) && c == ' ');
                match (change, kind) {
                    (true, lcfirst) => c.to_ascii_lowercase(),
                    (true, _) => c.to_ascii_uppercase(),
                    _ => c,
                }
            });
            Value::text(changed.collect::<String>())
        }
        substr => {
            let (text, start, end) = (t.text(h, &args, 0)?, t.int(h, &args, 1)?, t.int(h, &args, 2)?);
            let part = if start >= 0 && start <= end && end < text.len() as i64 {
                &text.as_bytes()[start as usize..=end as usize]
            } else {
                b""
            };
            Value::text(String::from_utf8_lossy(part))
        }
        explode => {
            let var = args.var(0)?;
            let (text, by) = (t.text(h, &args, 1)?, t.text(h, &args, 2)?);
            let parts: Vec<Value> = match by.chars().next() {
                Some(c) => text.split(c).map(Value::text).collect(),
                None => vec![Value::Str(text)],
            };
            for (i, part) in parts.into_iter().enumerate() {
                t.write(h, var.at(var.index + i as u32), part)?;
            }
            Value::Int(0)
        }
        implode => {
            let var = args.var(0)?;
            let glue = if args.len() > 1 { t.text(h, &args, 1)? } else { "".into() };
            let parts: Vec<_> =
                (0..t.array_len(h, var)).map(|i| Ok(t.read(h, var.at(i))?.as_text())).collect::<Result<_, String>>()?;
            Value::text(if parts.is_empty() { "NULL".into() } else { parts.join(&*glue) })
        }
        sprintf => Value::text(format(t, h, &args)?),
        sscanf => {
            let (text, format) = (t.text(h, &args, 0)?, t.text(h, &args, 1)?);
            if text.is_empty() && !format.is_empty() {
                return Ok(Flow::Value(Value::Int(-1)));
            }
            let found = scan(&text, &format)?;
            // Like rAthena: all of it, or -1.
            let mut result = found.len() as i64;
            for n in 0..args.len() - 2 {
                match found.get(n) {
                    Some(value) => t.write(h, args.var(n + 2)?, value.clone())?,
                    None => result = -1,
                }
            }
            Value::Int(result)
        }
        strcmp => {
            let (a, b) = (t.text(h, &args, 0)?, t.text(h, &args, 1)?);
            Value::Int(a.cmp(&b) as i64)
        }
        compare => {
            let (a, b) = (t.text(h, &args, 0)?, t.text(h, &args, 1)?);
            a.to_ascii_lowercase().contains(&b.to_ascii_lowercase()).into()
        }
        strpos => {
            let (text, part) = (t.text(h, &args, 0)?, t.text(h, &args, 1)?);
            let from = usize::try_from(t.int_or(h, &args, 2, 0)?).unwrap_or(0);
            let found = text.get(from..).filter(|_| !part.is_empty()).and_then(|rest| rest.find(&*part));
            Value::Int(found.map_or(-1, |at| (at + from) as i64))
        }
        replacestr => {
            let (text, old, new) = (t.text(h, &args, 0)?, t.text(h, &args, 1)?, t.text(h, &args, 2)?);
            if old.is_empty() {
                return Err("nothing to search for".into());
            }
            let (ignore_case, count) = (t.int_or(h, &args, 3, 1)? == 0, t.int_or(h, &args, 4, i64::MAX)?);
            Value::text(replace(&text, &old, &new, ignore_case, count))
        }
        countstr => {
            let (text, part) = (t.text(h, &args, 0)?, t.text(h, &args, 1)?);
            let exact = t.int_or(h, &args, 2, 1)? != 0;
            Value::Int(match (part.is_empty(), exact) {
                (true, _) => 0,
                (_, true) => text.matches(&*part).count() as i64,
                (_, false) => text.to_ascii_lowercase().matches(&part.to_ascii_lowercase()).count() as i64,
            })
        }
        atoi => Value::Int(parse_int(&t.text(h, &args, 0)?)),
        axtoi | strtol => {
            let text = t.text(h, &args, 0)?;
            let base = if matches!(kind, axtoi) { 16 } else { t.int(h, &args, 1)?.clamp(0, 36) as u32 };
            let value = crate::value::parse_based(&text, base);
            Value::Int(if matches!(kind, axtoi) { value.min(i32::MAX.into()) } else { value })
        }
        swap => {
            let (a, b) = (args.var(0)?, args.var(1)?);
            let (x, y) = (t.read(h, a)?, t.read(h, b)?);
            t.write(h, a, y)?;
            t.write(h, b, x)?;
            Value::Int(0)
        }

        gettimetick => Value::Int(match t.int(h, &args, 0)? {
            1 => Local::now().num_seconds_from_midnight().into(),
            2 => Local::now().timestamp(),
            _ => STARTED.elapsed().as_millis() as i64,
        }),
        gettime => {
            let now = Local::now();
            Value::Int(match t.int(h, &args, 0)? {
                1 => now.second().into(),
                2 => now.minute().into(),
                3 => now.hour().into(),
                4 => now.weekday().num_days_from_sunday().into(),
                5 => now.day().into(),
                6 => now.month().into(),
                7 => now.year().into(),
                8 => now.ordinal0().into(),
                9 => i64::from(now.year()) * 10_000 + i64::from(now.month() * 100 + now.day()),
                _ => -1,
            })
        }
        gettimestr => {
            let (format, limit) = (t.text(h, &args, 0)?, t.int(h, &args, 1)?.max(0) as usize);
            let when = match t.int_or(h, &args, 2, 0)? {
                0 => Local::now(),
                then => {
                    chrono::DateTime::from_timestamp(then, 0).ok_or("the time is out of range")?.with_timezone(&Local)
                }
            };
            let items: Vec<_> = chrono::format::StrftimeItems::new(&format).collect();
            if items.contains(&chrono::format::Item::Error) {
                return Err("unknown time format".into());
            }
            let text = when.format_with_items(items.into_iter()).to_string();
            Value::text(text.chars().take(limit).collect::<String>())
        }
    };
    Ok(Flow::Value(value))
}

/// `getd("$array[3]")`: a variable whose name was put together by the script.
/// `set` and `setd`, whose third argument is the character it is about.
fn write_for<H: Host>(t: &mut Thread, h: &mut H, args: &Args, var: VarRef, value: Value) -> Result<(), String> {
    let of_player = matches!(var.scope, Scope::Character | Scope::CharacterTemp | Scope::Account | Scope::Param);
    if args.raw(2).is_none() || !of_player {
        return t.write(h, var, value);
    }
    let (character, value) = (t.int(h, args, 2)?, t.value(h, &value)?);
    let value = if var.text { Value::text(value.as_text()) } else { Value::Int(value.as_int()) };
    h.set_of(character, var, value)
}

fn dynamic(t: &Thread, text: &str) -> Result<VarRef, String> {
    let (name, index) = match text.split_once('[') {
        Some((name, rest)) => (name, parse_int(rest)),
        None => (text, 0),
    };
    let body = name.trim_start_matches(['$', '@', '.', '#', '\'']).trim_end_matches('$');
    if body.is_empty() || !body.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return Err(format!("{text:?} is not a variable"));
    }
    Ok(t.var(name, self::index(index)?))
}

fn replace(text: &str, old: &str, new: &str, ignore_case: bool, mut count: i64) -> String {
    // ASCII case folding keeps byte positions the same.
    let fold = |s: &str| if ignore_case { s.to_ascii_lowercase() } else { s.to_owned() };
    let (folded, old_folded) = (fold(text), fold(old));
    let (mut out, mut at) = (String::new(), 0);
    while count > 0
        && let Some(found) = folded[at..].find(&old_folded)
    {
        out.push_str(&text[at..at + found]);
        out.push_str(new);
        at += found + old.len();
        count -= 1;
    }
    out + &text[at..]
}

/// The part of C's `printf` that scripts use.
/// Reads values out of a text, up to the first that does not fit.
fn scan(text: &str, format: &str) -> Result<Vec<Value>, String> {
    let (mut found, mut rest) = (Vec::new(), text);
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            rest = rest.trim_start();
            continue;
        }
        if c != '%' || chars.next_if_eq(&'%').is_some() {
            match rest.strip_prefix(c) {
                Some(left) => rest = left,
                None => break,
            }
            continue;
        }
        let skip = chars.next_if_eq(&'*').is_some();
        let mut width = 0;
        while let Some(digit) = chars.next_if(char::is_ascii_digit) {
            width = width * 10 + digit.to_digit(10).unwrap_or(0) as usize;
        }
        let width = if width == 0 { usize::MAX } else { width };
        let kind = chars.next().unwrap_or(' ');
        if kind != 'c' {
            rest = rest.trim_start();
        }
        let allowed = |(i, c): (usize, char)| match kind {
            'd' | 'i' | 'u' => c.is_ascii_digit() || i == 0 && (c == '-' || c == '+'),
            's' => !c.is_whitespace(),
            _ => i == 0,
        };
        if !"diusc".contains(kind) {
            return Err(format!("unknown format %{kind}"));
        }
        let len: usize =
            rest.chars().take(width).enumerate().take_while(|p| allowed(*p)).map(|(_, c)| c.len_utf8()).sum();
        let (part, left) = rest.split_at(len);
        let value = if "sc".contains(kind) { Some(Value::text(part)) } else { part.parse().ok().map(Value::Int) };
        let Some(value) = value.filter(|_| len > 0) else {
            break;
        };
        rest = left;
        if !skip {
            found.push(value);
        }
    }
    Ok(found)
}

/// `sprintf` with these arguments.
pub fn format(t: &Thread, h: &mut impl Host, args: &Args) -> Result<String, String> {
    let format = t.text(h, args, 0)?;
    let values = args.0[1..].iter().map(|v| t.value(h, v)).collect::<Result<Vec<_>, _>>()?;
    format_text(&format, &values)
}

fn format_text(format: &str, values: &[Value]) -> Result<String, String> {
    let mut out = String::new();
    let mut values = values.iter();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        if chars.next_if_eq(&'%').is_some() {
            out.push('%');
            continue;
        }
        let (mut left, mut zero, mut plus) = (false, false, false);
        while let Some(flag) = chars.next_if(|c| "-0+ #".contains(*c)) {
            left |= flag == '-';
            zero |= flag == '0';
            plus |= flag == '+';
        }
        let mut number = || {
            let mut n = None;
            while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
                n = Some((n.unwrap_or(0) * 10 + d as usize).min(1000));
                chars.next();
            }
            n
        };
        let width = number().unwrap_or(0);
        let precision = if chars.next_if_eq(&'.').is_some() {
            let mut n = 0;
            while let Some(d) = chars.peek().and_then(|c| c.to_digit(10)) {
                n = (n * 10 + d as usize).min(1000);
                chars.next();
            }
            Some(n)
        } else {
            None
        };
        while chars.next_if(|c| "lhz".contains(*c)).is_some() {}
        let kind = chars.next().ok_or("the format ends early")?;
        let value = values.next().ok_or("the format needs more values")?;
        let body = match kind {
            's' => value.as_text().chars().take(precision.unwrap_or(usize::MAX)).collect(),
            'd' | 'i' | 'u' => {
                let v = value.as_int();
                if plus && v >= 0 { format!("+{v}") } else { v.to_string() }
            }
            'x' => format!("{:x}", value.as_int()),
            'X' => format!("{:X}", value.as_int()),
            'o' => format!("{:o}", value.as_int()),
            'c' => value.as_text().chars().take(1).collect(),
            other => return Err(format!("unknown format %{other}")),
        };
        let missing = width.saturating_sub(body.chars().count());
        if left {
            out.push_str(&body);
            out.push_str(&" ".repeat(missing));
        } else if zero && kind != 's' {
            let (sign, digits) = body.split_at(usize::from(body.starts_with(['-', '+'])));
            out.push_str(sign);
            out.push_str(&"0".repeat(missing));
            out.push_str(digits);
        } else {
            out.push_str(&" ".repeat(missing));
            out.push_str(&body);
        }
    }
    Ok(out)
}
