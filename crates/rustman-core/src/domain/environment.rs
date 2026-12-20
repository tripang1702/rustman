use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// One `{{variable}}`: its name, value and how it behaves in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVariable {
    #[serde(default)]
    pub id: String,
    pub key: String,
    pub value: String,
    /// A disabled variable is kept but not substituted.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Secret values are masked in the UI and never leave the local store.
    #[serde(default)]
    pub secret: bool,
    /// How the value is shown and typed; substitution is text for now.
    #[serde(default)]
    pub kind: VariableKind,
    #[serde(default)]
    pub description: String,
}

fn default_true() -> bool {
    true
}

/// The type shown for a variable. Substitution stays text interpolation
/// until typed JSON substitution lands (see `docs/PORTING_PLAN.md` §4.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariableKind {
    #[default]
    String,
    Number,
    Boolean,
    Object,
}

impl VariableKind {
    /// The name shown in the variables editor.
    pub fn label(self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Number => "Number",
            Self::Boolean => "Boolean",
            Self::Object => "Object",
        }
    }
}

impl std::fmt::Display for VariableKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl EnvVariable {
    /// A new enabled string variable with a fresh id.
    pub fn new(key: String, value: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            key,
            value,
            enabled: true,
            secret: false,
            kind: VariableKind::String,
            description: String::new(),
        }
    }
}

/// A named set of `{{variable}}` values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEnvironment {
    pub id: String,
    pub name: String,
    /// In order for the UI table; a later row with the same key wins.
    #[serde(default)]
    pub variables: Vec<EnvVariable>,
    pub is_active: bool,
    /// Accent colour for the environment chip (Bruno colour coding), if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Parent environment whose variables merge in before this one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

impl AppEnvironment {
    /// A new, empty, inactive environment.
    pub fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            variables: Vec::new(),
            is_active: false,
            color: None,
            parent_id: None,
        }
    }

    /// The value of `key`, the first enabled row with that key winning
    /// (as the sidebar editor shows it).
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// Enabled variables in order, key trimmed.
    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.variables.iter().filter_map(|v| {
            (v.enabled && !v.key.trim().is_empty()).then_some((v.key.trim(), v.value.as_str()))
        })
    }

    /// Sets `value` for `key`: updates the first enabled row that has it,
    /// or appends a new one. Used by scripts' `set_env`.
    pub fn set(&mut self, key: &str, value: String) {
        if let Some(row) = self
            .variables
            .iter_mut()
            .find(|v| v.enabled && v.key.trim() == key)
        {
            row.value = value;
        } else {
            self.variables.push(EnvVariable::new(key.to_owned(), value));
        }
    }

    /// The first enabled row for `key`.
    fn find_mut(&mut self, key: &str) -> Option<&mut EnvVariable> {
        self.variables
            .iter_mut()
            .find(|v| v.enabled && v.key.trim() == key)
    }

    /// Sets `key`'s value to `value`, creating a row if the key is absent
    /// and removing the key when no enabled row remains.
    pub fn upsert(&mut self, key: &str, value: &str) {
        if let Some(row) = self.find_mut(key) {
            value.clone_into(&mut row.value);
        } else if !key.is_empty() {
            self.variables
                .push(EnvVariable::new(key.to_owned(), value.to_owned()));
        }
    }

    /// Drops every row with `key`.
    pub fn remove(&mut self, key: &str) {
        self.variables.retain(|v| v.key.trim() != key);
    }

    /// The environment's variables as a name → value map, resolved through
    /// `parent_id` chains (ancestors first, then this one). Disabled rows and
    /// a cycle are ignored; a missing parent is simply skipped.
    pub fn resolved_map(&self, all: &[AppEnvironment]) -> HashMap<String, String> {
        let mut chain = vec![self];
        let mut seen = vec![self.id.as_str()];
        let mut current = self;
        while let Some(parent_id) = current.parent_id.as_deref() {
            if seen.contains(&parent_id) {
                break;
            }
            let Some(parent) = all.iter().find(|e| e.id == parent_id) else {
                break;
            };
            seen.push(parent_id);
            chain.push(parent);
            current = parent;
        }
        chain.reverse();
        let mut map = HashMap::new();
        for env in chain {
            let mut seen = std::collections::HashSet::new();
            for (key, value) in env.pairs() {
                if seen.insert(key) {
                    map.insert(key.to_owned(), value.to_owned());
                }
            }
        }
        map
    }

    /// The chain of environments from the root ancestor down to this one,
    /// stopping at a cycle or a missing parent.
    pub fn chain<'a>(&'a self, all: &'a [AppEnvironment]) -> Vec<&'a AppEnvironment> {
        let mut chain = vec![self];
        let mut seen = vec![self.id.as_str()];
        let mut current = self;
        while let Some(parent_id) = current.parent_id.as_deref() {
            if seen.contains(&parent_id) {
                break;
            }
            let Some(parent) = all.iter().find(|e| e.id == parent_id) else {
                break;
            };
            seen.push(parent_id);
            chain.push(parent);
            current = parent;
        }
        chain.reverse();
        chain
    }
}

