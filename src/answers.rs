//! Answers to the query itself: a calculation or conversion (↩ copies it), a
//! keyword shortcut ("yt cats" searches YouTube), and, last in the list,
//! "Search Google for …".

use crate::config::{Config, Quicklink};
use crate::source::{url_encode, Action, Icon, Item, Source, Tier};

pub struct Answers {
    quicklinks: Vec<Quicklink>,
}

impl Answers {
    pub fn new(config: &Config) -> Self {
        Self { quicklinks: config.quicklinks.clone() }
    }
}

/// A quicklink's URL with the query filled in.
pub fn fill(url: &str, query: &str) -> String {
    url.replace("{query}", &url_encode(query.trim()))
}

fn item(title: String, subtitle: String, icon: &str, action: Action, tier: Tier) -> Item {
    Item { title, subtitle, score: 0, action, icon: Some(Icon::Symbol(icon.into())), tier }
}

impl Source for Answers {
    fn query(&self, query: &str) -> Vec<Item> {
        let q = query.trim();
        if q.is_empty() {
            return vec![];
        }
        let mut items = Vec::new();
        if let Some(answer) = crate::calc::answer(q) {
            let subtitle = match &answer {
                crate::calc::Answer::Number { expression, .. } => format!("= {expression} · ↩ copies"),
                crate::calc::Answer::Converted { from, .. } => format!("{from} · ↩ copies"),
            };
            items.push(item(answer.text(), subtitle, "calculator", Action::Copy(answer.copy_text()), Tier::Answer));
        }
        if let Some((keyword, rest)) = q.split_once(char::is_whitespace) {
            if let Some(link) = self.quicklinks.iter().find(|l| l.keyword.eq_ignore_ascii_case(keyword)) {
                if !rest.trim().is_empty() {
                    items.push(item(
                        format!("{}: {}", link.title, rest.trim()),
                        format!("{} · keyword “{}”", link.title, link.keyword),
                        "search",
                        Action::OpenUrl(fill(&link.url, rest)),
                        Tier::Answer,
                    ));
                }
            }
        }
        // The first quicklink (Google by default) is the fallback search.
        let fallback = self
            .quicklinks
            .first()
            .map(|l| (l.title.clone(), l.url.clone()))
            .unwrap_or_else(|| ("Google".into(), "https://www.google.com/search?q={query}".into()));
        items.push(item(
            format!("Search {} for “{q}”", fallback.0),
            "Web".into(),
            "globe",
            Action::OpenUrl(fill(&fallback.1, q)),
            Tier::Fallback,
        ));
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answers() -> Answers {
        Answers::new(&Config::default())
    }

    #[test]
    fn calculation_first_fallback_last() {
        let items = answers().query("24*17");
        assert_eq!(items[0].title, "408");
        assert_eq!(items[0].action, Action::Copy("408".into()));
        assert_eq!(items.last().unwrap().tier, Tier::Fallback);
    }

    #[test]
    fn keyword_shortcut() {
        let items = answers().query("yt lo fi beats");
        assert_eq!(items[0].title, "YouTube: lo fi beats");
        assert_eq!(
            items[0].action,
            Action::OpenUrl("https://www.youtube.com/results?search_query=lo%20fi%20beats".into())
        );
        // A keyword alone is just a search.
        assert_eq!(answers().query("yt").len(), 1);
    }

    #[test]
    fn fallback_encodes() {
        let items = answers().query("한국 a&b");
        assert_eq!(
            items[0].action,
            Action::OpenUrl("https://www.google.com/search?q=%ED%95%9C%EA%B5%AD%20a%26b".into())
        );
    }
}
