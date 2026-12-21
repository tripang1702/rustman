//! Fuzz and property tests for the collection importers: Postman, OpenAPI
//! (JSON and YAML), HTTPie exports, Rustman's native format, and the
//! registry that sniffs which one a file is.
//!
//! A user picks the file, so anything may come in: every input must end in
//! `Ok` or an `Err` with a message, never a panic or a blown stack.

mod fuzz_support;

use std::time::{Duration, Instant};

use fuzz_support::{Rng, assert_linear, cases, fuzz, long_run, size};
use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::group::{ImportedCollection, ImportedGroup};
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
};
use rustman_core::secrets::strip_collection_secrets;
use rustman_formats::export::{
    har::export as export_har, openapi::export as export_openapi,
    opencollection::export as export_opencollection,
};
use rustman_formats::import::{
    BrunoFile, ExportOptions, FormatRegistry, bruno, har, httpie_export, import_bruno_files,
    import_collection, insomnia, native_export, native_export_all, native_import, opencollection,
    postman, swagger, wsdl,
};
use serde_json::{Map, Value, json};

// ── Generators ───────────────────────────────────────────────────────────────

fn number(rng: &mut Rng) -> Value {
    match rng.below(8) {
        0 => json!(i64::MIN),
        1 => json!(u64::MAX),
        2 => json!(1e308),
        3 => json!(-0.0),
        4 => json!(0.1),
        5 => json!(rng.below(1000)),
        6 => json!(-1),
        _ => json!(f64::MIN_POSITIVE),
    }
}

/// Any JSON value: the wrong type for whatever position it lands in.
fn junk(rng: &mut Rng, depth: usize) -> Value {
    match rng.below(if depth == 0 { 4 } else { 6 }) {
        0 => Value::Null,
        1 => Value::Bool(rng.chance(50)),
        2 => number(rng),
        3 => Value::String(rng.text(16)),
        4 => Value::Array((0..rng.below(4)).map(|_| junk(rng, depth - 1)).collect()),
        _ => Value::Object(
            (0..rng.below(4))
                .map(|_| (rng.text(6), junk(rng, depth - 1)))
                .collect(),
        ),
    }
}

/// `value`, or now and then a value of the wrong type.
fn w(value: Value, rng: &mut Rng) -> Value {
    if rng.chance(7) { junk(rng, 2) } else { value }
}

fn text(rng: &mut Rng) -> Value {
    let s = match rng.below(4) {
        0 => rng.text(20),
        1 => (*rng.pick(&[
            "",
            "{{base}}/a?b=1",
            "https://x.io/p?q=a%20b&r",
            "{\"a\": 1}",
            "[1, 2",
            "GET",
            "post",
            "TRACE",
            "json",
            "text",
            "file",
            "query",
            "header",
            "HS256",
            "true",
        ]))
        .to_owned(),
        _ => rng.text_from(
            &['a', '{', '}', '"', ':', '?', '&', '=', '%', '/', '#', 'é'],
            12,
        ),
    };
    w(Value::String(s), rng)
}

/// An object holding a random subset of `fields`, values from `make`.
fn object(fields: Vec<(&str, Value)>, rng: &mut Rng) -> Value {
    let mut map = Map::new();
    for (key, value) in fields {
        if rng.chance(80) {
            map.insert(key.to_owned(), value);
        }
    }
    if rng.chance(10) {
        map.insert(rng.text(8), junk(rng, 1));
    }
    w(Value::Object(map), rng)
}

fn list(rng: &mut Rng, max: usize, mut item: impl FnMut(&mut Rng) -> Value) -> Value {
    let items = (0..rng.below(max + 1)).map(|_| item(rng)).collect();
    w(Value::Array(items), rng)
}

fn key_values(rng: &mut Rng) -> Value {
    list(rng, 3, |rng| {
        let fields = vec![
            ("key", text(rng)),
            ("value", text(rng)),
            ("disabled", w(Value::Bool(rng.chance(30)), rng)),
            ("type", text(rng)),
            ("src", text(rng)),
            ("contentType", text(rng)),
        ];
        object(fields, rng)
    })
}

fn postman_auth(rng: &mut Rng) -> Value {
    let kind = *rng.pick(&[
        "bearer", "basic", "apikey", "jwt", "noauth", "inherit", "oauth2", "digest", "ntlm", "",
    ]);
    let settings = |rng: &mut Rng| {
        if rng.chance(50) {
            list(rng, 6, |rng| {
                let key = *rng.pick(&[
                    "token",
                    "username",
                    "password",
                    "key",
                    "value",
                    "in",
                    "algorithm",
                    "isSecretBase64Encoded",
                    "addTokenTo",
                    "headerPrefix",
                    "header",
                    "payload",
                    "secret",
                ]);
                let value = match rng.below(3) {
                    0 => json!("{\"sub\": \"u\"}"),
                    1 => json!(false),
                    _ => text(rng),
                };
                object(vec![("key", json!(key)), ("value", value)], rng)
            })
        } else {
            object(
                vec![
                    ("token", text(rng)),
                    ("username", text(rng)),
                    ("in", text(rng)),
                    ("payload", text(rng)),
                ],
                rng,
            )
        }
    };
    let fields = vec![
        ("type", w(json!(kind), rng)),
        ("bearer", settings(rng)),
        ("basic", settings(rng)),
        ("apikey", settings(rng)),
        ("jwt", settings(rng)),
    ];
    object(fields, rng)
}

fn postman_url(rng: &mut Rng) -> Value {
    if rng.chance(40) {
        return text(rng);
    }
    let fields = vec![
        ("raw", text(rng)),
        ("protocol", text(rng)),
        (
            "host",
            if rng.chance(50) {
                list(rng, 3, text)
            } else {
                text(rng)
            },
        ),
        ("port", text(rng)),
        (
            "path",
            list(rng, 3, |rng| {
                if rng.chance(30) {
                    object(vec![("value", text(rng))], rng)
                } else {
                    text(rng)
                }
            }),
        ),
        ("query", key_values(rng)),
    ];
    object(fields, rng)
}

fn postman_body(rng: &mut Rng) -> Value {
    let mode = *rng.pick(&[
        "raw",
        "graphql",
        "formdata",
        "urlencoded",
        "file",
        "none",
        "",
    ]);
    let fields = vec![
        ("mode", w(json!(mode), rng)),
        ("raw", text(rng)),
        (
            "options",
            object(
                vec![("raw", object(vec![("language", text(rng))], rng))],
                rng,
            ),
        ),
        ("formdata", key_values(rng)),
        ("urlencoded", key_values(rng)),
        (
            "graphql",
            object(
                vec![
                    ("query", text(rng)),
                    (
                        "variables",
                        if rng.chance(50) {
                            text(rng)
                        } else {
                            junk(rng, 2)
                        },
                    ),
                ],
                rng,
            ),
        ),
    ];
    object(fields, rng)
}

fn postman_item(rng: &mut Rng, depth: usize) -> Value {
    if depth > 0 && rng.chance(30) {
        let fields = vec![
            ("name", text(rng)),
            ("item", list(rng, 3, |rng| postman_item(rng, depth - 1))),
            ("auth", postman_auth(rng)),
        ];
        return object(fields, rng);
    }
    let request = if rng.chance(15) {
        text(rng)
    } else {
        let fields = vec![
            ("method", text(rng)),
            ("url", postman_url(rng)),
            ("header", key_values(rng)),
            ("body", postman_body(rng)),
            ("auth", postman_auth(rng)),
        ];
        object(fields, rng)
    };
    object(vec![("name", text(rng)), ("request", request)], rng)
}

fn postman_collection(rng: &mut Rng) -> Value {
    let info = object(
        vec![
            ("_postman_id", text(rng)),
            ("name", text(rng)),
            (
                "schema",
                json!("https://schema.getpostman.com/json/collection/v2.1.0/collection.json"),
            ),
        ],
        rng,
    );
    let fields = vec![
        ("info", info),
        ("item", list(rng, 4, |rng| postman_item(rng, 3))),
        ("auth", postman_auth(rng)),
    ];
    object(fields, rng)
}

