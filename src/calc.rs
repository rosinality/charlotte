//! The calculator and unit conversions, answered inline in search.
//!
//! - Arithmetic: `+ - * / ^` (also `×`, `x` between numbers, `÷`), parentheses,
//!   `sqrt sin cos tan ln log abs round floor ceil`, `pi`, `e`. `^` binds tighter
//!   than a leading minus (`-2^2` is -4) and is right-associative.
//! - Units: `<number> <unit> in|to <unit>`, for length, mass, temperature,
//!   data, time and volume (`3 km in miles`, `100 f to c`, `2 gb in mb`).
//!   Currencies use the same form; see src/currency.rs.
//!
//! Only an input that parses as a whole and has an operator, a function or a
//! unit gives an answer: a bare number (`2048`, the start of `1password`)
//! stays a search.

#[derive(Debug, PartialEq)]
pub enum Answer {
    /// `24*17` = 408.
    Number { value: f64, expression: String },
    /// `3 km` = 1.864 mi.
    Converted { value: f64, unit: String, from: String },
}

impl Answer {
    pub fn text(&self) -> String {
        match self {
            Answer::Number { value, .. } => format_number(*value),
            Answer::Converted { value, unit, .. } => format!("{} {unit}", format_sig(*value, 6)),
        }
    }

    /// What goes on the clipboard: the bare number, no grouping.
    pub fn copy_text(&self) -> String {
        let value = match self {
            Answer::Number { value, .. } | Answer::Converted { value, .. } => *value,
        };
        match self {
            Answer::Number { .. } => format_plain(value),
            Answer::Converted { .. } => plain_sig(value, 6),
        }
    }
}

pub fn answer(input: &str) -> Option<Answer> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if let Some(answer) = convert(input) {
        return Some(answer);
    }
    let tokens = tokenize(input)?;
    let has_op = tokens.iter().any(|t| matches!(t, Tok::Op(_) | Tok::Func(_)))
        // A leading minus alone ("-5") is not a calculation.
        && !(tokens.len() == 2 && tokens[0] == Tok::Op('-'));
    if !has_op {
        return None;
    }
    let mut p = Parser { tokens, at: 0 };
    let value = p.expr()?;
    if p.at != p.tokens.len() || !value.is_finite() {
        return None;
    }
    Some(Answer::Number { value, expression: input.to_string() })
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Op(char),
    Open,
    Close,
    Func(&'static str),
}

const FUNCS: [&str; 10] = ["sqrt", "sin", "cos", "tan", "ln", "log", "abs", "round", "floor", "ceil"];

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || c == '.' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.' || chars[i] == '_') {
                i += 1;
            }
            let text: String = chars[start..i].iter().filter(|c| **c != '_').collect();
            out.push(Tok::Num(text.parse().ok()?));
        } else if c.is_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_alphabetic() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect::<String>().to_lowercase();
            match word.as_str() {
                "pi" => out.push(Tok::Num(std::f64::consts::PI)),
                "e" => out.push(Tok::Num(std::f64::consts::E)),
                // "3 x 4": x between two numbers multiplies.
                "x" if matches!(out.last(), Some(Tok::Num(_)) | Some(Tok::Close)) => out.push(Tok::Op('*')),
                w => out.push(Tok::Func(FUNCS.iter().find(|f| **f == w)?)),
            }
        } else {
            out.push(match c {
                '+' | '-' | '*' | '/' | '^' => Tok::Op(c),
                '×' => Tok::Op('*'),
                '÷' => Tok::Op('/'),
                '(' => Tok::Open,
                ')' => Tok::Close,
                _ => return None,
            });
            i += 1;
        }
    }
    Some(out)
}

struct Parser {
    tokens: Vec<Tok>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.at)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.tokens.get(self.at).cloned();
        self.at += 1;
        t
    }

    fn expr(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        while let Some(Tok::Op(op @ ('+' | '-'))) = self.peek().cloned() {
            self.at += 1;
            let rhs = self.term()?;
            value = if op == '+' { value + rhs } else { value - rhs };
        }
        Some(value)
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.unary()?;
        while let Some(Tok::Op(op @ ('*' | '/'))) = self.peek().cloned() {
            self.at += 1;
            let rhs = self.unary()?;
            value = if op == '*' { value * rhs } else { value / rhs };
        }
        Some(value)
    }

    /// A leading minus applies after `^`: -2^2 = -(2^2).
    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.at += 1;
                Some(-self.unary()?)
            }
            Some(Tok::Op('+')) => {
                self.at += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.at += 1;
            // Right-associative, and the exponent may be negative.
            let exp = self.unary()?;
            return Some(base.powf(exp));
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<f64> {
        match self.next()? {
            Tok::Num(n) => Some(n),
            Tok::Open => {
                let v = self.expr()?;
                (self.next()? == Tok::Close).then_some(v)
            }
            Tok::Func(f) => {
                let x = self.atom()?;
                Some(match f {
                    "sqrt" => x.sqrt(),
                    "sin" => x.sin(),
                    "cos" => x.cos(),
                    "tan" => x.tan(),
                    "ln" => x.ln(),
                    "log" => x.log10(),
                    "abs" => x.abs(),
                    "round" => x.round(),
                    "floor" => x.floor(),
                    _ => x.ceil(),
                })
            }
            _ => None,
        }
    }
}

