//! `rustman-engine` as a [`ScriptHost`], for the app and the CLI alike.

use std::collections::BTreeMap;

use rustman_core::script::{Effect, ScriptError, ScriptHost, ScriptInput};
use rustman_core::vars::{VariableLayer, VariableScope, substitute_in};
use rustman_engine::{HostHooks, HostInput, ResponseInput};

/// Runs scripts in Rustman's scripting language.
#[derive(Debug, Clone, Copy, Default)]
pub struct Engine;

impl ScriptHost for Engine {
    fn run(&self, source: &str, input: ScriptInput) -> Result<Vec<Effect>, ScriptError> {
        let mut variables = BTreeMap::new();
        for (name, value) in &input.env {
            variables.insert(name.clone(), value.clone());
        }
        let mut scope = VariableScope::empty();
        scope.push(VariableLayer::ProcessEnv);
        if !variables.is_empty() {
            scope.push(VariableLayer::Global(variables));
        }
        let hooks = ScopeHooks { scope };
        let input = HostInput {
            env_vars: input.env,
            headers: input.headers,
            cookies: input.cookies,
            body: input.body,
            url: input.url,
            method: input.method,
            request_name: input.request_name,
            tags: input.tags,
            iteration_data: input.iteration_data,
            response: input.response.map(|r| ResponseInput {
                status: r.status,
                status_text: r.status_text,
                headers: r.headers,
                body: r.body,
                duration_ms: r.duration_ms,
                url: r.url,
                size_bytes: r.size_bytes,
            }),
        };
        let outcome = rustman_engine::run_with(source, input, &hooks)
            .map_err(|e| ScriptError::new(e.to_string()))?;
        Ok(outcome.effects.into_iter().map(effect).collect())
    }
}

/// Resolves `interpolate(...)` in a script against the variables the script
/// can see, including dynamic `{{$name}}` values.
struct ScopeHooks {
    scope: VariableScope,
}

impl HostHooks for ScopeHooks {
    fn interpolate(&self, text: &str) -> String {
        substitute_in(text, &self.scope)
    }
}

fn effect(effect: rustman_engine::Effect) -> Effect {
    match effect {
        rustman_engine::Effect::SetEnv(name, value) => Effect::SetEnv { name, value },
        rustman_engine::Effect::SetHeader(name, value) => Effect::SetHeader { name, value },
        rustman_engine::Effect::DeleteHeader(name) => Effect::DeleteHeader(name),
        rustman_engine::Effect::SetBody(body) => Effect::SetBody(body),
        rustman_engine::Effect::SetUrl(url) => Effect::SetUrl(url),
        rustman_engine::Effect::SetMethod(method) => Effect::SetMethod(method),
        rustman_engine::Effect::SetRuntimeVar(name, value) => Effect::SetRuntimeVar { name, value },
        rustman_engine::Effect::SetCollectionVar(name, value) => {
            Effect::SetCollectionVar { name, value }
        }
        rustman_engine::Effect::SetNextRequest(name) => Effect::SetNextRequest(name),
        rustman_engine::Effect::SkipRequest => Effect::SkipRequest,
        rustman_engine::Effect::StopExecution => Effect::StopExecution,
        rustman_engine::Effect::Test { name, passed } => Effect::Test { name, passed },
        rustman_engine::Effect::Log(text) => Effect::Log(text),
    }
}

#[cfg(test)]
mod tests {
    use rustman_core::script::ScriptResponse;

    use super::*;