fn schema(rng: &mut Rng, depth: usize) -> Value {
    let kind = *rng.pick(&[
        "object", "array", "string", "number", "integer", "boolean", "null", "",
    ]);
    let mut fields = vec![
        ("type", w(json!(kind), rng)),
        ("example", junk(rng, 1)),
        ("default", junk(rng, 1)),
    ];
    if rng.chance(20) {
        let target = *rng.pick(&[
            "#/components/schemas/A",
            "#/components/schemas/B",
            "#/definitions/Self",
            "#",
            "",
        ]);
        fields.push(("$ref", json!(target)));
    }
    if depth > 0 {
        fields.push((
            "properties",
            object(
                vec![
                    ("a", schema(rng, depth - 1)),
                    ("ü", schema(rng, depth - 1)),
                    ("", schema(rng, depth - 1)),
                ],
                rng,
            ),
        ));
        fields.push(("items", schema(rng, depth - 1)));
    }
    object(fields, rng)
}

fn parameter(rng: &mut Rng) -> Value {
    let location = *rng.pick(&["query", "header", "path", "body", "cookie", "formData"]);
    let fields = vec![
        ("name", text(rng)),
        ("in", w(json!(location), rng)),
        ("required", w(json!(rng.chance(50)), rng)),
        ("example", junk(rng, 1)),
        ("schema", schema(rng, 2)),
    ];
    object(fields, rng)
}

fn operation(rng: &mut Rng) -> Value {
    let content_type = *rng.pick(&[
        "application/json",
        "*/*",
        "text/plain",
        "application/xml",
        "application/vnd.api+json",
    ]);
    let content = {
        let mut map = Map::new();
        map.insert(
            content_type.to_owned(),
            object(vec![("schema", schema(rng, 3))], rng),
        );
        w(Value::Object(map), rng)
    };
    let fields = vec![
        ("summary", text(rng)),
        ("operationId", text(rng)),
        ("parameters", list(rng, 4, parameter)),
        ("requestBody", object(vec![("content", content)], rng)),
        (
            "security",
            list(rng, 2, |rng| {
                object(
                    vec![
                        ("bearerAuth", list(rng, 2, text)),
                        ("apiKeyAuth", list(rng, 2, text)),
                        ("oauth", list(rng, 2, text)),
                        ("digest", list(rng, 2, text)),
                    ],
                    rng,
                )
            }),
        ),
    ];
    object(fields, rng)
}

#[allow(clippy::too_many_lines)]
fn openapi_spec(rng: &mut Rng) -> Value {
    let mut paths = Map::new();
    for _ in 0..rng.below(4) {
        let path = rng.pick(&["/pets", "/pets/{id}", "/ü/😀", "", "/a?b=1", "pets"]);
        let mut item = Map::new();
        for method in [
            "get", "post", "put", "patch", "delete", "head", "options", "trace",
        ] {
            if rng.chance(30) {
                item.insert(method.to_owned(), operation(rng));
            }
        }
        if rng.chance(20) {
            item.insert("$ref".to_owned(), json!("#/paths/~1pets"));
        }
        paths.insert((*path).to_owned(), w(Value::Object(item), rng));
    }
    let security_schemes = object(
        vec![
            (
                "bearerAuth",
                object(
                    vec![("type", w(json!("http"), rng)), ("scheme", text(rng))],
                    rng,
                ),
            ),
            (
                "apiKeyAuth",
                object(
                    vec![
                        ("type", w(json!("apiKey"), rng)),
                        ("in", text(rng)),
                        ("name", text(rng)),
                    ],
                    rng,
                ),
            ),
            (
                "oauth",
                object(
                    vec![
                        ("type", w(json!("oauth2"), rng)),
                        (
                            "flows",
                            object(
                                vec![
                                    (
                                        "clientCredentials",
                                        object(
                                            vec![
                                                ("tokenUrl", text(rng)),
                                                ("refreshUrl", text(rng)),
                                                ("scopes", object(vec![("read", text(rng))], rng)),
                                            ],
                                            rng,
                                        ),
                                    ),
                                    (
                                        "authorizationCode",
                                        object(
                                            vec![
                                                ("authorizationUrl", text(rng)),
                                                ("tokenUrl", text(rng)),
                                                ("scopes", object(vec![("write", text(rng))], rng)),
                                            ],
                                            rng,
                                        ),
                                    ),
                                    (
                                        "implicit",
                                        object(vec![("authorizationUrl", text(rng))], rng),
                                    ),
                                ],
                                rng,
                            ),
                        ),
                    ],
                    rng,
                ),
            ),
            ("odd", junk(rng, 1)),
        ],
        rng,
    );
    let components = json!({
        "schemas": {
            "A": {"$ref": "#/components/schemas/B"},
            "B": {"type": "object", "properties": {"a": {"$ref": "#/components/schemas/A"}}},
        },
        "securitySchemes": security_schemes,
    });
    let mut fields = vec![
        ("info", object(vec![("title", text(rng))], rng)),
        ("paths", w(Value::Object(paths), rng)),
        (
            "servers",
            list(rng, 2, |rng| object(vec![("url", text(rng))], rng)),
        ),
        ("host", text(rng)),
        ("basePath", text(rng)),
        ("schemes", list(rng, 2, text)),
        ("components", components),
        (
            "security",
            list(rng, 2, |rng| {
                object(
                    vec![
                        ("bearerAuth", list(rng, 2, text)),
                        ("apiKeyAuth", list(rng, 2, text)),
                        ("oauth", list(rng, 2, text)),
                        ("odd", list(rng, 2, text)),
                    ],
                    rng,
                )
            }),
        ),
    ];
    fields.push(if rng.chance(50) {
        ("openapi", w(json!("3.0.3"), rng))
    } else {
        ("swagger", w(json!("2.0"), rng))
    });
    object(fields, rng)
}

fn httpie_export_file(rng: &mut Rng) -> Value {
    let fields = vec![
        ("name", text(rng)),
        (
            "requests",
            list(rng, 4, |rng| {
                let headers = object(
                    vec![
                        ("Accept", text(rng)),
                        ("!X-Off", text(rng)),
                        ("", text(rng)),
                    ],
                    rng,
                );
                let fields = vec![
                    ("name", text(rng)),
                    ("method", text(rng)),
                    ("url", text(rng)),
                    ("headers", headers),
                    ("body", text(rng)),
                    ("body_type", text(rng)),
                ];
                object(fields, rng)
            }),
        ),
    ];
    object(fields, rng)
}

fn named_rows(rng: &mut Rng) -> Value {
    list(rng, 3, |rng| {
        let fields = vec![
            ("name", text(rng)),
            ("value", text(rng)),
            ("key", text(rng)),
            ("disabled", w(Value::Bool(rng.chance(25)), rng)),
            ("type", text(rng)),
            ("contentType", text(rng)),
            ("filePath", text(rng)),
            ("selected", w(Value::Bool(rng.chance(40)), rng)),
        ];
        object(fields, rng)
    })
}

fn har_file(rng: &mut Rng) -> Value {
    let entries = list(rng, 4, |rng| {
        let request = if rng.chance(12) {
            text(rng)
        } else {
            object(
                vec![
                    ("method", text(rng)),
                    ("url", text(rng)),
                    ("headers", named_rows(rng)),
                    ("cookies", named_rows(rng)),
                    ("queryString", named_rows(rng)),
                    (
                        "postData",
                        object(
                            vec![
                                ("mimeType", text(rng)),
                                ("text", text(rng)),
                                ("params", named_rows(rng)),
                            ],
                            rng,
                        ),
                    ),
                ],
                rng,
            )
        };
        object(vec![("_name", text(rng)), ("request", request)], rng)
    });
    let log = object(
        vec![
            ("version", text(rng)),
            (
                "pages",
                list(rng, 2, |rng| object(vec![("title", text(rng))], rng)),
            ),
            ("entries", entries),
        ],
        rng,
    );
    object(vec![("log", log)], rng)
}

fn insomnia_auth(rng: &mut Rng) -> Value {
    let kind = *rng.pick(&[
        "bearer", "basic", "apikey", "oauth2", "none", "digest", "ntlm", "unknown", "",
    ]);
    object(
        vec![
            ("type", w(json!(kind), rng)),
            ("token", text(rng)),
            ("prefix", text(rng)),
            ("username", text(rng)),
            ("password", text(rng)),
            ("key", text(rng)),
            ("value", text(rng)),
            ("in", text(rng)),
            ("grantType", text(rng)),
            ("authorizationUrl", text(rng)),
            ("accessTokenUrl", text(rng)),
            ("refreshTokenUrl", text(rng)),
            ("clientId", text(rng)),
            ("clientSecret", text(rng)),
            ("scope", text(rng)),
            ("redirectUrl", text(rng)),
            ("tokenPrefix", text(rng)),
            ("disabled", w(Value::Bool(rng.chance(15)), rng)),
        ],
        rng,
    )
}