/// Reads the old `{ "key": "value" }` variables JSON (the shape before
/// variables became rows) into `Vec<EnvVariable>`. A JSON array of rows is
/// read as-is.
pub fn decode_variables(json: &str) -> Result<Vec<EnvVariable>, serde_json::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Rows(Vec<EnvVariable>),
        Map(HashMap<String, String>),
    }
    Ok(match serde_json::from_str::<Shape>(json)? {
        Shape::Rows(mut rows) => {
            for row in &mut rows {
                if row.id.is_empty() {
                    row.id = uuid::Uuid::new_v4().to_string();
                }
            }
            rows
        }
        Shape::Map(map) => {
            let mut pairs: Vec<(String, String)> = map.into_iter().collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            pairs
                .into_iter()
                .map(|(key, value)| EnvVariable::new(key, value))
                .collect()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(id: &str, vars: &[(&str, &str)], parent: Option<&str>) -> AppEnvironment {
        AppEnvironment {
            id: id.to_owned(),
            name: id.to_owned(),
            variables: vars
                .iter()
                .map(|(k, v)| EnvVariable::new((*k).to_owned(), (*v).to_owned()))
                .collect(),
            is_active: false,
            color: None,
            parent_id: parent.map(str::to_owned),
        }
    }

    #[test]
    fn a_parent_environment_merges_before_the_child() {
        let all = vec![
            env("root", &[("a", "root"), ("b", "root")], None),
            env("child", &[("b", "child"), ("c", "child")], Some("root")),
        ];
        let map = all[1].resolved_map(&all);
        assert_eq!(map["a"], "root");
        assert_eq!(map["b"], "child", "the child wins");
        assert_eq!(map["c"], "child");
        assert_eq!(
            all[1]
                .chain(&all)
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["root", "child"]
        );
    }

    #[test]
    fn a_parent_cycle_ends_at_the_first_repeat() {
        let all = vec![
            env("a", &[("k", "a")], Some("b")),
            env("b", &[("k", "b")], Some("a")),
        ];
        assert_eq!(
            all[0].resolved_map(&all)["k"],
            "a",
            "the first row of the child wins"
        );
        assert_eq!(all[0].chain(&all).len(), 2);
    }

    #[test]
    fn disabled_rows_are_skipped_and_the_first_row_wins() {
        let mut e = env("e", &[("k", "1"), ("k", "2")], None);
        e.variables[1].enabled = false;
        assert_eq!(e.get("k"), Some("1"));
        e.variables.push(EnvVariable::new("k".into(), "3".into()));
        assert_eq!(e.get("k"), Some("1"), "the first enabled row wins");
        e.set("k", "4".into());
        assert_eq!(e.get("k"), Some("4"));
        e.set("new", "x".into());
        assert_eq!(e.get("new"), Some("x"));
        assert_eq!(e.variables.len(), 4);
    }

    #[test]
    fn old_json_objects_still_decode() {
        let old = decode_variables(r#"{"b":"2","a":"1"}"#).unwrap();
        let pairs: Vec<_> = old
            .iter()
            .map(|v| (v.key.as_str(), v.value.as_str()))
            .collect();
        assert_eq!(pairs, [("a", "1"), ("b", "2")]);
        assert!(
            old.iter()
                .all(|v| v.enabled && !v.secret && v.kind == VariableKind::String)
        );
    }
}
