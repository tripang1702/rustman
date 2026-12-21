//! The variable scopes a request resolves against, and recursive
//! `{{variable}}` substitution over them.

use std::collections::BTreeMap;

use crate::domain::collection::SavedRequest;
use crate::domain::environment::{AppEnvironment, EnvVariable};
use crate::domain::group::ImportedCollection;
use crate::dynamic;
use crate::template::next_placeholder;

/// One precedence layer of variables. Layers are kept lowest to highest,
/// so a lookup walks them backwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariableLayer {
    /// Variables a run sets at runtime (`set_env` and friends).
    Runtime(BTreeMap<String, String>),
    Request(Vec<EnvVariable>),
    Folder(Vec<EnvVariable>),
    Environment(Vec<EnvVariable>),
    Collection(Vec<EnvVariable>),
    Global(BTreeMap<String, String>),
    /// A collection's `.env` file, loaded at send time. Its values are
    /// treated as secret.
    DotEnv(BTreeMap<String, String>),
    /// Reads `std::env` at lookup time.
    ProcessEnv,
    /// OAuth 2.0 access tokens keyed by their configured `token_id`, read
    /// only by the dynamic placeholder `{{$oauth2.<id>.access_token}}`.
    OAuth2(BTreeMap<String, String>),
}

impl VariableLayer {
    /// The value of `name` in this layer, if any.
    pub fn get(&self, name: &str) -> Option<String> {
        match self {
            VariableLayer::Runtime(map)
            | VariableLayer::Global(map)
            | VariableLayer::DotEnv(map) => map.get(name).cloned(),
            VariableLayer::Request(rows)
            | VariableLayer::Folder(rows)
            | VariableLayer::Environment(rows)
            | VariableLayer::Collection(rows) => rows
                .iter()
                .find(|v| v.enabled && v.key.trim() == name)
                .map(|v| v.value.clone()),
            VariableLayer::ProcessEnv => {
                let name = name.strip_prefix("process.env.")?;
                std::env::var(name).ok()
            }
            VariableLayer::OAuth2(_) => None,
        }
    }

    /// Every name this layer defines, for [`VariableScope::unresolved_names`].
    fn defines(&self, name: &str) -> bool {
        match self {
            VariableLayer::ProcessEnv => name.starts_with("process.env."),
            _ => self.get(name).is_some(),
        }
    }
}

/// Variables a request resolves against, from lowest to highest precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariableScope {
    pub layers: Vec<VariableLayer>,
}

impl VariableScope {
    /// An empty scope: nothing is known, every placeholder stays literal.
    pub fn empty() -> Self {
        Self::default()
    }

    /// A scope with one environment layer (and no runtime, collection, …).
    pub fn from_env(env: Option<&AppEnvironment>) -> Self {
        let mut scope = Self::default();
        if let Some(env) = env {
            scope.push(VariableLayer::Environment(env.variables.clone()));
        }
        scope
    }

    /// Adds a layer on top of the ones already there.
    pub fn push(&mut self, layer: VariableLayer) -> &mut Self {
        self.layers.push(layer);
        self
    }

    /// Writes a runtime variable, updating the existing runtime layer or
    /// putting one on top when the scope has none yet.
    pub fn set_runtime_var(&mut self, name: &str, value: &str) {
        if let Some(VariableLayer::Runtime(map)) = self
            .layers
            .iter_mut()
            .rev()
            .find(|layer| matches!(layer, VariableLayer::Runtime(_)))
        {
            map.insert(name.to_owned(), value.to_owned());
            return;
        }
        let mut map = BTreeMap::new();
        map.insert(name.to_owned(), value.to_owned());
        self.layers.push(VariableLayer::Runtime(map));
    }

    /// Writes a collection variable, updating an enabled row in the
    /// collection layer or adding the layer where collection variables
    /// belong (above global/dotenv, below environment/folder/request/runtime).
    pub fn set_collection_var(&mut self, name: &str, value: &str) {
        if let Some(VariableLayer::Collection(rows)) = self
            .layers
            .iter_mut()
            .rev()
            .find(|layer| matches!(layer, VariableLayer::Collection(_)))
        {
            if let Some(row) = rows
                .iter_mut()
                .find(|row| row.enabled && row.key.trim() == name)
            {
                value.clone_into(&mut row.value);
            } else {
                rows.push(EnvVariable::new(name.to_owned(), value.to_owned()));
            }
            return;
        }
        let at = self
            .layers
            .iter()
            .position(|layer| {
                matches!(
                    layer,
                    VariableLayer::Environment(_)
                        | VariableLayer::Folder(_)
                        | VariableLayer::Request(_)
                        | VariableLayer::Runtime(_)
                )
            })
            .unwrap_or(self.layers.len());
        self.layers.insert(
            at,
            VariableLayer::Collection(vec![EnvVariable::new(name.to_owned(), value.to_owned())]),
        );
    }

