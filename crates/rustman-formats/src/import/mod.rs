//! Collection files in, collection files out: Postman, Bruno,
//! OpenAPI/Swagger, `OpenCollection`, HAR, WSDL, Insomnia, HTTPie exports and
//! Rustman's own format, plus pasted HTTPie commands.

pub mod bruno;
mod common;
pub mod har;
pub mod httpie;
pub mod httpie_export;
pub mod insomnia;
pub mod opencollection;
pub mod postman;
mod registry;
pub mod swagger;
pub mod wsdl;
mod yaml;

pub use bruno::{
    BrunoFile, bruno_dir_format, find_bruno_projects, import_bruno_dir, import_bruno_files,
    is_bruno_project,
};
pub use registry::{Confidence, FormatRegistry, Importer};

use std::borrow::Cow;
use std::collections::BTreeMap;

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::{ImportedCollection, ImportedGroup};
use rustman_core::secrets::{
    strip_collection_local_source, strip_collection_secrets, strip_secret_variables,
};
use serde::{Deserialize, Serialize};

/// The collections an import produced, the environments holding the
/// variables they use, and what it couldn't carry over, phrased for the
/// user.
#[derive(Debug, Clone, Default)]
pub struct ImportOutcome {
    pub collections: Vec<ImportedCollection>,
    /// New and inactive, e.g. an `OpenCollection` or Insomnia export's
    /// environments.
    pub environments: Vec<AppEnvironment>,
    pub warnings: Vec<String>,
    /// The OpenAPI `operationId` each request was made from, by request id.
    pub operation_ids: BTreeMap<String, String>,
}

impl ImportOutcome {
    /// Logs every warning, past the few a summary has room for.
    pub fn log_warnings(&self) {
        for warning in &self.warnings {
            log::warn!("import: {warning}");
        }
    }
}

impl From<Vec<ImportedCollection>> for ImportOutcome {
    fn from(collections: Vec<ImportedCollection>) -> Self {
        Self {
            collections,
            ..Self::default()
        }
    }
}

/// What an export writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Whether credentials go in the file. Off by default, so a file made to
    /// be shared holds none: each bearer token, Basic password, API key
    /// value, JWT secret, Cookie auth string, OAuth 2.0 client secret,
    /// password and cached tokens, AWS secret access key and session token,
    /// WSSE, Digest and NTLM passwords and cookie row value is written empty, as is the value
    /// of every credential header row
    /// ([`is_credential_name`](rustman_core::secrets::is_credential_name))
    /// and of every source header naming no `{{variable}}`, and a URL's
    /// `user:password@` loses its password.
    /// `"basic_pass": "hunter2"` goes out as `""`, while a value that is only
    /// placeholders, like `"bearer_token": "{{token}}"`, is kept: it names
    /// where the secret is, not the secret. Params are never touched, so a
    /// key typed into one stays in the file.
    pub include_secrets: bool,
}

impl ExportOptions {
    /// `collection` as an export with these options writes it. Secret
    /// variables are always blanked, even when `include_secrets` is on, and
    /// the source's local folder path is always left out.
    pub(crate) fn apply(self, collection: &ImportedCollection) -> Cow<'_, ImportedCollection> {
        let mut out = collection.clone();
        if self.include_secrets {
            strip_secret_variables(&mut out);
        } else {
            strip_collection_secrets(&mut out);
        }
        strip_collection_local_source(&mut out);
        Cow::Owned(out)
    }
}

#[derive(Deserialize)]
struct NativeCollectionFile {
    collection: Collection,
    #[serde(default)]
    requests: Vec<SavedRequest>,
    /// Absent in files written before collections had folders.
    #[serde(default)]
    groups: Vec<ImportedGroup>,
}

#[derive(Serialize)]
struct NativeCollectionRef<'a> {
    collection: &'a Collection,
    requests: &'a [SavedRequest],
    groups: &'a [ImportedGroup],
}

impl<'a> From<&'a ImportedCollection> for NativeCollectionRef<'a> {
    fn from(ic: &'a ImportedCollection) -> Self {
        Self {
            collection: &ic.collection,
            requests: &ic.requests,
            groups: &ic.groups,
        }
    }
}

