//! Word-level diff for grammar corrections (ported from outil's WordDiff).
//!
//! Text is split into words, whitespace runs and single punctuation marks;
//! Chinese and Japanese characters are one token each. Each run of edits is
//! grouped into one removal followed by one addition, with the whitespace
//! between neighbouring edits absorbed, so "a b" -> "c d" reads as one change.

use similar::{capture_diff_slices, Algorithm, DiffOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Same,
    Removed,
    Added,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub kind: Kind,
    pub text: String,
}

pub fn segments(old: &str, new: &str) -> Vec<Segment> {
    let a = tokenize(old);
    let b = tokenize(new);
    let mut raw: Vec<Segment> = Vec::new();
    let mut push = |kind: Kind, text: &str| match raw.last_mut() {
        Some(last) if last.kind == kind => last.text.push_str(text),
        _ => raw.push(Segment { kind, text: text.to_string() }),
    };
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        match op {
            DiffOp::Equal { old_index, len, .. } => {
                for t in &a[old_index..old_index + len] {
                    push(Kind::Same, t);
                }
            }
            DiffOp::Delete { old_index, old_len, .. } => {
                for t in &a[old_index..old_index + old_len] {
                    push(Kind::Removed, t);
                }
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                for t in &b[new_index..new_index + new_len] {
                    push(Kind::Added, t);
                }
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                for t in &a[old_index..old_index + old_len] {
                    push(Kind::Removed, t);
                }
                for t in &b[new_index..new_index + new_len] {
                    push(Kind::Added, t);
                }
            }
        }
    }
    coalesce(raw)
}

fn coalesce(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out = Vec::new();
    let (mut removed, mut added) = (String::new(), String::new());
    let flush = |out: &mut Vec<Segment>, removed: &mut String, added: &mut String| {
        if !removed.is_empty() {
            out.push(Segment { kind: Kind::Removed, text: std::mem::take(removed) });
        }
        if !added.is_empty() {
            out.push(Segment { kind: Kind::Added, text: std::mem::take(added) });
        }
    };
    let n = segments.len();
    for (i, segment) in segments.into_iter().enumerate() {
        match segment.kind {
            Kind::Removed => removed.push_str(&segment.text),
            Kind::Added => added.push_str(&segment.text),
            Kind::Same => {
                let bridges = segment.text.chars().all(char::is_whitespace)
                    && !(removed.is_empty() && added.is_empty())
                    && i + 1 < n;
                if bridges {
                    removed.push_str(&segment.text);
                    added.push_str(&segment.text);
                } else {
                    flush(&mut out, &mut removed, &mut added);
                    out.push(segment);
                }
            }
        }
    }
    flush(&mut out, &mut removed, &mut added);
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut current_is_space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !current_is_space && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(c);
            current_is_space = true;
        } else if c.is_alphanumeric() && !is_cjk(c) {
            if current_is_space && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(c);
            current_is_space = false;
        } else {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            tokens.push(c.to_string());
            current_is_space = false;
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(segs: &[Segment]) -> String {
        segs.iter()
            .map(|s| match s.kind {
                Kind::Same => s.text.clone(),
                Kind::Removed => format!("[-{}]", s.text),
                Kind::Added => format!("[+{}]", s.text),
            })
            .collect()
    }

    #[test]
    fn word_change() {
        assert_eq!(render(&segments("I has a pen.", "I have a pen.")), "I [-has][+have] a pen.");
    }

    #[test]
    fn neighbouring_edits_read_as_one() {
        assert_eq!(render(&segments("a b c", "x y c")), "[-a b][+x y] c");
    }

    #[test]
    fn unchanged_and_korean() {
        assert_eq!(segments("같아요", "같아요"), vec![Segment { kind: Kind::Same, text: "같아요".into() }]);
        assert_eq!(render(&segments("안녕 하세요", "안녕하세요")), "[-안녕 하세요][+안녕하세요]");
    }

    #[test]
    fn both_sides_reconstruct() {
        let (old, new) = ("The quick brown fox, it jump.", "The quick fox, it jumps!");
        let segs = segments(old, new);
        let a: String = segs.iter().filter(|s| s.kind != Kind::Added).map(|s| s.text.as_str()).collect();
        let b: String = segs.iter().filter(|s| s.kind != Kind::Removed).map(|s| s.text.as_str()).collect();
        assert_eq!((a.as_str(), b.as_str()), (old, new));
    }
}
