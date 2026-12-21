/// HTTP headers in order, duplicates kept: two rows with one name are two
/// headers on the wire. Names compare case-insensitively, as HTTP's do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    /// The first value for `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.position(name).map(|i| self.0[i].1.as_str())
    }

    /// Every value for `name`, in order.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// Whether any header is called `name`.
    pub fn contains(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    /// Adds a header, keeping any existing ones with the same name.
    pub fn push(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.push((name.into(), value.into()));
    }

    /// Sets `name` to a single value, where the first existing one was.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let at = self.position(&name).unwrap_or(self.0.len());
        self.0.retain(|(k, _)| !k.eq_ignore_ascii_case(&name));
        self.0.insert(at.min(self.0.len()), (name, value.into()));
    }

    /// Removes the first header called `name`, returning its value.
    pub fn remove(&mut self, name: &str) -> Option<String> {
        self.position(name).map(|i| self.0.remove(i).1)
    }

    /// Keeps only the headers `keep` accepts, in order.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &str) -> bool) {
        self.0.retain(|(k, v)| keep(k, v));
    }

    /// The number of headers, duplicates counted.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are no headers.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The headers as `(name, value)`, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Whether a `Content-Type` header names `text/event-stream`, ignoring
    /// parameters such as `charset`.
    pub fn is_event_stream(&self) -> bool {
        self.get_all("content-type")
            .any(|value| media_type(value).eq_ignore_ascii_case("text/event-stream"))
    }

    /// Whether an `Accept` header explicitly asks for `text/event-stream`
    /// with a non-zero quality. Wildcards do not count: they are sent by
    /// default and don't mean the caller expects a stream.
    pub fn accepts_event_stream(&self) -> bool {
        self.get_all("accept").any(|value| {
            value.split(',').any(|range| {
                let mut parts = range.split(';');
                if !media_type(parts.next().unwrap_or_default())
                    .eq_ignore_ascii_case("text/event-stream")
                {
                    return false;
                }
                !parts.any(|param| {
                    param.split_once('=').is_some_and(|(name, value)| {
                        name.trim().eq_ignore_ascii_case("q")
                            && value.trim().parse::<f32>().is_ok_and(|q| q <= 0.0)
                    })
                })
            })
        })
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.0
            .iter()
            .position(|(k, _)| k.eq_ignore_ascii_case(name))
    }
}

impl IntoIterator for Headers {
    type Item = (String, String);
    type IntoIter = std::vec::IntoIter<(String, String)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<K: Into<String>, V: Into<String>> FromIterator<(K, V)> for Headers {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
}

fn media_type(value: &str) -> &str {
    value.split(';').next().unwrap_or_default().trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_stream_media_types_ignore_parameters_and_case() {
        let content = |value: &str| -> Headers { [("Content-Type", value)].into_iter().collect() };
        assert!(content("text/event-stream").is_event_stream());
        assert!(content("Text/Event-Stream; charset=utf-8").is_event_stream());
        assert!(content(" text/event-stream ;charset=utf-8").is_event_stream());
        assert!(!content("application/json").is_event_stream());
        assert!(!content("text/event-streams").is_event_stream());
        assert!(!Headers::default().is_event_stream());
    }

    #[test]
    fn accepts_event_stream_requires_an_explicit_non_zero_range() {
        let accept = |value: &str| -> Headers { [("Accept", value)].into_iter().collect() };
        assert!(accept("text/event-stream").accepts_event_stream());
        assert!(
            accept("application/json, text/event-stream; charset=utf-8").accepts_event_stream()
        );
        assert!(accept("text/event-stream; q=0.8").accepts_event_stream());
        assert!(!accept("text/event-stream; q=0").accepts_event_stream());
        assert!(!accept("text/event-stream;q=0.000").accepts_event_stream());
        assert!(!accept("application/json").accepts_event_stream());
        assert!(!accept("*/*").accepts_event_stream());
        assert!(!accept("text/*").accepts_event_stream());
        assert!(!Headers::default().accepts_event_stream());
        let split: Headers = [
            ("Accept", "application/json"),
            ("Accept", "text/event-stream"),
        ]
        .into_iter()
        .collect();
        assert!(split.accepts_event_stream());
    }

    #[test]
    fn names_match_case_insensitively_and_duplicates_are_kept() {
        let mut h: Headers = [("Set-Cookie", "a=1"), ("set-cookie", "b=2")]
            .into_iter()
            .collect();
        assert_eq!(h.get("SET-COOKIE"), Some("a=1"));
        assert_eq!(h.get_all("Set-Cookie").collect::<Vec<_>>(), ["a=1", "b=2"]);
        assert_eq!(h.len(), 2);
        assert_eq!(h.remove("set-cookie").as_deref(), Some("a=1"));
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn insert_replaces_every_value_in_place_of_the_first() {
        let mut h: Headers = [("A", "1"), ("X", "1"), ("B", "2"), ("x", "2")]
            .into_iter()
            .collect();
        h.insert("X", "new");
        assert_eq!(
            h.iter().collect::<Vec<_>>(),
            [("A", "1"), ("X", "new"), ("B", "2")]
        );
        h.insert("C", "3");
        assert_eq!(h.iter().last(), Some(("C", "3")));
    }
}