/// One collection in Rustman's native format.
pub fn native_export(collection: &ImportedCollection, options: ExportOptions) -> String {
    let collection = options.apply(collection);
    serde_json::to_string_pretty(&NativeCollectionRef::from(&*collection))
        .expect("plain data always serializes")
}

/// Every collection as one JSON array, which [`native_import`] reads back.
pub fn native_export_all(collections: &[ImportedCollection], options: ExportOptions) -> String {
    let collections: Vec<_> = collections.iter().map(|c| options.apply(c)).collect();
    let files: Vec<NativeCollectionRef<'_>> = collections.iter().map(|c| (&**c).into()).collect();
    serde_json::to_string_pretty(&files).expect("plain data always serializes")
}

/// A native collection file: one collection, or an array of them.
pub fn native_import(json: &str) -> Result<Vec<ImportedCollection>, String> {
    let convert = |file: NativeCollectionFile| ImportedCollection {
        collection: file.collection,
        requests: file.requests,
        groups: file.groups,
    };
    let files = if json.trim_start().starts_with('[') {
        serde_json::from_str::<Vec<NativeCollectionFile>>(json)
    } else {
        serde_json::from_str::<NativeCollectionFile>(json).map(|file| vec![file])
    };
    files
        .map(|files| files.into_iter().map(convert).collect())
        .map_err(|e| format!("Not a Rustman collection: {e}"))
}

/// A collection file in any supported format: see [`FormatRegistry::import`].
pub fn import_collection(text: &str) -> Result<ImportOutcome, String> {
    FormatRegistry::standard().import(text)
}

/// [`import_collection`] without its warnings, which are logged instead.
pub fn import_collection_file(text: &str) -> Result<Vec<ImportedCollection>, String> {
    let outcome = import_collection(text)?;
    outcome.log_warnings();
    Ok(outcome.collections)
}

/// The kind of command a paste holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PastedCommand {
    Curl,
    Httpie,
    Other,
}

/// What a pasted or dropped text is, judged from its first few KB so it
/// stays cheap on megabyte pastes.
pub fn classify_pasted_command(input: &str) -> PastedCommand {
    if crate::curl::looks_like_command(input) {
        PastedCommand::Curl
    } else if httpie::is_httpie_command(input) {
        PastedCommand::Httpie
    } else {
        PastedCommand::Other
    }
}

#[cfg(test)]
mod native_tests {
    use super::*;