fn insomnia_file(rng: &mut Rng) -> Value {
    let resources = list(rng, 5, |rng| {
        let kind = *rng.pick(&[
            "workspace",
            "request_group",
            "request",
            "environment",
            "unknown",
        ]);
        let mut fields = vec![
            ("_id", text(rng)),
            ("_type", w(json!(kind), rng)),
            ("parentId", text(rng)),
            ("name", text(rng)),
            ("metaSortKey", number(rng)),
            ("description", text(rng)),
            ("color", text(rng)),
        ];
        match kind {
            "request" => {
                fields.extend([
                    ("method", text(rng)),
                    ("url", text(rng)),
                    ("parameters", named_rows(rng)),
                    ("headers", named_rows(rng)),
                    ("authentication", insomnia_auth(rng)),
                    (
                        "body",
                        object(
                            vec![
                                ("mimeType", text(rng)),
                                ("text", text(rng)),
                                ("params", named_rows(rng)),
                            ],
                            rng,
                        ),
                    ),
                ]);
            }
            "environment" | "request_group" => fields.push((
                if kind == "environment" {
                    "data"
                } else {
                    "environment"
                },
                object(
                    vec![
                        ("base_url", text(rng)),
                        ("token", text(rng)),
                        (
                            "off",
                            object(
                                vec![
                                    ("value", text(rng)),
                                    ("disabled", w(Value::Bool(true), rng)),
                                ],
                                rng,
                            ),
                        ),
                    ],
                    rng,
                ),
            )),
            "workspace" => fields.push(("scope", text(rng))),
            _ => {}
        }
        object(fields, rng)
    });
    object(
        vec![
            ("_type", w(json!("export"), rng)),
            ("__export_format", w(json!(4), rng)),
            ("resources", resources),
        ],
        rng,
    )
}

#[allow(clippy::too_many_lines)]
fn opencollection_auth(rng: &mut Rng) -> Value {
    let kind = *rng.pick(&[
        "bearer", "basic", "apikey", "oauth2", "wsse", "awsv4", "digest", "ntlm", "oauth1",
        "inherit", "none", "unknown", "",
    ]);
    if matches!(kind, "inherit" | "none") && rng.chance(70) {
        return w(json!(kind), rng);
    }
    let mut fields = vec![
        ("type", w(json!(kind), rng)),
        ("token", text(rng)),
        ("username", text(rng)),
        ("password", text(rng)),
        ("key", text(rng)),
        ("value", text(rng)),
        ("placement", text(rng)),
        ("accessKeyId", text(rng)),
        ("secretAccessKey", text(rng)),
        ("sessionToken", text(rng)),
        ("service", text(rng)),
        ("region", text(rng)),
        ("profileName", text(rng)),
        ("flow", text(rng)),
        ("authorizationUrl", text(rng)),
        ("accessTokenUrl", text(rng)),
        ("refreshTokenUrl", text(rng)),
        ("callbackUrl", text(rng)),
        ("scope", text(rng)),
        (
            "tokenConfig",
            object(
                vec![
                    ("id", text(rng)),
                    ("placement", w(json!({ "query": "access_token" }), rng)),
                ],
                rng,
            ),
        ),
        (
            "credentials",
            object(
                vec![("clientId", text(rng)), ("clientSecret", text(rng))],
                rng,
            ),
        ),
        (
            "resourceOwner",
            object(vec![("username", text(rng)), ("password", text(rng))], rng),
        ),
        (
            "settings",
            object(
                vec![
                    ("autoFetchToken", w(Value::Bool(rng.chance(50)), rng)),
                    ("autoRefreshToken", w(Value::Bool(rng.chance(50)), rng)),
                ],
                rng,
            ),
        ),
        (
            "additionalParameters",
            object(vec![("accessTokenRequest", named_rows(rng))], rng),
        ),
    ];
    if kind == "oauth2" && rng.chance(70) {
        fields.retain(|(key, _)| *key != "flow");
        let flow = *rng.pick(&[
            "client_credentials",
            "resource_owner_password_credentials",
            "authorization_code",
            "implicit",
            "",
            "other",
        ]);
        fields.push(("flow", w(json!(flow), rng)));
    }
    if kind == "oauth2" && rng.chance(20) {
        return object(
            vec![
                ("type", w(json!("oauth2"), rng)),
                ("flow", text(rng)),
                ("token", text(rng)),
            ],
            rng,
        );
    }
    object(fields, rng)
}

fn opencollection_body(rng: &mut Rng) -> Value {
    let kind = *rng.pick(&[
        "json",
        "text",
        "xml",
        "sparql",
        "form-urlencoded",
        "multipart-form",
        "file",
        "graphql",
        "unknown",
        "",
    ]);
    let data = match rng.below(4) {
        0 => text(rng),
        1 => named_rows(rng),
        2 => list(rng, 2, |rng| {
            object(
                vec![
                    ("name", text(rng)),
                    ("type", text(rng)),
                    ("value", text(rng)),
                    ("filePath", text(rng)),
                    ("contentType", text(rng)),
                    ("selected", w(Value::Bool(rng.chance(40)), rng)),
                ],
                rng,
            )
        }),
        _ => object(vec![("query", text(rng)), ("variables", text(rng))], rng),
    };
    let body = object(
        vec![
            ("type", w(json!(kind), rng)),
            ("data", data),
            ("query", text(rng)),
            ("variables", text(rng)),
        ],
        rng,
    );
    if rng.chance(25) {
        let variant = object(
            vec![
                ("title", text(rng)),
                ("selected", w(Value::Bool(rng.chance(50)), rng)),
                ("body", body),
            ],
            rng,
        );
        w(Value::Array(vec![variant]), rng)
    } else {
        body
    }
}

fn opencollection_item(rng: &mut Rng, depth: usize) -> Value {
    let info = |rng: &mut Rng, kind: &str| {
        object(
            vec![
                ("name", text(rng)),
                ("type", w(json!(kind), rng)),
                ("seq", number(rng)),
                ("tags", list(rng, 2, text)),
            ],
            rng,
        )
    };
    if depth > 0 && rng.chance(35) {
        let fields = vec![
            ("info", info(rng, "folder")),
            (
                "request",
                object(
                    vec![
                        ("auth", opencollection_auth(rng)),
                        ("variables", named_rows(rng)),
                        ("headers", named_rows(rng)),
                    ],
                    rng,
                ),
            ),
            (
                "items",
                list(rng, 3, |rng| opencollection_item(rng, depth - 1)),
            ),
        ];
        return object(fields, rng);
    }
    let kind = *rng.pick(&["http", "graphql", "grpc", "websocket", ""]);
    let details = object(
        vec![
            ("method", text(rng)),
            ("url", text(rng)),
            ("headers", named_rows(rng)),
            ("params", named_rows(rng)),
            ("body", opencollection_body(rng)),
            ("auth", opencollection_auth(rng)),
        ],
        rng,
    );
    let key = if kind == "graphql" { "graphql" } else { "http" };
    let runtime = object(
        vec![
            ("variables", named_rows(rng)),
            (
                "scripts",
                list(rng, 2, |rng| {
                    object(vec![("type", text(rng)), ("code", text(rng))], rng)
                }),
            ),
            (
                "assertions",
                list(rng, 2, |rng| object(vec![("type", text(rng))], rng)),
            ),
        ],
        rng,
    );
    let settings = object(
        vec![
            ("encodeUrl", w(Value::Bool(rng.chance(50)), rng)),
            ("timeout", number(rng)),
            ("followRedirects", w(Value::Bool(rng.chance(50)), rng)),
            ("maxRedirects", number(rng)),
            ("http", object(vec![("httpVersion", text(rng))], rng)),
            ("graphql", object(vec![("timeout", number(rng))], rng)),
        ],
        rng,
    );
    let fields = vec![
        ("info", info(rng, kind)),
        (key, details),
        ("runtime", runtime),
        ("settings", settings),
    ];
    object(fields, rng)
}