/// A unit: its kind, its factor to the kind's base unit, and how it is shown.
struct Unit {
    kind: &'static str,
    factor: f64,
    show: &'static str,
}

fn unit(name: &str) -> Option<Unit> {
    let u = |kind, factor, show| Some(Unit { kind, factor, show });
    match name.to_lowercase().trim_end_matches('.') {
        // Length, in metres.
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => u("length", 0.001, "mm"),
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => u("length", 0.01, "cm"),
        "m" | "meter" | "meters" | "metre" | "metres" => u("length", 1.0, "m"),
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => u("length", 1000.0, "km"),
        "in" | "inch" | "inches" | "\"" => u("length", 0.0254, "in"),
        "ft" | "foot" | "feet" | "'" => u("length", 0.3048, "ft"),
        "yd" | "yard" | "yards" => u("length", 0.9144, "yd"),
        "mi" | "mile" | "miles" => u("length", 1609.344, "mi"),
        // Mass, in grams.
        "mg" | "milligram" | "milligrams" => u("mass", 0.001, "mg"),
        "g" | "gram" | "grams" => u("mass", 1.0, "g"),
        "kg" | "kilogram" | "kilograms" | "kilo" | "kilos" => u("mass", 1000.0, "kg"),
        "t" | "ton" | "tons" | "tonne" | "tonnes" => u("mass", 1_000_000.0, "t"),
        "oz" | "ounce" | "ounces" => u("mass", 28.349523125, "oz"),
        "lb" | "lbs" | "pound" | "pounds" => u("mass", 453.59237, "lb"),
        // Temperature: handled by offset below; factor unused.
        "c" | "°c" | "celsius" => u("temperature", 1.0, "°C"),
        "f" | "°f" | "fahrenheit" => u("temperature", 1.0, "°F"),
        "k" | "kelvin" => u("temperature", 1.0, "K"),
        // Data, in bytes (decimal and binary prefixes).
        "b" | "byte" | "bytes" => u("data", 1.0, "B"),
        "kb" => u("data", 1e3, "KB"),
        "mb" => u("data", 1e6, "MB"),
        "gb" => u("data", 1e9, "GB"),
        "tb" => u("data", 1e12, "TB"),
        "kib" => u("data", 1024.0, "KiB"),
        "mib" => u("data", 1024.0 * 1024.0, "MiB"),
        "gib" => u("data", 1024.0 * 1024.0 * 1024.0, "GiB"),
        "tib" => u("data", 1024f64.powi(4), "TiB"),
        // Time, in seconds.
        "ms" | "millisecond" | "milliseconds" => u("time", 0.001, "ms"),
        "s" | "sec" | "secs" | "second" | "seconds" => u("time", 1.0, "s"),
        "min" | "mins" | "minute" | "minutes" => u("time", 60.0, "min"),
        "h" | "hr" | "hrs" | "hour" | "hours" => u("time", 3600.0, "h"),
        "day" | "days" => u("time", 86400.0, "days"),
        "week" | "weeks" => u("time", 604800.0, "weeks"),
        // Volume, in litres.
        "ml" | "milliliter" | "milliliters" | "millilitre" | "millilitres" => u("volume", 0.001, "ml"),
        "l" | "liter" | "liters" | "litre" | "litres" => u("volume", 1.0, "l"),
        "gal" | "gallon" | "gallons" => u("volume", 3.785411784, "gal"),
        "cup" | "cups" => u("volume", 0.2365882365, "cups"),
        "floz" => u("volume", 0.0295735295625, "fl oz"),
        _ => None,
    }
}

fn to_kelvin(v: f64, show: &str) -> f64 {
    match show {
        "°C" => v + 273.15,
        "°F" => (v - 32.0) * 5.0 / 9.0 + 273.15,
        _ => v,
    }
}

fn from_kelvin(k: f64, show: &str) -> f64 {
    match show {
        "°C" => k - 273.15,
        "°F" => (k - 273.15) * 9.0 / 5.0 + 32.0,
        _ => k,
    }
}