    #[test]
    fn single_object_still_imports() {
        let json = r#"{"collection":{"id":"c1","name":"C","created_at":0}}"#;
        let back = native_import(json).expect("single-object form must import");
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].collection.id, "c1");
    }

    #[test]
    fn tags_round_trip_through_native_export_and_import() {
        use rustman_core::domain::group::Group;

        let mut collection = Collection::new("Tagged".into());
        collection.tags = vec!["collection".into()];
        let group = Group {
            description: String::new(),
            id: "g1".into(),
            parent_id: collection.id.clone(),
            parent_is_collection: true,
            name: "Folder".into(),
            sort_order: 0,
            variables: Vec::new(),
            auth: None,
            tags: vec!["folder".into()],
            scripts: Default::default(),
        };
        let mut request = SavedRequest::new_in(collection.id.clone(), "One".into());
        request.group_id = Some("g1".into());
        request.tags = vec!["request".into(), "fast".into()];
        let file = ImportedCollection::from_parts(collection, &[group], &[request]);
        let json = native_export(&file, ExportOptions::default());
        let back = native_import(&json).expect("native import");
        assert_eq!(back[0].collection.tags, ["collection"]);
        assert_eq!(back[0].groups[0].tags, ["folder"]);
        assert_eq!(back[0].groups[0].requests[0].tags, ["request", "fast"]);
    }

    #[test]
    fn exports_leave_out_the_local_folder_path() {
        let mut collection = Collection::new("Local".into());
        collection.source = Some(rustman_core::domain::collection::CollectionSource {
            url: String::new(),
            format: "Bruno collection".into(),
            fetched_at: 0,
            etag: None,
            last_modified: None,
            headers: Vec::new(),
            operations: Default::default(),
            local_folder: Some("/Users/someone/bruno/Shop".into()),
        });
        let file = ImportedCollection::from_parts(collection, &[], &[]);
        for include_secrets in [false, true] {
            let json = native_export(&file, ExportOptions { include_secrets });
            assert!(!json.contains("/Users/someone/bruno/Shop"), "{json}");
        }
    }

    #[test]
    fn native_export_never_writes_secret_variable_values() {
        use rustman_core::domain::environment::EnvVariable;
        use rustman_core::domain::group::Group;

        let mut collection = Collection::new("Secrets".into());
        collection.settings = Some(Box::new(
            rustman_core::domain::collection::CollectionSettings {
                response_vars: vec![EnvVariable {
                    secret: true,
                    ..EnvVariable::new("response_token".into(), "response-secret".into())
                }],
                ..Default::default()
            },
        ));
        collection.variables = vec![EnvVariable {
            secret: true,
            ..EnvVariable::new("token".into(), "collection-secret".into())
        }];
        let group = Group {
            description: String::new(),
            id: "g1".into(),
            parent_id: collection.id.clone(),
            parent_is_collection: true,
            name: "Folder".into(),
            sort_order: 0,
            variables: vec![EnvVariable {
                secret: true,
                ..EnvVariable::new("folder_token".into(), "folder-secret".into())
            }],
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        };
        let mut request = SavedRequest::new_in(collection.id.clone(), "One".into());
        request.group_id = Some("g1".into());
        request.request_vars = vec![EnvVariable {
            secret: true,
            ..EnvVariable::new("request_token".into(), "request-secret".into())
        }];
        let file = ImportedCollection::from_parts(collection, &[group], &[request]);

        for options in [
            ExportOptions {
                include_secrets: true,
            },
            ExportOptions::default(),
        ] {
            let json = native_export(&file, options);
            for secret in [
                "collection-secret",
                "folder-secret",
                "request-secret",
                "response-secret",
            ] {
                assert!(!json.contains(secret), "{secret} leaked: {json}");
            }
            assert!(json.contains("\"secret\": true"), "{json}");
        }
    }
}

#[cfg(test)]
mod collection_file_tests {
    use super::*;

    #[test]
    fn errors_come_from_the_format_the_file_resembles() {
        let broken_postman = r#"{"info": {"_postman_id": "x", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/"}, "item": 5}"#;
        let err = import_collection_file(broken_postman).unwrap_err();
        assert!(
            err.starts_with("This looks like a Postman collection"),
            "{err}"
        );

        let err = import_collection_file("hello").unwrap_err();
        assert!(err.starts_with("Not a Postman"), "{err}");
    }

    /// Windows Notepad and PowerShell 5 start UTF-8 files with a byte order
    /// mark.
    #[test]
    fn a_file_saved_with_a_byte_order_mark_imports() {
        let postman = r#"{"info": {"_postman_id": "x", "name": "P", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/"}, "item": []}"#;
        let native = r#"{"collection":{"id":"c1","name":"C","created_at":0}}"#;
        let openapi = "openapi: 3.0.0\ninfo: {title: O, version: '1'}\npaths: {/a: {get: {}}}\n";
        for text in [postman, native, openapi] {
            let with_bom = format!("\u{feff}{text}");
            let names = |text: &str| {
                import_collection(text).map(|o| {
                    o.collections
                        .into_iter()
                        .map(|c| c.collection.name)
                        .collect::<Vec<_>>()
                })
            };
            assert_eq!(names(&with_bom), names(text), "{text}");
        }
    }
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    #[test]
    fn pastes_are_classified_by_their_program() {
        assert_eq!(
            classify_pasted_command("$ curl https://x.io"),
            PastedCommand::Curl
        );
        assert_eq!(
            classify_pasted_command("HTTPS POST x.io a=1"),
            PastedCommand::Httpie
        );
        assert_eq!(classify_pasted_command("xh\tx.io"), PastedCommand::Httpie);
        assert_eq!(
            classify_pasted_command("https://x.io"),
            PastedCommand::Other
        );
        assert_eq!(classify_pasted_command("httpie"), PastedCommand::Other);
    }
}