    /// The layers a request resolves against, lowest first: process env,
    /// global variables, the collection's variables, the environment's
    /// parent chain (ancestor first, `env` last), the enclosing folders'
    /// from outermost to innermost, the request's own, and the runtime
    /// overrides on top. `all_envs` is the workspace's environments, for
    /// `env`'s `parent_id` chain; pass an empty slice when it has none.
    pub fn for_request(
        collection: &ImportedCollection,
        request: &SavedRequest,
        env: Option<&AppEnvironment>,
        all_envs: &[AppEnvironment],
        global: &BTreeMap<String, String>,
        runtime: &BTreeMap<String, String>,
    ) -> Self {
        Self::for_request_with_dotenv(
            collection,
            request,
            env,
            all_envs,
            global,
            &BTreeMap::new(),
            runtime,
        )
    }

    /// [`VariableScope::for_request`] with the collection's `.env` values as
    /// the lowest named layer, below global variables.
    pub fn for_request_with_dotenv(
        collection: &ImportedCollection,
        request: &SavedRequest,
        env: Option<&AppEnvironment>,
        all_envs: &[AppEnvironment],
        global: &BTreeMap<String, String>,
        dotenv: &BTreeMap<String, String>,
        runtime: &BTreeMap<String, String>,
    ) -> Self {
        let mut scope = Self::empty();
        scope.push(VariableLayer::ProcessEnv);
        if !dotenv.is_empty() {
            scope.push(VariableLayer::DotEnv(dotenv.clone()));
        }
        if !global.is_empty() {
            scope.push(VariableLayer::Global(global.clone()));
        }
        if !collection.collection.variables.is_empty() {
            scope.push(VariableLayer::Collection(
                collection.collection.variables.clone(),
            ));
        }
        if let Some(env) = env {
            for e in env.chain(all_envs) {
                scope.push(VariableLayer::Environment(e.variables.clone()));
            }
        }
        let mut folders = Vec::new();
        let mut current = request.group_id.as_ref().map(|g| g.as_str().to_owned());
        let mut seen = std::collections::HashSet::new();
        while let Some(group_id) = current {
            if !seen.insert(group_id.clone()) {
                break;
            }
            let Some(group) = find_group(&collection.groups, &group_id) else {
                break;
            };
            folders.push(group.variables.clone());
            current = (!group.parent_is_collection).then(|| group.parent_id.clone());
        }
        folders.reverse();
        for variables in folders.into_iter().filter(|v| !v.is_empty()) {
            scope.push(VariableLayer::Folder(variables));
        }
        if !request.request_vars.is_empty() {
            scope.push(VariableLayer::Request(request.request_vars.clone()));
        }
        if !runtime.is_empty() {
            scope.push(VariableLayer::Runtime(runtime.clone()));
        }
        scope
    }

    /// Merges OAuth 2.0 access tokens, keyed by their configured `token_id`,
    /// into the lowest-precedence OAuth 2.0 layer, for
    /// `{{$oauth2.<id>.access_token}}`. Later calls override earlier ones.
    pub fn set_oauth2_tokens<I>(&mut self, tokens: I)
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut map = self
            .layers
            .iter()
            .find_map(|layer| match layer {
                VariableLayer::OAuth2(tokens) => Some(tokens.clone()),
                _ => None,
            })
            .unwrap_or_default();
        for (id, token) in tokens {
            let id = id.trim();
            if !id.is_empty() && !token.is_empty() {
                map.insert(id.to_owned(), token);
            }
        }
        self.layers
            .retain(|layer| !matches!(layer, VariableLayer::OAuth2(_)));
        if !map.is_empty() {
            self.layers.insert(0, VariableLayer::OAuth2(map));
        }
    }

    /// The OAuth 2.0 access token cached for `token_id`, if any.
    pub fn oauth2_token(&self, token_id: &str) -> Option<String> {
        self.layers.iter().rev().find_map(|layer| match layer {
            VariableLayer::OAuth2(tokens) => tokens.get(token_id).cloned(),
            _ => None,
        })
    }

    /// The value of `name`, looking from the highest layer down.
    pub fn get(&self, name: &str) -> Option<String> {
        self.layers.iter().rev().find_map(|layer| layer.get(name))
    }

    /// Whether `name` is defined by any layer.
    pub fn defines(&self, name: &str) -> bool {
        self.layers.iter().any(|layer| layer.defines(name))
    }

    /// Every name a replacement resolves through more than one layer, for
    /// tests and the UI's "shadowed" hint.
    pub fn shadowed(&self, name: &str) -> bool {
        self.layers.iter().filter(|l| l.get(name).is_some()).count() > 1
    }

    /// Every named variable the scope knows, the highest-precedence layer
    /// winning, sorted by name: what the UI lists for autocomplete. Process
    /// environment entries are skipped because they are open-ended and read
    /// on demand.
    pub fn entries(&self) -> Vec<VariableEntry> {
        let mut found = std::collections::HashMap::new();
        for layer in self.layers.iter().rev() {
            layer.collect_entries(&mut found);
        }
        let mut out: Vec<VariableEntry> = found.into_values().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// Which precedence layer a variable came from, for the UI's scope label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableScopeKind {
    Runtime,
    Request,
    Folder,
    Environment,
    Collection,
    Global,
    DotEnv,
}