fn opencollection_file(rng: &mut Rng) -> Value {
    let fields = vec![
        ("opencollection", w(json!("1.0.0"), rng)),
        (
            "info",
            object(
                vec![
                    ("name", text(rng)),
                    ("type", text(rng)),
                    ("tags", list(rng, 2, text)),
                ],
                rng,
            ),
        ),
        (
            "config",
            object(
                vec![(
                    "environments",
                    list(rng, 2, |rng| {
                        object(
                            vec![
                                ("name", text(rng)),
                                ("color", text(rng)),
                                ("extends", text(rng)),
                                ("variables", named_rows(rng)),
                            ],
                            rng,
                        )
                    }),
                )],
                rng,
            ),
        ),
        (
            "request",
            object(
                vec![
                    ("headers", named_rows(rng)),
                    ("auth", opencollection_auth(rng)),
                    ("variables", named_rows(rng)),
                    (
                        "scripts",
                        list(rng, 2, |rng| {
                            object(vec![("type", text(rng)), ("code", text(rng))], rng)
                        }),
                    ),
                    (
                        "settings",
                        object(
                            vec![
                                ("http", object(vec![("httpVersion", text(rng))], rng)),
                                ("graphql", object(vec![("timeout", number(rng))], rng)),
                            ],
                            rng,
                        ),
                    ),
                ],
                rng,
            ),
        ),
        ("items", list(rng, 4, |rng| opencollection_item(rng, 2))),
        (
            "extensions",
            object(vec![("x-rustman-tags", list(rng, 2, text))], rng),
        ),
    ];
    object(fields, rng)
}

fn wsdl_document(rng: &mut Rng) -> String {
    let op_count = rng.below(4);
    let mut schema_elements = String::new();
    let mut messages = String::new();
    let mut port_ops = String::new();
    let mut binding_ops = String::new();
    for i in 0..op_count {
        let name = format!("Op{i}");
        let field = format!("arg{i}");
        let extra = if rng.chance(30) {
            "<xsd:element name=\"child\" type=\"tns:Node\"/>"
        } else {
            ""
        };
        schema_elements.push_str(&format!(
            "<xsd:element name=\"{name}\"><xsd:complexType><xsd:sequence><xsd:element name=\"{field}\" type=\"xsd:string\"><xsd:annotation><xsd:documentation>doc {i}</xsd:documentation></xsd:annotation></xsd:element>{extra}</xsd:sequence></xsd:complexType></xsd:element>"
        ));
        messages.push_str(&format!(
            "<message name=\"{name}Request\"><part name=\"parameters\" element=\"tns:{name}\"/></message><message name=\"{name}Response\"><part name=\"parameters\" type=\"xsd:string\"/></message>"
        ));
        port_ops.push_str(&format!(
            "<operation name=\"{name}\"><input message=\"tns:{name}Request\"/><output message=\"tns:{name}Response\"/></operation>"
        ));
        binding_ops.push_str(&format!(
            "<operation name=\"{name}\"><soap:operation soapAction=\"urn:{name}\"/></operation>"
        ));
    }
    let types = if op_count > 0 {
        format!(
            "<types><xsd:schema targetNamespace=\"urn:test\"><xsd:complexType name=\"Node\"><xsd:sequence><xsd:element name=\"value\" type=\"xsd:string\"/><xsd:element name=\"next\" type=\"tns:Node\" minOccurs=\"0\"/></xsd:sequence></xsd:complexType>{schema_elements}</xsd:schema></types>"
        )
    } else {
        String::new()
    };
    let binding = if rng.chance(85) {
        format!(
            "<binding name=\"B\" type=\"tns:Port\"><soap:binding transport=\"http://schemas.xmlsoap.org/soap/http\"/>{binding_ops}</binding>"
        )
    } else {
        String::new()
    };
    let service = if rng.chance(80) {
        let location = if rng.chance(80) {
            "http://example.com/svc"
        } else {
            ""
        };
        format!(
            "<service name=\"Svc\"><port name=\"P\" binding=\"tns:B\"><soap:address location=\"{location}\"/></port></service>"
        )
    } else {
        String::new()
    };
    format!(
        "<?xml version=\"1.0\"?><definitions xmlns=\"http://schemas.xmlsoap.org/wsdl/\" xmlns:soap=\"http://schemas.xmlsoap.org/wsdl/soap/\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:tns=\"urn:test\" targetNamespace=\"urn:test\" name=\"Svc\">{types}{messages}<portType name=\"Port\">{port_ops}</portType>{binding}{service}</definitions>"
    )
}

/// A random edit somewhere inside `value`: a node swapped for junk, a key
/// dropped, an array item duplicated.
fn mutate_value(rng: &mut Rng, value: &mut Value) {
    match value {
        Value::Object(map) if !map.is_empty() && rng.chance(70) => {
            let key = map
                .keys()
                .nth(rng.below(map.len()))
                .cloned()
                .expect("in range");
            match rng.below(4) {
                0 => {
                    map.remove(&key);
                }
                1 => {
                    map.insert(key, junk(rng, 2));
                }
                _ => mutate_value(rng, map.get_mut(&key).expect("present")),
            }
        }
        Value::Array(items) if !items.is_empty() && rng.chance(70) => {
            let i = rng.below(items.len());
            match rng.below(4) {
                0 => {
                    items.remove(i);
                }
                1 => {
                    let copy = items[i].clone();
                    items.push(copy);
                }
                _ => mutate_value(rng, &mut items[i]),
            }
        }
        _ => *value = junk(rng, 2),
    }
}

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

const FIXTURES: &[&str] = &[
    "har-sample.har",
    "insomnia-v4.json",
    "openapi-generator-sample.json",
    "openapi-security.json",
    "petstore-oas3.json",
    "petstore-swagger2.json",
    "postman-v2.0-users.json",
    "postman-v2.1-storefront.json",
    "storefront-oas3.json",
];

/// Fixtures that aren't JSON: XML and YAML.
const TEXT_FIXTURES: &[&str] = &["opencollection-storefront.yml", "wsdl-calculator.wsdl"];

// ── No panics ────────────────────────────────────────────────────────────────

/// Every entry point a dropped file can reach. Errors must say something.
fn import_everything(text: &str) {
    let registry = FormatRegistry::standard();
    let ranked = registry.ranked(text);
    assert_eq!(ranked.len(), 9, "every importer is ranked");
    let check = |what: &str, result: Result<(), String>| {
        if let Err(message) = result {
            assert!(
                !message.trim().is_empty(),
                "{what} failed without a message"
            );
        }
    };
    check("import_collection", import_collection(text).map(drop));
    check("postman", postman::import(text).map(drop));
    check("openapi", swagger::import(text).map(drop));
    check("httpie export", httpie_export::import(text).map(drop));
    check("native", native_import(text).map(drop));
    check("har", har::import(text).map(drop));
    check("insomnia", insomnia::import(text).map(drop));
    check("wsdl", wsdl::import(text).map(drop));
    check("opencollection", opencollection::import(text).map(drop));
    check("bruno", bruno::import(text).map(drop));
}

fn as_text(rng: &mut Rng, value: &Value) -> String {
    match rng.below(4) {
        0 => serde_yaml::to_string(value).expect("JSON values serialize as YAML"),
        1 => serde_json::to_string_pretty(value).expect("a JSON value serializes"),
        _ => serde_json::to_string(value).expect("a JSON value serializes"),
    }
}

#[test]
fn random_bytes_never_panic() {
    fuzz(
        0x1_0001,
        cases(3000),
        |rng| {
            let len = rng.below(300);
            String::from_utf8_lossy(&rng.bytes(len)).into_owned()
        },
        import_everything,
    );
}