    #[test]
    fn effects_come_back_in_order() {
        let effects = Engine
            .run(
                "set_env(\"a\", \"1\")\nset_header(\"X-A\", \"2\")\ndelete_header(\"X-B\")\nset_body(\"b\")\nset_url(\"https://api.test/new\")\nset_method(\"patch\")\ntest(\"t\", true)\nprint(\"hi\")",
                ScriptInput::default(),
            )
            .unwrap();
        assert_eq!(
            effects,
            [
                Effect::SetEnv {
                    name: "a".into(),
                    value: "1".into()
                },
                Effect::SetHeader {
                    name: "X-A".into(),
                    value: "2".into()
                },
                Effect::DeleteHeader("X-B".into()),
                Effect::SetBody("b".into()),
                Effect::SetUrl("https://api.test/new".into()),
                Effect::SetMethod("PATCH".into()),
                Effect::Test {
                    name: "t".into(),
                    passed: true
                },
                Effect::Log("hi".into()),
            ]
        );
    }

    #[test]
    fn scripts_read_their_input() {
        let input = ScriptInput {
            env: vec![("token".into(), "t0k".into())],
            method: "POST".into(),
            request_name: "Create".into(),
            tags: vec!["smoke".into()],
            response: Some(ScriptResponse {
                status: 201,
                status_text: "Created".into(),
                headers: vec![("x-id".into(), "7".into())],
                body: "{\"id\": 7}".into(),
                duration_ms: 12,
                url: "https://api.test/items".into(),
                size_bytes: 8,
            }),
            ..ScriptInput::default()
        };
        let effects = Engine
            .run(
                "test(\"created\", response.status == 201)\ntest(\"token\", env(\"token\") == \"t0k\")\ntest(\"meta\", method() == \"POST\" && request_name() == \"Create\" && tags()[0] == \"smoke\")\ntest(\"details\", response.status_text == \"Created\" && response.headers[\"x-id\"] == \"7\" && response.duration_ms == 12 && response.size_bytes == 8)",
                input,
            )
            .unwrap();
        assert_eq!(effects.len(), 4);
        assert!(
            effects
                .iter()
                .all(|e| matches!(e, Effect::Test { passed: true, .. })),
            "{effects:?}"
        );
    }

    #[test]
    fn interpolate_resolves_variables_and_dynamic_values() {
        let input = ScriptInput {
            env: vec![
                ("host".into(), "api.test".into()),
                ("id".into(), "42".into()),
            ],
            ..ScriptInput::default()
        };
        let effects = Engine
            .run(
                "set_url(interpolate(\"https://{{host}}/items/{{id}}?g={{$guid}}\"))",
                input,
            )
            .unwrap();
        let [Effect::SetUrl(url)] = effects.as_slice() else {
            panic!("expected one SetUrl, got {effects:?}");
        };
        assert!(url.starts_with("https://api.test/items/42?g="), "{url}");
        assert!(!url.contains("{{"), "{url}");
        let guid = url.split_once("?g=").unwrap().1;
        assert_eq!(guid.len(), 36, "dynamic guid resolved: {url}");
        assert_eq!(guid.matches('-').count(), 4, "dynamic guid shape: {url}");
    }

    #[test]
    fn hash_and_hmac_builtins_run_through_the_host() {
        let input = ScriptInput {
            env: vec![("secret".into(), "key".into())],
            body: "The quick brown fox jumps over the lazy dog".into(),
            ..ScriptInput::default()
        };
        let effects = Engine
            .run(
                "test(\"sha256\", sha256(\"abc\") == \"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\")\ntest(\"hmac\", hmac_sha256(body(), env(\"secret\")) == \"f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8\")\nset_header(\"X-Signature\", hmac_sha256(body(), env(\"secret\")))",
                input,
            )
            .unwrap();
        assert!(
            effects[..2]
                .iter()
                .all(|e| matches!(e, Effect::Test { passed: true, .. })),
            "{effects:?}"
        );
        assert_eq!(
            effects[2],
            Effect::SetHeader {
                name: "X-Signature".into(),
                value: "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8".into()
            }
        );
    }

    #[test]
    fn a_broken_script_is_an_error_worded_for_the_user() {
        let err = Engine.run("set_env(", ScriptInput::default()).unwrap_err();
        assert!(!err.to_string().is_empty());
    }
}