impl VariableScopeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Runtime => "Runtime",
            Self::Request => "Request",
            Self::Folder => "Folder",
            Self::Environment => "Environment",
            Self::Collection => "Collection",
            Self::Global => "Global",
            Self::DotEnv => ".env",
        }
    }
}

/// One variable a scope defines, for autocomplete and reference lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableEntry {
    pub name: String,
    pub value: String,
    pub scope: VariableScopeKind,
    pub secret: bool,
}

impl VariableLayer {
    fn collect_entries(&self, found: &mut std::collections::HashMap<String, VariableEntry>) {
        let mut add = |name: &str, value: String, scope: VariableScopeKind, secret: bool| {
            if name.is_empty() || found.contains_key(name) {
                return;
            }
            found.insert(
                name.to_owned(),
                VariableEntry {
                    name: name.to_owned(),
                    value,
                    scope,
                    secret,
                },
            );
        };
        match self {
            VariableLayer::Runtime(map) => {
                for (name, value) in map {
                    add(name, value.clone(), VariableScopeKind::Runtime, false);
                }
            }
            VariableLayer::Global(map) => {
                for (name, value) in map {
                    add(name, value.clone(), VariableScopeKind::Global, false);
                }
            }
            VariableLayer::DotEnv(map) => {
                for (name, value) in map {
                    add(name, value.clone(), VariableScopeKind::DotEnv, true);
                }
            }
            VariableLayer::OAuth2(_) => {}
            VariableLayer::Request(rows) => {
                let mut local = std::collections::HashSet::new();
                for row in rows.iter().filter(|v| v.enabled) {
                    let name = row.key.trim();
                    if local.insert(name.to_owned()) {
                        add(
                            name,
                            row.value.clone(),
                            VariableScopeKind::Request,
                            row.secret,
                        );
                    }
                }
            }
            VariableLayer::Folder(rows) => {
                let mut local = std::collections::HashSet::new();
                for row in rows.iter().filter(|v| v.enabled) {
                    let name = row.key.trim();
                    if local.insert(name.to_owned()) {
                        add(
                            name,
                            row.value.clone(),
                            VariableScopeKind::Folder,
                            row.secret,
                        );
                    }
                }
            }
            VariableLayer::Environment(rows) => {
                let mut local = std::collections::HashSet::new();
                for row in rows.iter().filter(|v| v.enabled) {
                    let name = row.key.trim();
                    if local.insert(name.to_owned()) {
                        add(
                            name,
                            row.value.clone(),
                            VariableScopeKind::Environment,
                            row.secret,
                        );
                    }
                }
            }
            VariableLayer::Collection(rows) => {
                let mut local = std::collections::HashSet::new();
                for row in rows.iter().filter(|v| v.enabled) {
                    let name = row.key.trim();
                    if local.insert(name.to_owned()) {
                        add(
                            name,
                            row.value.clone(),
                            VariableScopeKind::Collection,
                            row.secret,
                        );
                    }
                }
            }
            VariableLayer::ProcessEnv => {}
        }
    }
}

fn find_group<'a>(
    groups: &'a [crate::domain::group::ImportedGroup],
    id: &str,
) -> Option<&'a crate::domain::group::ImportedGroup> {
    for group in groups {
        if group.id == id {
            return Some(group);
        }
        if let Some(found) = find_group(&group.groups, id) {
            return Some(found);
        }
    }
    None
}