/// `<number> <unit> in|to <unit>` (also `3km to mi`).
pub fn parse_conversion(input: &str) -> Option<(f64, String, String)> {
    let lower = input.to_lowercase();
    let (left, right) = lower.split_once(" in ").or_else(|| lower.split_once(" to "))?;
    let left = left.trim();
    let split = left.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '_'))?;
    let (number, from) = left.split_at(split);
    let number: f64 = number.replace('_', "").parse().ok()?;
    let (from, to) = (from.trim().to_string(), right.trim().to_string());
    (!from.is_empty() && !to.is_empty()).then_some((number, from, to))
}

fn convert(input: &str) -> Option<Answer> {
    let (value, from_name, to_name) = parse_conversion(input)?;
    let (from, to) = (unit(&from_name)?, unit(&to_name)?);
    if from.kind != to.kind {
        return None;
    }
    let result = if from.kind == "temperature" {
        from_kelvin(to_kelvin(value, from.show), to.show)
    } else {
        value * from.factor / to.factor
    };
    Some(Answer::Converted {
        value: result,
        unit: to.show.to_string(),
        from: format!("{} {}", format_number(value), from.show),
    })
}

/// For display with `sig` significant digits (conversions use 6).
pub fn format_sig(v: f64, sig: usize) -> String {
    group(&plain_sig(v, sig))
}

/// For display: up to 10 significant digits, no float noise (0.1+0.2 = 0.3),
/// thousands grouped; very large or small numbers in scientific notation.
pub fn format_number(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v.abs() >= 1e15 || v.abs() < 1e-9 {
        return format!("{v:.6e}");
    }
    group(&format_plain(v))
}

/// Thousands separators in a plain number.
fn group(plain: &str) -> String {
    if plain.contains('e') {
        return plain.to_string();
    }
    let (sign, rest) = plain.strip_prefix('-').map_or(("", plain), |r| ("-", r));
    let (int, frac) = rest.split_once('.').map_or((rest, None), |(i, f)| (i, Some(f)));
    let mut grouped = String::new();
    for (n, c) in int.chars().enumerate() {
        if n > 0 && (int.len() - n) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

/// 10 significant digits, trailing zeros dropped, no grouping.
fn format_plain(v: f64) -> String {
    plain_sig(v, 10)
}

fn plain_sig(v: f64, sig: usize) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v.abs() >= 1e15 || v.abs() < 1e-9 {
        return format!("{v:.6e}");
    }
    let digits = (sig as i32 - (v.abs().log10().floor() as i32 + 1)).clamp(0, 15) as usize;
    let s = format!("{v:.digits$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if s == "-0" {
        "0".into()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(s: &str) -> Option<String> {
        answer(s).map(|a| a.text())
    }

    #[test]
    fn arithmetic() {
        assert_eq!(calc("24*17").as_deref(), Some("408"));
        assert_eq!(calc("0.1+0.2").as_deref(), Some("0.3"));
        assert_eq!(calc("2^10").as_deref(), Some("1,024"));
        assert_eq!(calc("-2^2").as_deref(), Some("-4"));
        assert_eq!(calc("2^3^2").as_deref(), Some("512"));
        assert_eq!(calc("(1+2)*3").as_deref(), Some("9"));
        assert_eq!(calc("3 x 4").as_deref(), Some("12"));
        assert_eq!(calc("10 ÷ 4").as_deref(), Some("2.5"));
        assert_eq!(calc("sqrt 16 + 1").as_deref(), Some("5"));
        assert_eq!(calc("2*pi").as_deref(), Some("6.283185307"));
        assert_eq!(calc("1000000/3").as_deref(), Some("333,333.3333"));
    }

    #[test]
    fn not_a_calculation() {
        for s in ["2048", "1password", "-5", "pi", "e", "safari", "1/0", "(1+2", "x", "3 x", ""] {
            assert_eq!(calc(s), None, "{s}");
        }
    }

    #[test]
    fn conversions() {
        assert_eq!(calc("3 km in miles").as_deref(), Some("1.86411 mi"));
        assert_eq!(calc("100 f to c").as_deref(), Some("37.7778 °C"));
        assert_eq!(calc("1000 km in m").as_deref(), Some("1,000,000 m"));
        assert_eq!(calc("0 c in f").as_deref(), Some("32 °F"));
        assert_eq!(calc("2gb in mb").as_deref(), Some("2,000 MB"));
        assert_eq!(calc("1 gib in mib").as_deref(), Some("1,024 MiB"));
        assert_eq!(calc("90 min to h").as_deref(), Some("1.5 h"));
        assert_eq!(calc("5 lb to kg").as_deref(), Some("2.26796 kg"));
        assert_eq!(calc("3 km in kg"), None);
        assert_eq!(calc("3 apples in km"), None);
    }

    #[test]
    fn copy_text_is_plain() {
        assert_eq!(answer("1000*1000").unwrap().copy_text(), "1000000");
        assert_eq!(answer("1/3").unwrap().copy_text(), "0.3333333333");
    }
}