#[test]
fn postman_shaped_values_never_panic() {
    fuzz(
        0x1_0002,
        cases(2000),
        |rng| {
            let value = postman_collection(rng);
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn openapi_shaped_values_never_panic() {
    fuzz(
        0x1_0003,
        cases(500),
        |rng| {
            let value = openapi_spec(rng);
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn httpie_export_shaped_values_never_panic() {
    fuzz(
        0x1_0004,
        cases(3000),
        |rng| {
            let value = httpie_export_file(rng);
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn har_shaped_values_never_panic() {
    fuzz(
        0x1_0008,
        cases(1000),
        |rng| {
            let value = har_file(rng);
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn insomnia_shaped_values_never_panic() {
    fuzz(
        0x1_0009,
        cases(1000),
        |rng| {
            let value = insomnia_file(rng);
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn opencollection_shaped_values_never_panic() {
    fuzz(
        0x1_000a,
        cases(1000),
        |rng| {
            let value = opencollection_file(rng);
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn wsdl_shaped_documents_never_panic() {
    fuzz(
        0x1_000b,
        cases(1000),
        |rng| {
            let mut doc = wsdl_document(rng);
            if rng.chance(60) {
                doc = rng.mutate(&doc);
            }
            doc
        },
        import_everything,
    );
}

#[test]
fn mutated_fixtures_never_panic() {
    let fixtures: Vec<Value> = FIXTURES
        .iter()
        .map(|name| serde_json::from_str(&fixture(name)).expect("fixtures are JSON"))
        .chain([serde_json::from_str(&native_export_all(
            &[
                rustman_testkit::sample_collection(),
                rustman_testkit::second_collection(),
            ],
            WITH_SECRETS,
        ))
        .expect("native export is JSON")])
        .collect();
    fuzz(
        0x1_0005,
        cases(600),
        |rng| {
            let mut value = rng.pick(&fixtures).clone();
            for _ in 0..rng.range(1, 4) {
                mutate_value(rng, &mut value);
            }
            as_text(rng, &value)
        },
        import_everything,
    );
}

#[test]
fn mutated_fixture_text_never_panics() {
    let texts: Vec<String> = FIXTURES
        .iter()
        .chain(TEXT_FIXTURES)
        .map(|name| fixture(name))
        .collect();
    fuzz(
        0x1_0006,
        cases(500),
        |rng| {
            let base = rng.pick(&texts).clone();
            rng.mutate(&base)
        },
        import_everything,
    );
}

/// YAML the JSON generators can't reach: anchors and aliases, tags,
/// multiple documents, complex keys, block scalars.
fn yaml_soup(rng: &mut Rng) -> String {
    const PIECES: &[&str] = &[
        "openapi: 3.0.0\n",
        "swagger: '2.0'\n",
        "info: {title: T}\n",
        "info: &i {title: T}\n",
        "paths:\n",
        "  /a:\n    get: {summary: s}\n",
        "  /b: *i\n",
        "  /c: &p\n    post:\n      requestBody: {content: {application/json: {schema: {type: object}}}}\n",
        "  /d: *p\n",
        "  /e: *missing\n",
        "x: &a [1, *a]\n",
        "y: &b {k: *b}\n",
        "? [complex, key]\n: value\n",
        "? {a: 1}\n: v\n",
        "1: one\n",
        "null: n\n",
        "~: tilde\n",
        "t: !!binary aGk=\n",
        "u: !custom {a: 1}\n",
        "v: !!float .nan\n",
        "w: !!int 99999999999999999999999\n",
        "z: |\n  block\n  text\n",
        "zz: >-\n  folded\n",
        "---\n",
        "...\n",
        "%YAML 1.2\n---\n",
        "<<: *i\n",
        "- item\n",
        "  - nested\n",
        "\t\ttab: x\n",
        "key: 'unterminated\n",
        "key: \"\\uD800\"\n",
        "emoji😀: 中\n",
        "&anchor_only\n",
        "*alias_only\n",
        "[",
        "{",
        "}",
        "]",
        ": :\n",
    ];
    (0..rng.range(1, 10)).map(|_| *rng.pick(PIECES)).collect()
}

#[test]
fn yaml_soup_never_panics() {
    fuzz(0x1_0007, cases(4000), yaml_soup, import_everything);
}

// ── Deep and huge ────────────────────────────────────────────────────────────

/// Nesting far past any sane file. The parsers' recursion limits must turn
/// these into errors; a stack overflow would abort the app.
#[test]
fn deep_nesting_is_an_error_not_a_stack_overflow() {
    // Far past every parser's recursion limit; a long run goes to 10k (slow:
    // see `deep_nesting_is_rejected_in_linear_time`).
    let depth = size(1_000, 10_000);
    let shapes: Vec<(&str, String)> = vec![
        (
            "JSON arrays",
            format!("{}{}", "[".repeat(depth), "]".repeat(depth)),
        ),
        (
            "JSON objects",
            format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth)),
        ),
        (
            "Postman folders",
            format!(
                "{{\"info\":{{\"name\":\"n\",\"_postman_id\":\"x\"}},\"item\":{}{}}}",
                "[{\"name\":\"f\",\"item\":".repeat(depth),
                "[]}]".repeat(depth)
            ),
        ),
        (
            "OpenAPI schema",
            format!(
                "{{\"openapi\":\"3.0.0\",\"info\":{{}},\"paths\":{{\"/a\":{{\"post\":{{\"requestBody\":{{\"content\":{{\"application/json\":{{\"schema\":{}{}}}}}}}}}}}}}}}",
                "{\"type\":\"array\",\"items\":".repeat(depth),
                "{}".to_owned() + &"}".repeat(depth)
            ),
        ),
        (
            "YAML flow sequences",
            format!(
                "openapi: 3.0.0\nx: {}{}",
                "[".repeat(depth),
                "]".repeat(depth)
            ),
        ),
        (
            "YAML flow mappings",
            format!(
                "openapi: 3.0.0\nx: {}1{}",
                "{a: ".repeat(depth),
                "}".repeat(depth)
            ),
        ),
        (
            "YAML block sequences",
            format!("openapi: 3.0.0\nx:\n  {}x\n", "- ".repeat(depth)),
        ),
        (
            "YAML self-referencing anchor",
            "openapi: 3.0.0\ninfo: {}\npaths: &p {a: *p}\n".to_owned(),
        ),
        (
            "OpenCollection folders",
            format!(
                "{{\"opencollection\":\"1.0.0\",\"info\":{{\"name\":\"n\"}},\"items\":{}{}}}",
                "[{\"info\":{\"name\":\"f\",\"type\":\"folder\"},\"items\":".repeat(depth),
                "[]}]".repeat(depth)
            ),
        ),
        (
            "Insomnia folder cycle",
            "{\"_type\":\"export\",\"resources\":[{\"_id\":\"w\",\"_type\":\"workspace\",\"name\":\"w\"},{\"_id\":\"f\",\"_type\":\"request_group\",\"parentId\":\"f\",\"name\":\"f\"},{\"_id\":\"r\",\"_type\":\"request\",\"parentId\":\"f\",\"name\":\"r\",\"url\":\"https://x.io\"}]}".to_owned(),
        ),
    ];
    for (label, text) in shapes {
        let start = Instant::now();
        import_everything(&text);
        eprintln!("{label}: {:?}", start.elapsed());
    }
}

/// OpenAPI schemas nested as deep as the JSON parser allows: example
/// building recurses per level and re-parses at each array level.
#[test]
fn schemas_at_the_parser_depth_limit_import() {
    for depth in [60, 126] {
        let levels = depth / 2;
        let text = format!(
            "{{\"openapi\":\"3.0.0\",\"info\":{{}},\"paths\":{{\"/a\":{{\"post\":{{\"requestBody\":{{\"content\":{{\"application/json\":{{\"schema\":{}{}}}}}}}}}}}}}}}",
            "{\"type\":\"array\",\"items\":".repeat(levels),
            "{\"type\":\"string\"}".to_owned() + &"}".repeat(levels)
        );
        let _ = swagger::import(&text);
    }
}

/// A WSDL whose schema types refer to the next type in a long chain, ending
/// in a recursive one. Building the SOAP envelope must stop at its depth cap.
#[test]
fn deep_wsdl_schema_chains_terminate() {
    let depth = size(200, 2_000);
    let mut types = String::new();
    for i in 0..depth {
        let next = if i + 1 == depth {
            "tns:T0".to_owned()
        } else {
            format!("tns:T{}", i + 1)
        };
        types.push_str(&format!(
            "<xsd:complexType name=\"T{i}\"><xsd:sequence><xsd:element name=\"n{i}\" type=\"{next}\"/></xsd:sequence></xsd:complexType>"
        ));
    }
    let xml = format!(
        r#"<?xml version="1.0"?>
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/"
             xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/"
             xmlns:xsd="http://www.w3.org/2001/XMLSchema"
             xmlns:tns="urn:deep" targetNamespace="urn:deep" name="Deep">
  <types><xsd:schema targetNamespace="urn:deep">
    <xsd:element name="Go" type="tns:T0"/>
    {types}
  </xsd:schema></types>
  <message name="GoRequest"><part name="parameters" element="tns:Go"/></message>
  <portType name="DeepPort"><operation name="Go"><input message="tns:GoRequest"/></operation></portType>
  <binding name="DeepBinding" type="tns:DeepPort">
    <soap:binding transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="Go"><soap:operation soapAction="urn:go"/></operation>
  </binding>
  <service name="DeepService"><port name="P" binding="tns:DeepBinding">
    <soap:address location="http://example.com/deep"/>
  </port></service>
</definitions>"#
    );
    let outcome = import_collection(&xml).expect("a deeply chained WSDL imports");
    let body = &outcome.collections[0].all_requests()[0].body;
    assert!(body.contains("<Go xmlns=\"urn:deep\">"));
    assert!(body.contains("<n0>"));
    assert!(body.ends_with("</soap:Envelope>\n"));
}

#[test]
fn huge_collections_import_in_reasonable_time() {
    let n = size(5_000, 100_000);
    let items: Vec<Value> = (0..n)
        .map(|i| {
            json!({"name": format!("r{i}"), "request": {"method": "POST", "url": {"raw": format!("https://x.io/{i}?a=1"), "query": [{"key": "a", "value": "1"}]}, "header": [{"key": "A", "value": "b"}], "body": {"mode": "raw", "raw": "{\"a\":1}"}}})
        })
        .collect();
    let postman_text =
        json!({"info": {"name": "big", "_postman_id": "x"}, "item": items}).to_string();
    let mut paths = Map::new();
    for i in 0..n {
        paths.insert(
            format!("/p{i}"),
            json!({"get": {"parameters": [{"name": "q", "in": "query", "required": true, "example": i}]}}),
        );
    }
    let openapi_text =
        json!({"openapi": "3.0.0", "info": {"title": "big"}, "paths": paths}).to_string();
    let har_entries: Vec<Value> = (0..n)
        .map(|i| json!({"request": {"method": "GET", "url": format!("https://x.io/{i}")}}))
        .collect();
    let har_text = json!({"log": {"version": "1.2", "entries": har_entries}}).to_string();
    let insomnia_resources: Vec<Value> = std::iter::once(json!({
        "_id": "wrk", "_type": "workspace", "name": "big"
    }))
    .chain((0..n).map(|i| {
        json!({
            "_id": format!("r{i}"),
            "_type": "request",
            "parentId": "wrk",
            "name": format!("r{i}"),
            "method": "GET",
            "url": format!("https://x.io/{i}"),
        })
    }))
    .collect();
    let insomnia_text = json!({"_type": "export", "resources": insomnia_resources}).to_string();
    let opencollection_items: Vec<Value> = (0..n)
        .map(|i| {
            json!({
                "info": {"name": format!("r{i}"), "type": "http"},
                "http": {"method": "GET", "url": format!("https://x.io/{i}")},
            })
        })
        .collect();
    let opencollection_text = json!({
        "opencollection": "1.0.0",
        "info": {"name": "big"},
        "items": opencollection_items,
    })
    .to_string();
    let array_text = format!("[{}]", vec!["1"; n * 20].join(","));
    for (label, text, requests) in [
        ("Postman", &postman_text, Some(n)),
        ("OpenAPI", &openapi_text, Some(n)),
        ("HAR", &har_text, Some(n)),
        ("Insomnia", &insomnia_text, Some(n)),
        ("OpenCollection", &opencollection_text, Some(n)),
        ("a huge array", &array_text, None),
    ] {
        let start = Instant::now();
        let imported = import_collection(text);
        let elapsed = start.elapsed();
        eprintln!("{label}: {} bytes in {elapsed:?}", text.len());
        let count = imported.ok().map(|outcome| {
            outcome
                .collections
                .iter()
                .map(|c| c.all_requests().len())
                .sum::<usize>()
        });
        assert_eq!(count, requests, "{label}: every request, or an error");
        // One debug-build reading on a loaded machine says little about the
        // budget; long runs and release builds hold it.
        if long_run() || !cfg!(debug_assertions) {
            assert!(
                elapsed < Duration::from_secs(if n > 10_000 { 60 } else { 5 }),
                "{label}: {elapsed:?}"
            );
        }
    }
}

/// A YAML alias expands to a full copy of its anchor every time it is used,
/// and `serde_yaml` only caps the *number* of alias jumps (100 per event), not
/// their size. An anchor of `n` items aliased `n` times becomes `n * n`
/// values from roughly `5n` bytes of text.
fn alias_bomb(n: usize) -> String {
    format!(
        "openapi: 3.0.0\ninfo: {{title: t}}\npaths: {{}}\na: &a [{}]\nb: [{}]\n",
        vec!["x"; n].join(","),
        vec!["*a"; n].join(",")
    )
}

#[test]
fn yaml_aliases_do_not_expand_quadratically() {
    // Each of these expands past the value budget, so it is refused, not
    // built: the work stays proportional to the text.
    for n in [250, 500, 1000] {
        let err = swagger::import(&alias_bomb(n)).unwrap_err();
        assert!(err.contains("too many values"), "{n}: {err}");
    }

    // 4x the text: linear would be ~4x, the expansion ~16x.
    assert_linear("alias bomb", 250, alias_bomb, None, |text| {
        let _ = swagger::import(text);
    });
}

// ── Sniffing ─────────────────────────────────────────────────────────────────

#[test]
fn sniffing_any_prefix_never_panics() {
    let mut texts: Vec<String> = FIXTURES
        .iter()
        .chain(TEXT_FIXTURES)
        .map(|name| fixture(name))
        .collect();
    texts.push(native_export_all(
        &[rustman_testkit::sample_collection()],
        ExportOptions::default(),
    ));
    let registry = FormatRegistry::standard();
    for text in &texts {
        for (i, _) in text.char_indices() {
            let prefix = &text[..i];
            // Sniffing reads the first 4 KB, so longer prefixes add nothing.
            if i <= 4200 {
                let _ = registry.ranked(prefix);
            }
            if i % size(4999, 97) == 0 {
                import_everything(prefix);
            }
        }
        // Byte cuts in the middle of a character, as a truncated download
        // would make them.
        for cut in (0..text.len()).step_by(size(499, 7)) {
            import_everything(&String::from_utf8_lossy(&text.as_bytes()[..cut]));
        }
    }
}

#[test]
fn the_sniff_window_can_end_inside_a_character() {
    let registry = FormatRegistry::standard();
    for wide in ["é", "€", "😀", "\u{301}"] {
        for pad in 4090..4100 {
            let text = format!(
                "{{\"info\": {{\"_postman_id\": \"x\", \"name\": \"{}{}\"}}, \"item\": []}}",
                "a".repeat(pad - 30),
                wide.repeat(8)
            );
            let ranked = registry.ranked(&text);
            assert_eq!(ranked[0].0.name(), "Postman collection");
            assert!(import_collection(&text).is_ok());
        }
    }
}

// ── Export → import round trips ──────────────────────────────────────────────

/// Round trips compare every field, credentials included.
const WITH_SECRETS: ExportOptions = ExportOptions {
    include_secrets: true,
};

fn plain(rng: &mut Rng) -> String {
    match rng.below(3) {
        0 => rng.text(12),
        1 => rng.text_from(
            &['a', 'B', '-', '_', ' ', '&', '=', '%', '+', '?', '#', 'é'],
            10,
        ),
        _ => (*rng.pick(&["", "x", "{{var}}", "a b", "100%", "x+y"])).to_owned(),
    }
}

fn row(rng: &mut Rng, i: usize) -> KeyValue {
    KeyValue {
        id: format!("row-{i}"),
        key: plain(rng),
        value: plain(rng),
        enabled: rng.chance(80),
    }
}

fn random_request(rng: &mut Rng, i: usize) -> SavedRequest {
    let mut req = rustman_testkit::blank_request(&format!("req-{i}"), &plain(rng));
    req.method = rng.pick(HttpMethod::all()).clone();
    req.url = format!(
        "https://x.io/{}",
        rng.text_from(&['a', '/', '{', '}', 'é', '%', '-'], 10)
    );
    req.params = (0..rng.below(4)).map(|j| row(rng, j)).collect();
    req.headers = (0..rng.below(4)).map(|j| row(rng, j)).collect();
    req.body_type = rng
        .pick(&[
            BodyType::None,
            BodyType::Json,
            BodyType::Text,
            BodyType::FormData,
            BodyType::GraphQL,
        ])
        .clone();
    req.body = plain(rng);
    (*rng.pick(&["", "{\"a\": 1}", "{oops"])).clone_into(&mut req.graphql_variables);
    req.form_data_fields = (0..rng.below(4))
        .map(|j| {
            let file = rng.chance(30);
            FormField {
                id: format!("f-{j}"),
                key: plain(rng),
                value: if file { String::new() } else { plain(rng) },
                field_type: if file {
                    FormFieldType::File
                } else {
                    FormFieldType::Text
                },
                enabled: rng.chance(80),
                file_name: file.then(|| plain(rng)).filter(|n| !n.is_empty()),
                file_data: None,
                mime_type: rng.chance(30).then(|| "image/png".to_owned()),
            }
        })
        .collect();
    req.auth_type = rng
        .pick(&[
            AuthType::None,
            AuthType::Basic,
            AuthType::Bearer,
            AuthType::ApiKey,
            AuthType::JwtUser,
        ])
        .clone();
    req.bearer_token = plain(rng);
    req.basic_user = plain(rng);
    req.basic_pass = plain(rng);
    req.api_key_name = plain(rng);
    req.api_key_value = plain(rng);
    req.api_key_location = if rng.chance(50) {
        ApiKeyLocation::Header
    } else {
        ApiKeyLocation::Query
    };
    req.jwt_secret = plain(rng);
    req.jwt_subject = plain(rng);
    req
}

fn random_collection(rng: &mut Rng) -> ImportedCollection {
    let collection = Collection {
        description: String::new(),
        id: "col".into(),
        name: plain(rng),
        created_at: 1,
        source: None,
        variables: Vec::new(),
        settings: None,
        tags: Vec::new(),
    };
    let requests = (0..rng.below(4)).map(|i| random_request(rng, i)).collect();
    let groups = (0..rng.below(3))
        .map(|g| ImportedGroup {
            description: String::new(),
            id: format!("g-{g}"),
            parent_id: "col".into(),
            parent_is_collection: true,
            name: plain(rng),
            sort_order: 0,
            requests: (0..rng.below(3))
                .map(|i| random_request(rng, 10 + i))
                .collect(),
            groups: Vec::new(),
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        })
        .collect();
    ImportedCollection {
        collection,
        requests,
        groups,
    }
}

#[test]
fn native_export_imports_back_identically() {
    let mut rng = Rng::new(0x1_0010);
    for _ in 0..cases(500) {
        let collections: Vec<ImportedCollection> = (0..rng.range(1, 3))
            .map(|_| random_collection(&mut rng))
            .collect();
        let text = native_export_all(&collections, WITH_SECRETS);
        let back = native_import(&text).expect("a native export imports");
        assert_eq!(native_export_all(&back, WITH_SECRETS), text);
    }
}

#[test]
fn an_empty_native_export_imports_back() {
    let text = native_export_all(&[], ExportOptions::default());
    assert_eq!(native_import(&text).map(|c| c.len()), Ok(0));
}

/// What a request sends, as a comparable value.
fn sent(req: &SavedRequest) -> String {
    let resolved = req.resolve(None);
    format!(
        "{} {}\nheaders: {:?}\nauth: {:?}\nbody: {:?}",
        resolved.method,
        resolved.full_url(),
        resolved.headers,
        resolved.auth,
        resolved.body
    )
}

fn all_requests(collection: &ImportedCollection) -> Vec<&SavedRequest> {
    let mut out: Vec<&SavedRequest> = collection
        .groups
        .iter()
        .flat_map(|g| g.requests.iter())
        .collect();
    out.extend(&collection.requests);
    out
}

#[test]
fn postman_export_imports_back_as_the_same_requests() {
    let mut rng = Rng::new(0x1_0011);
    for _ in 0..cases(800) {
        let collection = random_collection(&mut rng);
        let text = postman::export(&collection, WITH_SECRETS);
        let back = postman::import(&text).expect("a Postman export imports");
        let back = &back.collections[0];
        let before: Vec<String> = all_requests(&collection).into_iter().map(sent).collect();
        let after: Vec<String> = all_requests(back).into_iter().map(sent).collect();
        assert_eq!(before.len(), after.len(), "{text}");
        for (b, a) in before.iter().zip(&after) {
            assert_eq!(b, a, "\n{text}");
        }
    }
}

/// Each flow-collection level costs the YAML scanner work on every later
/// token, so deep `{"a":` nesting would take quadratic time there. The
/// OpenAPI importer, which the registry tries for every file whatever it
/// sniffs as, refuses JSON nested past `serde_json`'s limit of 128 as JSON
/// rather than retrying it as YAML.
#[test]
fn deep_nesting_is_rejected_in_linear_time() {
    let nested = |depth: usize| format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
    let err = swagger::import(&nested(5_000)).unwrap_err();
    assert!(
        err.contains("Not valid JSON") && err.contains("recursion limit"),
        "{err}"
    );
    assert!(import_collection(&nested(5_000)).is_err());

    assert_linear("nesting depth", 8_000, nested, None, |text| {
        let _ = import_collection(text);
    });
}

/// Every credential of every request in `collection` set to `value`: the
/// auth fields, the cookie rows and an `authorization` header row.
fn set_credentials(collection: &mut ImportedCollection, value: &str) {
    fn set(request: &mut SavedRequest, value: &str) {
        for field in [
            &mut request.bearer_token,
            &mut request.basic_pass,
            &mut request.api_key_value,
            &mut request.jwt_secret,
            &mut request.cookie_string,
            &mut request.wsse_password,
            &mut request.oauth2_client_secret,
            &mut request.oauth2_password,
            &mut request.oauth2_access_token,
            &mut request.oauth2_refresh_token,
            &mut request.aws_secret_access_key,
            &mut request.aws_session_token,
            &mut request.digest_password,
            &mut request.ntlm_password,
        ] {
            value.clone_into(field);
        }
        for row in &mut request.cookies {
            value.clone_into(&mut row.value);
        }
        request.headers.push(KeyValue {
            id: "credential".into(),
            key: "authorization".into(),
            value: value.to_owned(),
            enabled: true,
        });
    }
    fn walk(group: &mut ImportedGroup, value: &str) {
        group.requests.iter_mut().for_each(|r| set(r, value));
        group.groups.iter_mut().for_each(|g| walk(g, value));
    }
    collection.requests.iter_mut().for_each(|r| set(r, value));
    collection.groups.iter_mut().for_each(|g| walk(g, value));
}

#[test]
fn exports_leave_credentials_out_unless_asked() {
    type Export = fn(&ImportedCollection, ExportOptions) -> String;
    let exports: [(&str, Export); 4] = [
        ("native", native_export),
        ("Postman", postman::export),
        ("HAR", export_har),
        ("OpenCollection", export_opencollection),
    ];
    for (format, export) in exports {
        let mut secret = rustman_testkit::sample_collection();
        set_credentials(&mut secret, "s3cr3t-marker");
        let shared = export(&secret, ExportOptions::default());
        assert!(!shared.contains("s3cr3t-marker"), "{format}: {shared}");
        assert!(
            shared.contains("authorization"),
            "{format}: header names stay"
        );
        assert!(
            export(&secret, WITH_SECRETS).contains("s3cr3t-marker"),
            "{format}"
        );

        let mut reference = rustman_testkit::sample_collection();
        set_credentials(&mut reference, "{{vault_token}}");
        assert_eq!(
            export(&reference, ExportOptions::default()),
            export(&reference, WITH_SECRETS),
            "{format}: a reference is not a secret"
        );
    }
}

#[test]
fn openapi_export_never_writes_credentials() {
    let mut secret = rustman_testkit::sample_collection();
    set_credentials(&mut secret, "s3cr3t-marker");
    for options in [ExportOptions::default(), WITH_SECRETS] {
        let text = export_openapi(&secret, options);
        assert!(!text.contains("s3cr3t-marker"), "{text}");
        assert!(swagger::import(&text).is_ok(), "{text}");
    }
}

#[test]
fn har_export_imports_back_with_every_request() {
    let mut rng = Rng::new(0x1_0013);
    for _ in 0..cases(400) {
        let collection = random_collection(&mut rng);
        let text = export_har(&collection, WITH_SECRETS);
        let back = har::import(&text).expect("a HAR export imports");
        let back = &back.collections[0];
        let before = collection.all_requests();
        let after = back.all_requests();
        assert_eq!(before.len(), after.len(), "{text}");
        for (b, a) in before.iter().zip(&after) {
            assert_eq!(b.method, a.method, "{text}");
        }
    }
}

#[test]
fn opencollection_export_imports_back_with_every_request() {
    let mut rng = Rng::new(0x1_0014);
    for _ in 0..cases(400) {
        let collection = random_collection(&mut rng);
        let text = export_opencollection(&collection, WITH_SECRETS);
        let outcome = opencollection::import(&text).expect("an OpenCollection export imports");
        let back = &outcome.collections[0];
        let before = collection.all_requests();
        let after = back.all_requests();
        assert_eq!(before.len(), after.len(), "{text}");
        for (b, a) in before.iter().zip(&after) {
            assert_eq!(b.method, a.method, "{text}");
            assert_eq!(b.name.trim(), a.name.trim(), "{text}");
        }
    }
}

#[test]
fn openapi_export_imports_as_an_openapi_document() {
    let mut rng = Rng::new(0x1_0015);
    for _ in 0..cases(400) {
        let collection = random_collection(&mut rng);
        let text = export_openapi(&collection, WITH_SECRETS);
        let value: Value = serde_json::from_str(&text).expect("an OpenAPI export is JSON");
        assert_eq!(value["openapi"], "3.0.3");
        let outcome = swagger::import(&text).expect("an OpenAPI export imports");
        assert_eq!(outcome.collections.len(), 1);
    }
}

#[test]
fn a_shared_native_export_imports_as_the_collection_without_its_secrets() {
    let mut rng = Rng::new(0x1_0012);
    for _ in 0..cases(300) {
        let collection = random_collection(&mut rng);
        let shared = native_import(&native_export_all(
            std::slice::from_ref(&collection),
            ExportOptions::default(),
        ))
        .expect("a native export imports");
        let mut expected = collection;
        strip_collection_secrets(&mut expected);
        assert_eq!(
            native_export_all(&shared, WITH_SECRETS),
            native_export_all(&[expected], WITH_SECRETS)
        );
    }
}

// ── Bruno fuzz & scaling ─────────────────────────────────────────────────────

fn bru_soup(rng: &mut Rng) -> String {
    const PIECES: &[&str] = &[
        "meta {\n  name: Test\n  type: http\n  seq: 1\n}\n",
        "get {\n  url: {{base}}/a/:id?q=1\n  body: none\n  auth: inherit\n}\n",
        "post {\n  url: https://x.io\n  body: json\n  auth: bearer\n}\n",
        "auth:bearer {\n  token: {{tok}}\n}\n",
        "headers {\n  Accept: */*\n  ~X-Off: 1\n}\n",
        "params:query {\n  a: 1\n  ~b: 2\n}\n",
        "body:json {\n  {\"a\": {\"b\": [1, 2]}}\n}\n",
        "body:multipart-form {\n  f: @file(a/b.png) @contentType(image/png)\n  t: '''\n    hello\n  '''\n}\n",
        "vars {\n  @number\n  x: 42\n  empty: \n}\n",
        "vars:secret [\n  sec1\n  sec2\n]\n",
        "tests {\n  expect(res.status).to.equal(200);\n}\n",
        "}\n",
        "]\n",
        "'''\n",
        "\r\n",
        "\u{feff}",
        "key: : :\n",
    ];
    (0..rng.range(1, 12)).map(|_| *rng.pick(PIECES)).collect()
}

fn bruno_json_item(rng: &mut Rng, depth: usize) -> Value {
    if depth > 0 && rng.chance(30) {
        return object(
            vec![
                ("type", w(json!("folder"), rng)),
                ("name", text(rng)),
                ("seq", number(rng)),
                ("items", list(rng, 3, |rng| bruno_json_item(rng, depth - 1))),
            ],
            rng,
        );
    }
    let req = object(
        vec![
            ("method", text(rng)),
            ("url", text(rng)),
            ("headers", key_values(rng)),
            ("params", key_values(rng)),
            ("auth", object(vec![("mode", text(rng))], rng)),
            (
                "body",
                object(vec![("mode", text(rng)), ("json", text(rng))], rng),
            ),
        ],
        rng,
    );
    object(
        vec![
            ("type", w(json!("http"), rng)),
            ("name", text(rng)),
            ("seq", number(rng)),
            ("request", req),
        ],
        rng,
    )
}

#[test]
fn bru_soup_never_panics() {
    fuzz(0x1_0020, cases(3000), bru_soup, import_everything);
}

#[test]
fn bruno_json_shaped_values_never_panic() {
    fuzz(
        0x1_0021,
        cases(1500),
        |rng| {
            let val = object(
                vec![
                    ("name", text(rng)),
                    ("version", json!("1")),
                    ("brunoConfig", object(vec![("name", text(rng))], rng)),
                    ("items", list(rng, 4, |rng| bruno_json_item(rng, 3))),
                    (
                        "environments",
                        list(rng, 2, |rng| object(vec![("name", text(rng))], rng)),
                    ),
                ],
                rng,
            );
            as_text(rng, &val)
        },
        import_everything,
    );
}

#[test]
fn bruno_files_tree_never_panics() {
    let mut rng = Rng::new(0x1_0022);
    for _ in 0..cases(1000) {
        let is_oc = rng.chance(50);
        let mut files = Vec::new();
        if is_oc {
            files.push(BrunoFile {
                relative_path: "opencollection.yml".to_owned(),
                content: if rng.chance(80) {
                    "opencollection: 1.0.0\ninfo:\n  name: FuzzOC\n".to_owned()
                } else {
                    yaml_soup(&mut rng)
                },
            });
            for i in 0..rng.below(5) {
                let path = format!("dir{}/req{i}.yml", rng.below(3));
                files.push(BrunoFile {
                    relative_path: path,
                    content: yaml_soup(&mut rng),
                });
            }
        } else {
            files.push(BrunoFile {
                relative_path: "bruno.json".to_owned(),
                content: if rng.chance(80) {
                    r#"{"version":"1","name":"FuzzClassic"}"#.to_owned()
                } else {
                    rng.text(40)
                },
            });
            for i in 0..rng.below(5) {
                let path = format!("dir{}/req{i}.bru", rng.below(3));
                files.push(BrunoFile {
                    relative_path: path,
                    content: bru_soup(&mut rng),
                });
            }
        }
        let _ = import_bruno_files(&files);
    }
}

#[test]
fn bruno_deep_nesting_never_overflows() {
    let depth = size(200, 1_000);
    let deep_json = format!(
        "{{\"name\":\"deep\",\"version\":\"1\",\"items\":{}{}}}",
        "[{\"type\":\"folder\",\"name\":\"f\",\"items\":".repeat(depth),
        "[]}]".repeat(depth)
    );
    let _ = bruno::import(&deep_json);

    let deep_path = format!("{}/req.bru", vec!["a"; depth].join("/"));
    let files = vec![
        BrunoFile {
            relative_path: "bruno.json".to_owned(),
            content: r#"{"version":"1","name":"Deep"}"#.to_owned(),
        },
        BrunoFile {
            relative_path: deep_path,
            content: "meta {\n  name: R\n}\nget {\n  url: https://x.io\n}\n".to_owned(),
        },
    ];
    assert!(import_bruno_files(&files).is_ok());
}

#[test]
fn bruno_bru_parser_scales_linearly() {
    let make_bru = |n: usize| {
        let mut s = String::from(
            "meta {\n  name: Big\n}\npost {\n  url: https://x.io\n  body: json\n}\nheaders {\n",
        );
        for i in 0..n {
            s.push_str(&format!("  X-H-{i}: val-{i}\n"));
        }
        s.push_str("}\nbody:json {\n  {\n");
        for i in 0..n {
            s.push_str(&format!("    \"k{i}\": {i},\n"));
        }
        s.push_str("    \"end\": true\n  }\n}\n");
        s
    };
    assert_linear("bruno .bru", 2_000, make_bru, None, |text| {
        let outcome = bruno::import(text).expect("valid .bru imports");
        assert_eq!(outcome.collections[0].requests.len(), 1);
    });
}