const MAX_DEPTH: usize = 10;

/// `text` with every `{{name}}` in `scope` replaced, recursively: a
/// variable's value may itself hold placeholders (up to [`MAX_DEPTH`]
/// levels; a cycle leaves the placeholder that repeated literal).
/// Dynamic `{{$name}}` placeholders come from [`dynamic::generate`]. Whitespace
/// inside the braces is ignored; unknown names and unclosed braces stay
/// literal. As in Postman, a name holds no braces, so a stray `{{` can't
/// swallow the placeholder after it, and `{{{a}}}` is `{`, `a`'s value,
/// then `}`.
pub fn substitute_in(text: &str, scope: &VariableScope) -> String {
    resolve(text, scope, 0)
}

fn resolve(text: &str, scope: &VariableScope, depth: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((span, name)) = next_placeholder(rest) {
        out.push_str(&rest[..span.start]);
        match lookup(name, scope, depth) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[span.clone()]),
        }
        rest = &rest[span.end..];
    }
    out.push_str(rest);
    out
}

fn lookup(name: &str, scope: &VariableScope, depth: usize) -> Option<String> {
    if let Some(rest) = name.strip_prefix("$oauth2.")
        && let Some(id) = rest.strip_suffix(".access_token")
    {
        return (!id.is_empty()).then(|| scope.oauth2_token(id)).flatten();
    }
    if name.starts_with('$') {
        return dynamic::generate(name);
    }
    let value = scope.get(name)?;
    if depth >= MAX_DEPTH {
        // Too deep: stop expanding and keep the literal value as the last
        // resolved text rather than looping forever.
        return Some(value);
    }
    if reaches_self(&value, name, scope, 0) {
        // A cycle: leave the placeholder as written.
        return None;
    }
    Some(resolve(&value, scope, depth + 1))
}

/// Whether `text`, the definition of variable `name` in `scope`, holds
/// (through other variables) a `{{name}}` again: substituting it would
/// loop forever, so the placeholder is left literal.
pub fn reaches_self(text: &str, name: &str, scope: &VariableScope, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let mut rest = text;
    while let Some((span, inner)) = next_placeholder(rest) {
        if inner == name {
            return true;
        }
        if inner != name
            && let Some(next) = scope.get(inner)
            && reaches_self(&next, name, scope, depth + 1)
        {
            return true;
        }
        rest = &rest[span.end..];
    }
    false
}

/// The names in `text` that no layer of `scope` defines, in order and
/// without repeats. Dynamic names are never unresolved.
pub fn unresolved_names(text: &str, scope: &VariableScope) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((span, name)) = next_placeholder(rest) {
        if !name.is_empty()
            && !name.starts_with('$')
            && !scope.defines(name)
            && !out.iter().any(|n| n == name)
        {
            out.push(name.to_owned());
        }
        rest = &rest[span.end..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<EnvVariable> {
        pairs
            .iter()
            .map(|(k, v)| EnvVariable::new((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn scope(layers: Vec<VariableLayer>) -> VariableScope {
        VariableScope { layers }
    }

    #[test]
    fn a_higher_layer_wins() {
        let s = scope(vec![
            VariableLayer::Collection(vars(&[("a", "collection"), ("b", "collection")])),
            VariableLayer::Environment(vars(&[("b", "env")])),
            VariableLayer::Request(vars(&[("a", "request")])),
        ]);
        assert_eq!(substitute_in("{{a}} {{b}}", &s), "request env");
        assert_eq!(s.get("a").as_deref(), Some("request"));
        assert!(s.shadowed("a"));
        assert!(s.shadowed("b"));
    }

    #[test]
    fn values_expand_recursively() {
        let s = scope(vec![VariableLayer::Environment(vars(&[
            ("host", "api.example.com"),
            ("base", "https://{{host}}"),
            ("url", "{{base}}/v1"),
        ]))]);
        assert_eq!(substitute_in("{{url}}", &s), "https://api.example.com/v1");
    }

    #[test]
    fn a_cycle_leaves_the_placeholder_literal() {
        let s = scope(vec![VariableLayer::Environment(vars(&[
            ("a", "{{b}}"),
            ("b", "{{a}}"),
        ]))]);
        assert_eq!(substitute_in("[{{a}}]", &s), "[{{a}}]");
        assert_eq!(substitute_in("[{{b}}]", &s), "[{{b}}]");
    }

    #[test]
    fn depth_is_capped() {
        let mut rows: Vec<(&str, String)> = Vec::new();
        for i in 0..20 {
            rows.push((
                Box::leak(format!("v{i}").into_boxed_str()),
                format!("{{{{v{}}}}}", i + 1),
            ));
        }
        rows.push(("v20", "end".into()));
        let layer: Vec<EnvVariable> = rows
            .iter()
            .map(|(k, v)| EnvVariable::new((*k).to_owned(), v.clone()))
            .collect();
        let s = scope(vec![VariableLayer::Environment(layer)]);
        let out = substitute_in("{{v0}}", &s);
        assert!(out.contains("{{"), "stops before v20: {out}");
        assert!(!out.contains("v20"), "never reaches the end: {out}");
        assert!(!out.is_empty());
    }

    #[test]
    fn dynamic_values_replace_and_unknown_names_stay() {
        let s = VariableScope::empty();
        let out = substitute_in("{{$guid}} {{nope}}", &s);
        assert_eq!(out.matches('-').count(), 4);
        assert!(out.ends_with("{{nope}}"));
    }

    #[test]
    fn dotenv_is_the_lowest_named_layer_and_marked_secret() {
        let s = scope(vec![
            VariableLayer::ProcessEnv,
            VariableLayer::DotEnv(BTreeMap::from([
                ("host".into(), "from-dotenv".into()),
                ("only_env".into(), "env-only".into()),
            ])),
            VariableLayer::Collection(vars(&[("host", "collection")])),
        ]);
        assert_eq!(
            substitute_in("{{host}} {{only_env}}", &s),
            "collection env-only"
        );
        let entries = s.entries();
        let only_env = entries.iter().find(|e| e.name == "only_env").unwrap();
        assert_eq!(only_env.scope, VariableScopeKind::DotEnv);
        assert_eq!(only_env.scope.label(), ".env");
        assert!(only_env.secret);
        let host = entries.iter().find(|e| e.name == "host").unwrap();
        assert_eq!(host.scope, VariableScopeKind::Collection);
        assert!(!host.secret);
    }

    #[test]
    fn process_env_reads_the_process() {
        // HOME exists on every unix; use PATH which is set in this test run.
        let s = scope(vec![VariableLayer::ProcessEnv]);
        let path = substitute_in("{{process.env.PATH}}", &s);
        assert_ne!(path, "{{process.env.PATH}}");
        assert_eq!(
            substitute_in("{{process.env.RUSTMAN_NO_SUCH_VAR}}", &s),
            "{{process.env.RUSTMAN_NO_SUCH_VAR}}"
        );
    }

    #[test]
    fn for_request_layers_every_scope_and_the_env_parent_chain() {
        use crate::domain::collection::{Collection, SavedRequest};
        use crate::domain::group::ImportedCollection;
        let mut collection = Collection::new("C".into());
        collection.variables = vars(&[("a", "collection")]);
        let mut req = SavedRequest::new_in("c".into(), "r".into());
        req.request_vars = vars(&[("d", "request")]);
        let ic = ImportedCollection::from_parts(collection, &[], &[req.clone()]);
        let parent = AppEnvironment {
            parent_id: None,
            variables: vars(&[("e", "parent")]),
            ..AppEnvironment::new("p".into(), "P".into())
        };
        let child = AppEnvironment {
            parent_id: Some("p".into()),
            variables: vars(&[("f", "child")]),
            ..AppEnvironment::new("c2".into(), "C2".into())
        };
        let all = vec![parent, child.clone()];
        let mut global = BTreeMap::new();
        global.insert("g".into(), "global".into());
        let mut runtime = BTreeMap::new();
        runtime.insert("h".into(), "runtime".into());
        let scope = VariableScope::for_request(&ic, &req, Some(&child), &all, &global, &runtime);
        assert_eq!(
            substitute_in("{{a}} {{e}} {{f}} {{g}} {{d}} {{h}}", &scope),
            "collection parent child global request runtime"
        );
    }

    #[test]
    fn set_runtime_var_updates_the_runtime_layer_on_top() {
        let mut s = scope(vec![
            VariableLayer::Environment(vars(&[("token", "env"), ("keep", "env")])),
            VariableLayer::Request(vars(&[("token", "request")])),
            VariableLayer::Runtime(BTreeMap::from([("token".into(), "old".into())])),
        ]);
        s.set_runtime_var("token", "new");
        s.set_runtime_var("added", "one");
        assert_eq!(
            substitute_in("{{token}} {{keep}} {{added}}", &s),
            "new env one"
        );
        assert_eq!(
            s.layers
                .iter()
                .filter(|layer| matches!(layer, VariableLayer::Runtime(_)))
                .count(),
            1,
            "no second runtime layer is added"
        );

        let mut empty = VariableScope::empty();
        empty.push(VariableLayer::Request(vars(&[("token", "request")])));
        empty.set_runtime_var("token", "runtime");
        assert_eq!(substitute_in("{{token}}", &empty), "runtime");
        assert!(
            matches!(empty.layers.last(), Some(VariableLayer::Runtime(_))),
            "a new runtime layer goes on top"
        );
    }

    #[test]
    fn set_collection_var_creates_the_layer_in_precedence_order_and_updates_rows() {
        let mut s = scope(vec![
            VariableLayer::ProcessEnv,
            VariableLayer::DotEnv(BTreeMap::from([("only_env".into(), "1".into())])),
            VariableLayer::Global(BTreeMap::from([("tenant".into(), "global".into())])),
            VariableLayer::Environment(vars(&[("tenant", "env")])),
            VariableLayer::Folder(vars(&[("other", "folder")])),
            VariableLayer::Request(vars(&[("other", "request")])),
        ]);
        s.set_collection_var("tenant", "collection");
        s.set_collection_var("fresh", "2");
        assert_eq!(substitute_in("{{tenant}}", &s), "env");
        assert_eq!(substitute_in("{{fresh}}", &s), "2");
        let position = s
            .layers
            .iter()
            .position(|layer| matches!(layer, VariableLayer::Collection(_)))
            .expect("a collection layer is inserted");
        assert!(matches!(s.layers[position - 1], VariableLayer::Global(_)));
        assert!(matches!(
            s.layers[position + 1],
            VariableLayer::Environment(_)
        ));

        let mut existing = scope(vec![
            VariableLayer::Collection(vars(&[("a", "old"), ("off", "old")])),
            VariableLayer::Environment(vars(&[("b", "env")])),
        ]);
        if let VariableLayer::Collection(rows) = &mut existing.layers[0] {
            rows[1].enabled = false;
        }
        existing.set_collection_var("a", "new");
        existing.set_collection_var("off", "on");
        existing.set_collection_var("b", "from-script");
        assert_eq!(substitute_in("{{a}}", &existing), "new");
        assert_eq!(substitute_in("{{off}}", &existing), "on");
        assert_eq!(
            substitute_in("{{b}}", &existing),
            "env",
            "an environment row still shadows a collection write"
        );
        let VariableLayer::Collection(rows) = &existing.layers[0] else {
            panic!("collection layer stays first");
        };
        assert_eq!(rows[0].value, "new");
        assert!(!rows[1].enabled, "the disabled row is left alone");
        assert_eq!(
            rows.iter()
                .filter(|row| row.enabled && row.key.trim() == "off")
                .count(),
            1
        );
        assert_eq!(
            existing
                .layers
                .iter()
                .filter(|layer| matches!(layer, VariableLayer::Collection(_)))
                .count(),
            1
        );
    }

    #[test]
    fn oauth2_tokens_resolve_by_id_and_unknown_placeholders_stay_literal() {
        let mut s = scope(vec![VariableLayer::Environment(vars(&[("token", "env")]))]);
        s.set_oauth2_tokens([
            ("auth".to_owned(), "tok-one".to_owned()),
            (String::new(), "ignored".to_owned()),
        ]);
        s.set_oauth2_tokens([("auth".to_owned(), "tok-two".to_owned())]);
        assert_eq!(
            substitute_in("Bearer {{$oauth2.auth.access_token}}", &s),
            "Bearer tok-two"
        );
        assert_eq!(
            substitute_in("{{$oauth2.missing.access_token}}", &s),
            "{{$oauth2.missing.access_token}}"
        );
        assert_eq!(
            substitute_in("{{$oauth2.auth.refresh_token}}", &s),
            "{{$oauth2.auth.refresh_token}}"
        );
        assert_eq!(substitute_in("{{token}}", &s), "env");
        assert_eq!(s.get("$oauth2.auth.access_token"), None);
    }

    #[test]
    fn unresolved_names_are_listed_once_in_order() {
        let s = scope(vec![VariableLayer::Environment(vars(&[("a", "1")]))]);
        assert_eq!(
            unresolved_names("{{a}} {{b}} {{c}} {{b}} {{$guid}} {{}}", &s),
            ["b", "c"]
        );
    }
}
