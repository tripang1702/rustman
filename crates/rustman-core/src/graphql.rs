//! GraphQL schema awareness: the fixed introspection query, a parser for the
//! response, and small helpers for the query builder and field completion.
//! Pure data — the app sends the request and renders the tree.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

/// The introspection query sent to discover a GraphQL endpoint's schema.
///
/// Deliberately sticks to fields present since the original June 2018 spec
/// (`specifiedByURL`, `isRepeatable` and `includeDeprecated` on input values
/// came later and break older servers).
pub const INTROSPECTION_QUERY: &str = r#"query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types {
      kind
      name
      description
      fields(includeDeprecated: false) {
        name
        description
        args {
          name
          description
          type { ...TypeRef }
          defaultValue
        }
        type { ...TypeRef }
      }
      inputFields {
        name
        description
        type { ...TypeRef }
        defaultValue
      }
      interfaces { ...TypeRef }
      enumValues(includeDeprecated: false) {
        name
        description
      }
      possibleTypes { ...TypeRef }
    }
  }
}

fragment TypeRef on __Type {
  kind
  name
  ofType {
    kind
    name
    ofType {
      kind
      name
      ofType {
        kind
        name
        ofType {
          kind
          name
          ofType {
            kind
            name
            ofType {
              kind
              name
              ofType {
                kind
                name
              }
            }
          }
        }
      }
    }
  }
}"#;

/// Which root operation a schema explorer section or builder edits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GraphQlOperation {
    #[default]
    Query,
    Mutation,
}

impl GraphQlOperation {
    pub const ALL: [Self; 2] = [Self::Query, Self::Mutation];

    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Mutation => "mutation",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Query => "Query",
            Self::Mutation => "Mutation",
        }
    }
}

/// The kind of a named GraphQL type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaTypeKind {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    InputObject,
}

impl SchemaTypeKind {
    fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "SCALAR" => Self::Scalar,
            "OBJECT" => Self::Object,
            "INTERFACE" => Self::Interface,
            "UNION" => Self::Union,
            "ENUM" => Self::Enum,
            "INPUT_OBJECT" => Self::InputObject,
            _ => return None,
        })
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Object => "object",
            Self::Interface => "interface",
            Self::Union => "union",
            Self::Enum => "enum",
            Self::InputObject => "input object",
        }
    }

    /// Whether values of this type have selectable fields (selection sets).
    pub const fn has_fields(self) -> bool {
        matches!(self, Self::Object | Self::Interface)
    }
}

/// A GraphQL type reference, including `NON_NULL` and `LIST` wrappers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRef {
    pub kind: TypeRefKind,
    /// The named type, absent for `NON_NULL` and `LIST` wrappers.
    pub name: Option<String>,
    /// The wrapped type of `NON_NULL` or `LIST`.
    pub of_type: Option<Box<TypeRef>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeRefKind {
    Named(SchemaTypeKind),
    NonNull,
    List,
}

impl TypeRef {
    /// The underlying named type, unwrapping lists and non-nulls.
    pub fn named_type(&self) -> Option<&str> {
        match self.kind {
            TypeRefKind::Named(_) => self.name.as_deref(),
            TypeRefKind::NonNull | TypeRefKind::List => {
                self.of_type.as_deref().and_then(TypeRef::named_type)
            }
        }
    }

    /// The named type's kind, unwrapping lists and non-nulls.
    pub fn named_kind(&self) -> Option<SchemaTypeKind> {
        match self.kind {
            TypeRefKind::Named(kind) => Some(kind),
            TypeRefKind::NonNull | TypeRefKind::List => {
                self.of_type.as_deref().and_then(TypeRef::named_kind)
            }
        }
    }
}

impl fmt::Display for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            TypeRefKind::Named(_) => f.write_str(self.name.as_deref().unwrap_or("?")),
            TypeRefKind::NonNull => {
                if let Some(inner) = &self.of_type {
                    write!(f, "{inner}!")?;
                }
                Ok(())
            }
            TypeRefKind::List => {
                f.write_str("[")?;
                if let Some(inner) = &self.of_type {
                    write!(f, "{inner}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// One argument of a field or one input field of an input object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaInputValue {
    pub name: String,
    pub description: Option<String>,
    pub type_ref: TypeRef,
    pub default_value: Option<String>,
}

/// One field of an object or interface type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaField {
    pub name: String,
    pub description: Option<String>,
    pub type_ref: TypeRef,
    pub args: Vec<SchemaInputValue>,
}

/// A named GraphQL type in a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaType {
    pub kind: SchemaTypeKind,
    pub name: String,
    pub description: Option<String>,
    pub fields: Vec<SchemaField>,
    pub input_fields: Vec<SchemaInputValue>,
    pub enum_values: Vec<String>,
    pub possible_types: Vec<String>,
}

impl SchemaType {
    /// The named fields of an object/interface, or input fields as values.
    pub fn field(&self, name: &str) -> Option<&SchemaField> {
        self.fields.iter().find(|field| field.name == name)
    }
}

/// The parsed introspection schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlSchema {
    pub query_type: String,
    pub mutation_type: Option<String>,
    pub subscription_type: Option<String>,
    pub types: Vec<SchemaType>,
}

impl GraphQlSchema {
    pub fn find_type(&self, name: &str) -> Option<&SchemaType> {
        self.types.iter().find(|ty| ty.name == name)
    }

    pub fn root_type_name(&self, operation: GraphQlOperation) -> Option<&str> {
        match operation {
            GraphQlOperation::Query => Some(self.query_type.as_str()),
            GraphQlOperation::Mutation => self.mutation_type.as_deref(),
        }
    }

    pub fn root_fields(&self, operation: GraphQlOperation) -> &[SchemaField] {
        let Some(name) = self.root_type_name(operation) else {
            return &[];
        };
        self.find_type(name).map_or(&[], |ty| ty.fields.as_slice())
    }

    pub fn query_fields(&self) -> &[SchemaField] {
        self.root_fields(GraphQlOperation::Query)
    }

    pub fn mutation_fields(&self) -> &[SchemaField] {
        self.root_fields(GraphQlOperation::Mutation)
    }

    /// The fields a selection set on `type_ref` may choose from.
    pub fn selectable_fields(&self, type_ref: &TypeRef) -> &[SchemaField] {
        let Some(name) = type_ref.named_type() else {
            return &[];
        };
        match self.find_type(name) {
            Some(ty) if ty.kind.has_fields() => &ty.fields,
            _ => &[],
        }
    }
}

/// Parse an introspection response. `status` is the HTTP status code: a
/// non-2xx response is an error even when its body happens to be JSON, while
/// GraphQL `errors` in the body take priority for the message.
pub fn parse_introspection_response(status: u16, body: &str) -> Result<GraphQlSchema, String> {
    let trimmed = body.trim();
    let value: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(error) => {
            return Err(if (200..300).contains(&status) {
                let message = if trimmed.is_empty() {
                    format!("empty response body: {error}")
                } else {
                    format!("response is not valid JSON: {error}")
                };
                format!("GraphQL introspection failed: {message}")
            } else {
                format!(
                    "GraphQL introspection failed (HTTP {status}): {}",
                    snippet(trimmed)
                )
            });
        }
    };

    let errors = graphql_errors(&value);
    if !errors.is_empty() {
        let joined = errors.join("; ");
        return Err(if (200..300).contains(&status) {
            format!("GraphQL errors: {joined}")
        } else {
            format!("GraphQL errors (HTTP {status}): {joined}")
        });
    }
    if !(200..300).contains(&status) {
        return Err(format!(
            "GraphQL introspection failed (HTTP {status}): {}",
            snippet(trimmed)
        ));
    }

    let response: IntrospectionResponse = serde_json::from_value(value)
        .map_err(|error| format!("GraphQL introspection response is malformed: {error}"))?;
    let Some(data) = response.data else {
        return Err("GraphQL introspection response has no data".to_owned());
    };
    let Some(schema) = data.schema else {
        return Err("GraphQL introspection response has no data.__schema".to_owned());
    };
    schema_from_raw(schema)
}

fn graphql_errors(value: &serde_json::Value) -> Vec<String> {
    let Some(errors) = value.get("errors") else {
        return Vec::new();
    };
    let Some(items) = errors.as_array() else {
        return vec!["errors is not an array".to_owned()];
    };
    items
        .iter()
        .map(|item| {
            item.get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .unwrap_or("unknown GraphQL error")
                .to_owned()
        })
        .collect()
}

fn snippet(body: &str) -> String {
    const LIMIT: usize = 180;
    let one_line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.is_empty() {
        return "empty response body".to_owned();
    }
    if one_line.chars().count() <= LIMIT {
        return one_line;
    }
    let cut: String = one_line.chars().take(LIMIT).collect();
    format!("{cut}…")
}

#[derive(Deserialize)]
struct IntrospectionResponse {
    #[serde(default)]
    data: Option<IntrospectionData>,
}

#[derive(Deserialize)]
struct IntrospectionData {
    #[serde(rename = "__schema")]
    schema: Option<RawSchema>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSchema {
    #[serde(default)]
    query_type: Option<RawNamed>,
    #[serde(default)]
    mutation_type: Option<RawNamed>,
    #[serde(default)]
    subscription_type: Option<RawNamed>,
    #[serde(default)]
    types: Option<Vec<RawType>>,
}

#[derive(Deserialize)]
struct RawNamed {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawType {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    fields: Option<Vec<RawField>>,
    #[serde(default)]
    input_fields: Option<Vec<RawInputValue>>,
    #[serde(default)]
    enum_values: Option<Vec<RawEnumValue>>,
    #[serde(default)]
    possible_types: Option<Vec<RawNamed>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawField {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    args: Option<Vec<RawInputValue>>,
    #[serde(default, rename = "type")]
    type_ref: Option<RawTypeRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInputValue {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, rename = "type")]
    type_ref: Option<RawTypeRef>,
    #[serde(default)]
    default_value: Option<String>,
}

#[derive(Deserialize)]
struct RawEnumValue {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTypeRef {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "ofType")]
    of_type: Option<Box<RawTypeRef>>,
}

fn schema_from_raw(schema: RawSchema) -> Result<GraphQlSchema, String> {
    let query_type = schema
        .query_type
        .and_then(|ty| ty.name)
        .unwrap_or_else(|| "Query".to_owned());
    let mutation_type = schema.mutation_type.and_then(|ty| ty.name);
    let subscription_type = schema.subscription_type.and_then(|ty| ty.name);
    let raw_types = schema
        .types
        .ok_or_else(|| "GraphQL schema has no types".to_owned())?;

    let mut types = Vec::with_capacity(raw_types.len());
    for raw in raw_types {
        let name = raw
            .name
            .ok_or_else(|| "GraphQL schema contains a type without a name".to_owned())?;
        let kind_text = raw
            .kind
            .ok_or_else(|| format!("GraphQL type `{name}` has no kind"))?;
        let kind = SchemaTypeKind::parse(&kind_text)
            .ok_or_else(|| format!("GraphQL type `{name}` has unknown kind `{kind_text}`"))?;

        let mut fields = Vec::new();
        for raw_field in raw.fields.unwrap_or_default() {
            let field_name = raw_field
                .name
                .ok_or_else(|| format!("GraphQL type `{name}` has a field without a name"))?;
            let type_ref = raw_field
                .type_ref
                .ok_or_else(|| format!("GraphQL field `{name}.{field_name}` has no type"))?;
            let type_ref = type_ref_from_raw(&type_ref, 0)?;
            let mut args = Vec::new();
            for raw_arg in raw_field.args.unwrap_or_default() {
                args.push(input_value_from_raw(&name, &raw_arg, 0)?);
            }
            fields.push(SchemaField {
                name: field_name,
                description: raw_field.description,
                type_ref,
                args,
            });
        }

        let mut input_fields = Vec::new();
        for raw_input in raw.input_fields.unwrap_or_default() {
            input_fields.push(input_value_from_raw(&name, &raw_input, 0)?);
        }

        let enum_values = raw
            .enum_values
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.name)
            .collect();
        let possible_types = raw
            .possible_types
            .unwrap_or_default()
            .into_iter()
            .filter_map(|ty| ty.name)
            .collect();

        types.push(SchemaType {
            kind,
            name,
            description: raw.description,
            fields,
            input_fields,
            enum_values,
            possible_types,
        });
    }

    Ok(GraphQlSchema {
        query_type,
        mutation_type,
        subscription_type,
        types,
    })
}

fn input_value_from_raw(
    owner: &str,
    raw: &RawInputValue,
    depth: usize,
) -> Result<SchemaInputValue, String> {
    let name = raw
        .name
        .clone()
        .ok_or_else(|| format!("GraphQL type `{owner}` has an input value without a name"))?;
    let type_ref = raw
        .type_ref
        .as_ref()
        .ok_or_else(|| format!("GraphQL input value `{owner}.{name}` has no type"))?;
    let type_ref = type_ref_from_raw(type_ref, depth)?;
    Ok(SchemaInputValue {
        name,
        description: raw.description.clone(),
        type_ref,
        default_value: raw.default_value.clone(),
    })
}

fn type_ref_from_raw(raw: &RawTypeRef, depth: usize) -> Result<TypeRef, String> {
    const MAX_DEPTH: usize = 32;
    if depth > MAX_DEPTH {
        return Err("GraphQL type reference is nested too deeply".to_owned());
    }
    let kind_text = raw
        .kind
        .as_deref()
        .ok_or_else(|| "GraphQL type reference has no kind".to_owned())?;
    let wrap = |kind: TypeRefKind| -> Result<TypeRef, String> {
        let inner = raw
            .of_type
            .as_deref()
            .ok_or_else(|| format!("GraphQL `{kind_text}` type reference has no ofType"))?;
        Ok(TypeRef {
            kind,
            name: None,
            of_type: Some(Box::new(type_ref_from_raw(inner, depth + 1)?)),
        })
    };
    match kind_text {
        "NON_NULL" => wrap(TypeRefKind::NonNull),
        "LIST" => wrap(TypeRefKind::List),
        other => {
            let kind = SchemaTypeKind::parse(other)
                .ok_or_else(|| format!("GraphQL type reference has unknown kind `{other}`"))?;
            let name = raw
                .name
                .clone()
                .ok_or_else(|| format!("GraphQL `{other}` type reference has no name"))?;
            Ok(TypeRef {
                kind: TypeRefKind::Named(kind),
                name: Some(name),
                of_type: None,
            })
        }
    }
}

/// One selected field in the query builder: whether it is checked and which
/// of its child fields are checked, keyed by field name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldSelection {
    pub selected: bool,
    pub children: BTreeMap<String, FieldSelection>,
}

impl FieldSelection {
    /// The selection at `path`, creating the nodes along the way when it
    /// doesn't exist yet. An empty path is the root itself.
    pub fn entry_mut<I, S>(&mut self, path: I) -> &mut FieldSelection
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut node = self;
        for segment in path {
            node = node
                .children
                .entry(segment.as_ref().to_owned())
                .or_default();
        }
        node
    }

    pub fn get(&self, path: &[&str]) -> Option<&FieldSelection> {
        let mut node = self;
        for segment in path {
            node = node.children.get(*segment)?;
        }
        Some(node)
    }

    pub fn toggle(&mut self, path: &[&str]) {
        let node = self.entry_mut(path.iter().copied());
        node.selected = !node.selected;
    }
}

/// Toggle one root field (or nested field) in a builder selection map.
/// Checking a nested field also checks its ancestors, so it lands in the
/// built query; unchecking one leaves its ancestors as they were.
pub fn toggle_root_selection(selection: &mut BTreeMap<String, FieldSelection>, path: &[&str]) {
    let Some((root, rest)) = path.split_first() else {
        return;
    };
    let root_node = selection.entry((*root).to_owned()).or_default();
    if rest.is_empty() {
        root_node.selected = !root_node.selected;
        return;
    }
    let selecting = !root_node.get(rest).is_some_and(|node| node.selected);
    if selecting {
        root_node.selected = true;
    }
    let (last, ancestors) = rest.split_last().expect("rest is non-empty");
    let mut node = root_node;
    for segment in ancestors {
        node = node.children.entry((*segment).to_owned()).or_default();
        if selecting {
            node.selected = true;
        }
    }
    let leaf = node.children.entry((*last).to_owned()).or_default();
    leaf.selected = selecting;
}

/// Whether a selection node at `path` is checked.
pub fn is_selected(selection: &BTreeMap<String, FieldSelection>, path: &[&str]) -> bool {
    let Some((root, rest)) = path.split_first() else {
        return false;
    };
    let Some(node) = selection.get(*root) else {
        return false;
    };
    if rest.is_empty() {
        node.selected
    } else {
        node.get(rest).is_some_and(|child| child.selected)
    }
}

/// Build a GraphQL operation from the schema and the checked fields. Returns
/// `None` when nothing is checked.
///
/// Object, interface and union fields always get a selection set: selected
/// children, or `__typename` when none were picked yet, so the generated
/// document is immediately valid.
pub fn build_query(
    schema: &GraphQlSchema,
    operation: GraphQlOperation,
    selection: &BTreeMap<String, FieldSelection>,
    operation_name: &str,
) -> Option<String> {
    let fields = schema.root_fields(operation);
    let mut body = String::new();
    let has_selection = fields
        .iter()
        .any(|field| selection.get(&field.name).is_some_and(|node| node.selected));
    if !has_selection {
        return None;
    }

    let name = operation_name.trim();
    if name.is_empty() {
        body.push_str(operation.keyword());
        body.push_str(" {\n");
    } else {
        body.push_str(&format!("{} {} {{\n", operation.keyword(), name));
    }
    for field in fields {
        let Some(node) = selection.get(&field.name) else {
            continue;
        };
        if node.selected {
            write_field(&mut body, schema, field, node, 1, 0);
        }
    }
    body.push('}');
    Some(body)
}

fn write_field(
    out: &mut String,
    schema: &GraphQlSchema,
    field: &SchemaField,
    node: &FieldSelection,
    indent: usize,
    depth: usize,
) {
    const MAX_DEPTH: usize = 16;
    let pad = "  ".repeat(indent);
    out.push_str(&pad);
    out.push_str(&field.name);

    let nested = field
        .type_ref
        .named_kind()
        .is_some_and(SchemaTypeKind::has_fields)
        || matches!(field.type_ref.named_kind(), Some(SchemaTypeKind::Union));
    if !nested {
        out.push('\n');
        return;
    }
    if depth >= MAX_DEPTH {
        out.push_str(&format!(" {{\n{pad}  __typename\n{pad}}}\n"));
        return;
    }

    let child_type = schema.find_type(field.type_ref.named_type().unwrap_or(""));
    let children: Vec<&SchemaField> = child_type
        .map(|ty| {
            ty.fields
                .iter()
                .filter(|child| {
                    node.children
                        .get(&child.name)
                        .is_some_and(|selected| selected.selected)
                })
                .collect()
        })
        .unwrap_or_default();

    if children.is_empty() {
        out.push_str(&format!(" {{\n{pad}  __typename\n{pad}}}\n"));
        return;
    }
    out.push_str(" {\n");
    for child in children {
        if let Some(child_node) = node.children.get(&child.name) {
            write_field(out, schema, child, child_node, indent + 1, depth + 1);
        }
    }
    out.push_str(&pad);
    out.push_str("}\n");
}

/// One schema-aware completion suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    pub name: String,
    /// The GraphQL type, e.g. `[User!]!`.
    pub detail: String,
    pub description: Option<String>,
}

/// The completion context at the cursor: the typed prefix and matching
/// fields of the enclosing selection set, in schema order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldCompletion {
    pub prefix: String,
    /// How many characters immediately before the cursor belong to `prefix`.
    pub replace_chars: usize,
    pub candidates: Vec<CompletionCandidate>,
}

/// Schema-aware field completion at `(line, col)` (both zero-based, columns
/// counted in characters as the code editor reports them). Returns `None`
/// outside a selection set or while inside arguments or a string/comment.
pub fn field_completions(
    schema: &GraphQlSchema,
    query: &str,
    line: usize,
    col: usize,
) -> Option<FieldCompletion> {
    let cursor = cursor_char_index(query, line, col)?;
    let chars: Vec<char> = query.chars().collect();
    let prefix_text: String = chars[..cursor].iter().collect();

    let tokens = lex(&prefix_text)?;
    // A trailing name token is the prefix being typed. Other tokens build the
    // enclosing context.
    let mut context_tokens = tokens.as_slice();
    let mut prefix = String::new();
    if let Some(token) = context_tokens.last()
        && token.kind == TokenKind::Name
        && token.end == prefix_text.chars().count()
    {
        prefix.clone_from(&token.text);
        context_tokens = &context_tokens[..context_tokens.len() - 1];
    }

    let context = Context::scan(schema, context_tokens)?;
    let type_name = context.enclosing_type(schema)?;
    let ty = schema.find_type(type_name)?;

    let mut candidates: Vec<CompletionCandidate> = ty
        .fields
        .iter()
        .filter(|field| !field.name.starts_with("__"))
        .filter(|field| field.name.starts_with(&prefix))
        .map(|field| CompletionCandidate {
            name: field.name.clone(),
            detail: field.type_ref.to_string(),
            description: field.description.clone(),
        })
        .collect();
    if matches!(
        ty.kind,
        SchemaTypeKind::Object | SchemaTypeKind::Interface | SchemaTypeKind::Union
    ) && "__typename".starts_with(&prefix)
    {
        candidates.push(CompletionCandidate {
            name: "__typename".to_owned(),
            detail: "String!".to_owned(),
            description: Some("The name of the concrete object type.".to_owned()),
        });
    }

    Some(FieldCompletion {
        replace_chars: prefix.chars().count(),
        prefix,
        candidates,
    })
}

/// Replace `replace_chars` before `(line, col)` with `insert`, returning the
/// new query and the new cursor position (same line).
pub fn apply_completion(
    query: &str,
    line: usize,
    col: usize,
    replace_chars: usize,
    insert: &str,
) -> Option<(String, usize, usize)> {
    let cursor = cursor_char_index(query, line, col)?;
    let start = cursor.saturating_sub(replace_chars);
    let mut chars: Vec<char> = query.chars().collect();
    let inserted: Vec<char> = insert.chars().collect();
    let inserted_len = inserted.len();
    chars.splice(start..cursor, inserted);
    let new_col = col - (cursor - start) + inserted_len;
    Some((chars.into_iter().collect(), line, new_col))
}

fn cursor_char_index(query: &str, line: usize, col: usize) -> Option<usize> {
    let chars: Vec<char> = query.chars().collect();
    let mut line_no = 0;
    let mut index = 0;
    while line_no < line {
        if index >= chars.len() {
            return None;
        }
        if chars[index] == '\n' {
            line_no += 1;
        }
        index += 1;
    }
    let mut remaining = col;
    while remaining > 0 {
        if index >= chars.len() || chars[index] == '\n' {
            break;
        }
        index += 1;
        remaining -= 1;
    }
    Some(index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Name,
    Punct(char),
    Spread,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
    end: usize,
}

/// Lex up to the cursor. Returns `None` when the cursor is inside a string or
/// a comment, where field completion makes no sense.
fn lex(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() || ch == ',' {
            i += 1;
            continue;
        }
        if ch == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            if i >= chars.len() {
                return None;
            }
            continue;
        }
        if ch == '"' {
            if chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') {
                i += 3;
                loop {
                    if i >= chars.len() {
                        return None;
                    }
                    if chars[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if chars.get(i) == Some(&'"')
                        && chars.get(i + 1) == Some(&'"')
                        && chars.get(i + 2) == Some(&'"')
                    {
                        i += 3;
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
                loop {
                    if i >= chars.len() {
                        return None;
                    }
                    if chars[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if chars[i] == '"' {
                        i += 1;
                        break;
                    }
                    if chars[i] == '\n' {
                        return None;
                    }
                    i += 1;
                }
            }
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let content: String = chars[start..i].iter().collect();
            tokens.push(Token {
                kind: TokenKind::Name,
                text: content,
                end: i,
            });
            continue;
        }
        if ch == '.' && chars.get(i + 1) == Some(&'.') && chars.get(i + 2) == Some(&'.') {
            tokens.push(Token {
                kind: TokenKind::Spread,
                text: "...".to_owned(),
                end: i + 3,
            });
            i += 3;
            continue;
        }
        if "{}()[]:=@$!".contains(ch) {
            tokens.push(Token {
                kind: TokenKind::Punct(ch),
                text: ch.to_string(),
                end: i + 1,
            });
            i += 1;
            continue;
        }
        // Numbers and anything else can't be a selection-set field name;
        // keep scanning so braces later still count.
        i += 1;
    }
    Some(tokens)
}

struct Frame {
    type_name: Option<String>,
    pending_field_type: Option<String>,
}

struct Context {
    frames: Vec<Frame>,
    paren_depth: usize,
    bracket_depth: usize,
    operation: GraphQlOperation,
}

impl Context {
    #[allow(clippy::too_many_lines)]
    fn scan(schema: &GraphQlSchema, tokens: &[Token]) -> Option<Self> {
        let mut context = Self {
            frames: Vec::new(),
            paren_depth: 0,
            bracket_depth: 0,
            operation: GraphQlOperation::Query,
        };
        let mut index = 0;
        let mut after_spread = false;
        let mut in_type_condition = false;
        while index < tokens.len() {
            let token = &tokens[index];
            match token.kind {
                TokenKind::Punct('(') => {
                    context.paren_depth += 1;
                    index += 1;
                    continue;
                }
                TokenKind::Punct(')') => {
                    context.paren_depth = context.paren_depth.saturating_sub(1);
                    index += 1;
                    continue;
                }
                TokenKind::Punct('[') => {
                    context.bracket_depth += 1;
                    index += 1;
                    continue;
                }
                TokenKind::Punct(']') => {
                    context.bracket_depth = context.bracket_depth.saturating_sub(1);
                    index += 1;
                    continue;
                }
                _ => {}
            }
            if context.paren_depth > 0 || context.bracket_depth > 0 {
                index += 1;
                continue;
            }
            match token.kind {
                TokenKind::Spread => {
                    after_spread = true;
                    in_type_condition = false;
                    index += 1;
                    continue;
                }
                TokenKind::Punct('{') => {
                    let type_name = if let Some(frame) = context.frames.last_mut() {
                        frame.pending_field_type.take()
                    } else {
                        schema.root_type_name(context.operation).map(str::to_owned)
                    };
                    context.frames.push(Frame {
                        type_name,
                        pending_field_type: None,
                    });
                    after_spread = false;
                    in_type_condition = false;
                    index += 1;
                    continue;
                }
                TokenKind::Punct('}') => {
                    context.frames.pop();
                    index += 1;
                    continue;
                }
                TokenKind::Punct('@') => {
                    // Skip the directive name and its arguments.
                    index += 1;
                    if tokens.get(index).is_some_and(|t| t.kind == TokenKind::Name) {
                        index += 1;
                    }
                    continue;
                }
                TokenKind::Punct(':') => {
                    // An alias colon: the next name is the real field name.
                    index += 1;
                    continue;
                }
                TokenKind::Name => {
                    let name = token.text.as_str();
                    let at_top = context.frames.is_empty();
                    if after_spread {
                        after_spread = false;
                        if name == "on" {
                            in_type_condition = true;
                            index += 1;
                            continue;
                        }
                        if name == "fragment" {
                            index += 1;
                            continue;
                        }
                        // A named fragment spread (`...UserFields`): not a
                        // field of this selection set.
                        index += 1;
                        continue;
                    }
                    if in_type_condition {
                        // `... on Type { ... }`: the frame's type is the named
                        // type of the fragment, not the enclosing type's.
                        if let Some(frame) = context.frames.last_mut() {
                            frame.pending_field_type = Some(name.to_owned());
                        }
                        in_type_condition = false;
                        index += 1;
                        continue;
                    }
                    if at_top {
                        match name {
                            "mutation" => context.operation = GraphQlOperation::Mutation,
                            "query" | "subscription" | "fragment" => {
                                context.operation = GraphQlOperation::Query;
                            }
                            _ => {}
                        }
                        index += 1;
                        continue;
                    }
                    // `on` inside an inline fragment condition.
                    if name == "on"
                        && tokens
                            .get(index + 1)
                            .is_some_and(|t| t.kind == TokenKind::Name)
                    {
                        if let Some(frame) = context.frames.last_mut() {
                            frame.pending_field_type = Some(tokens[index + 1].text.clone());
                        }
                        index += 2;
                        continue;
                    }
                    if tokens.get(index + 1).is_some_and(|t| {
                        t.kind == TokenKind::Punct(':') && tokens.get(index + 2).is_some()
                    }) {
                        // Alias name; the field name follows the colon.
                        index += 2;
                        continue;
                    }
                    // A field of the current selection set.
                    if let Some(frame) = context.frames.last_mut() {
                        let field_type = frame
                            .type_name
                            .as_deref()
                            .and_then(|type_name| schema.find_type(type_name))
                            .and_then(|ty| ty.field(name))
                            .and_then(|field| field.type_ref.named_type())
                            .map(str::to_owned);
                        frame.pending_field_type = field_type;
                    }
                    index += 1;
                    continue;
                }
                TokenKind::Punct(_) => {
                    index += 1;
                    continue;
                }
            }
        }
        if context.paren_depth > 0 || context.bracket_depth > 0 {
            return None;
        }
        Some(context)
    }

    fn enclosing_type(&self, _schema: &GraphQlSchema) -> Option<&str> {
        self.frames.last()?.type_name.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_ref(kind: &str, name: Option<&str>) -> serde_json::Value {
        match kind {
            "NON_NULL" | "LIST" => serde_json::json!({
                "kind": kind,
                "name": null,
                "ofType": serde_json::json!({"kind": "SCALAR", "name": "ID", "ofType": null}),
            }),
            _ => serde_json::json!({"kind": kind, "name": name, "ofType": null}),
        }
    }

    fn sample_schema_json(errors: Option<serde_json::Value>, status_data: bool) -> String {
        let schema = serde_json::json!({
            "queryType": {"name": "Query"},
            "mutationType": {"name": "Mutation"},
            "types": [
                {
                    "kind": "OBJECT",
                    "name": "Query",
                    "fields": [
                        {
                            "name": "user",
                            "description": "Look up a user",
                            "args": [{
                                "name": "id",
                                "type": type_ref("NON_NULL", None),
                                "defaultValue": null
                            }],
                            "type": type_ref("OBJECT", Some("User"))
                        },
                        {
                            "name": "health",
                            "type": type_ref("SCALAR", Some("String"))
                        }
                    ]
                },
                {
                    "kind": "OBJECT",
                    "name": "Mutation",
                    "fields": [{
                        "name": "deleteUser",
                        "type": type_ref("SCALAR", Some("Boolean"))
                    }]
                },
                {
                    "kind": "OBJECT",
                    "name": "User",
                    "fields": [
                        {"name": "id", "type": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "SCALAR", "name": "ID", "ofType": null}}},
                        {"name": "name", "description": "Display name", "type": {"kind": "SCALAR", "name": "String", "ofType": null}},
                        {"name": "friends", "type": {"kind": "LIST", "name": null, "ofType": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "OBJECT", "name": "User", "ofType": null}}}}
                    ]
                }
            ]
        });
        let mut value = serde_json::json!({});
        if status_data {
            value["data"] = serde_json::json!({"__schema": schema});
        }
        if let Some(errors) = errors {
            value["errors"] = errors;
        }
        value.to_string()
    }

    fn schema() -> GraphQlSchema {
        parse_introspection_response(200, &sample_schema_json(None, true)).unwrap()
    }

    #[test]
    fn parses_schema_fields_args_and_roots() {
        let schema = schema();
        assert_eq!(schema.query_type, "Query");
        assert_eq!(schema.mutation_type.as_deref(), Some("Mutation"));
        assert_eq!(schema.query_fields().len(), 2);
        assert_eq!(schema.mutation_fields().len(), 1);
        let user = &schema.query_fields()[0];
        assert_eq!(user.name, "user");
        assert_eq!(user.type_ref.to_string(), "User");
        assert_eq!(user.args.len(), 1);
        assert_eq!(user.args[0].name, "id");
        assert_eq!(user.args[0].type_ref.to_string(), "ID!");
        let user_ty = schema.find_type("User").unwrap();
        assert_eq!(
            user_ty.field("friends").unwrap().type_ref.to_string(),
            "[User!]"
        );
        assert_eq!(
            user_ty.field("friends").unwrap().type_ref.named_type(),
            Some("User")
        );
        assert_eq!(
            user_ty.field("friends").unwrap().type_ref.named_kind(),
            Some(SchemaTypeKind::Object)
        );
    }

    #[test]
    fn graphql_errors_are_reported_with_http_status_and_message() {
        let errors = serde_json::json!([
            {"message": "Introspection is disabled"},
            {"message": "Second problem"}
        ]);
        let body = sample_schema_json(Some(errors), true);
        let err = parse_introspection_response(200, &body).unwrap_err();
        assert!(err.contains("GraphQL errors"), "{err}");
        assert!(err.contains("Introspection is disabled"), "{err}");
        assert!(err.contains("Second problem"), "{err}");
        let err = parse_introspection_response(403, &body).unwrap_err();
        assert!(err.contains("HTTP 403"), "{err}");
        assert!(err.contains("Introspection is disabled"), "{err}");
    }

    #[test]
    fn malformed_and_http_error_responses_are_clear() {
        let err = parse_introspection_response(200, "not json").unwrap_err();
        assert!(err.contains("not valid JSON"), "{err}");
        let err = parse_introspection_response(200, "{}").unwrap_err();
        assert!(err.contains("no data"), "{err}");
        let err = parse_introspection_response(200, r#"{"data":{}}"#).unwrap_err();
        assert!(err.contains("__schema"), "{err}");
        let err = parse_introspection_response(502, "<html>bad gateway</html>").unwrap_err();
        assert!(err.contains("HTTP 502"), "{err}");
        assert!(err.contains("bad gateway"), "{err}");
        let err = parse_introspection_response(
            200,
            r#"{"data":{"__schema":{"queryType":{"name":"Query"},"types":[{"kind":"WEIRD","name":"X"}]}}}"#,
        )
        .unwrap_err();
        assert!(err.contains("unknown kind"), "{err}");
    }

    #[test]
    fn builds_a_nested_query_and_omits_unchecked_fields() {
        let schema = schema();
        let mut selection = BTreeMap::new();
        toggle_root_selection(&mut selection, &["user"]);
        toggle_root_selection(&mut selection, &["user", "id"]);
        toggle_root_selection(&mut selection, &["user", "name"]);
        toggle_root_selection(&mut selection, &["health"]);
        toggle_root_selection(&mut selection, &["health"]);
        let query = build_query(&schema, GraphQlOperation::Query, &selection, "").unwrap();
        assert_eq!(query, "query {\n  user {\n    id\n    name\n  }\n}");
        let named = build_query(&schema, GraphQlOperation::Query, &selection, "GetUser").unwrap();
        assert!(named.starts_with("query GetUser {\n"), "{named}");
        assert!(build_query(&schema, GraphQlOperation::Mutation, &selection, "").is_none());
    }

    #[test]
    fn checking_a_nested_field_selects_its_ancestors() {
        let schema = schema();
        let mut selection = BTreeMap::new();
        toggle_root_selection(&mut selection, &["user", "name"]);
        assert!(is_selected(&selection, &["user"]));
        assert!(is_selected(&selection, &["user", "name"]));
        let query = build_query(&schema, GraphQlOperation::Query, &selection, "").unwrap();
        assert_eq!(query, "query {\n  user {\n    name\n  }\n}");

        // Unchecking the child leaves the root selected (falling back to
        // __typename), and re-checking the root keeps the child's state.
        toggle_root_selection(&mut selection, &["user", "name"]);
        assert!(!is_selected(&selection, &["user", "name"]));
        assert!(is_selected(&selection, &["user"]));
    }

    #[test]
    fn object_fields_without_children_fall_back_to_typename() {
        let schema = schema();
        let mut selection = BTreeMap::new();
        toggle_root_selection(&mut selection, &["user"]);
        let query = build_query(&schema, GraphQlOperation::Query, &selection, "").unwrap();
        assert_eq!(query, "query {\n  user {\n    __typename\n  }\n}");

        let mut mutation = BTreeMap::new();
        toggle_root_selection(&mut mutation, &["deleteUser"]);
        let query = build_query(&schema, GraphQlOperation::Mutation, &mutation, "Remove").unwrap();
        assert_eq!(query, "mutation Remove {\n  deleteUser\n}");
    }

    #[test]
    fn recursive_selection_sets_stop_at_the_depth_limit() {
        let schema = schema();
        let mut selection = BTreeMap::new();
        let mut path = vec!["user"];
        path.extend(std::iter::repeat_n("friends", 20));
        path.push("name");
        toggle_root_selection(&mut selection, &path);
        let query = build_query(&schema, GraphQlOperation::Query, &selection, "").unwrap();
        assert_eq!(query.matches('{').count(), query.matches('}').count());
        assert!(query.contains("__typename"), "{query}");
        assert!(!query.lines().any(|line| line.trim() == "name"), "{query}");
        for line in query.lines() {
            let trimmed = line.trim();
            if trimmed == "{" || trimmed == "}" || trimmed == "__typename" {
                continue;
            }
            assert!(
                trimmed.starts_with("query ") || trimmed.ends_with('{'),
                "object field without a selection set: {trimmed:?}"
            );
        }
    }

    #[test]
    fn completion_suggests_root_nested_and_filtered_fields() {
        let schema = schema();
        let root = field_completions(&schema, "query {\n  \n}", 1, 2).unwrap();
        let names: Vec<&str> = root.candidates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["user", "health", "__typename"]);
        assert_eq!(root.replace_chars, 0);

        let nested = field_completions(&schema, "query {\n  user {\n    na\n  }\n}", 2, 6).unwrap();
        assert_eq!(nested.prefix, "na");
        assert_eq!(nested.replace_chars, 2);
        let names: Vec<&str> = nested.candidates.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["name"]);
        assert_eq!(nested.candidates[0].detail, "String");

        let mutation = field_completions(&schema, "mutation { del }", 0, 14).unwrap();
        assert_eq!(mutation.candidates.len(), 1);
        assert_eq!(mutation.candidates[0].name, "deleteUser");

        assert!(field_completions(&schema, "query {\n  user(id: 1) { \n  }\n}", 1, 12).is_none());
        assert!(field_completions(&schema, "query { user { name \"x", 0, 23).is_none());
        assert!(field_completions(&schema, "query { user { # hello", 0, 21).is_none());
        assert!(field_completions(&schema, "query { ", 0, 8).is_some());
        assert!(field_completions(&schema, "query ", 0, 6).is_none());
    }

    #[test]
    fn completion_handles_aliases_fragments_and_unicode_columns() {
        let schema = schema();
        let alias = field_completions(&schema, "query { u: user { fri } }", 0, 21).unwrap();
        assert!(alias.candidates.iter().any(|c| c.name == "friends"));

        let fragment = field_completions(&schema, "query { ... on User { na } }", 0, 24).unwrap();
        assert!(fragment.candidates.iter().any(|c| c.name == "name"));

        let unicode = field_completions(&schema, "query {\n  # café\n  he\n}", 2, 4).unwrap();
        assert_eq!(unicode.prefix, "he");
        assert_eq!(unicode.candidates[0].name, "health");
    }

    #[test]
    fn applying_completion_replaces_only_the_prefix() {
        let (query, line, col) = apply_completion("query {\n  us\n}", 1, 4, 2, "user").unwrap();
        assert_eq!(query, "query {\n  user\n}");
        assert_eq!((line, col), (1, 6));
        let (query, _, _) = apply_completion("query { hé }", 0, 10, 2, "health").unwrap();
        assert_eq!(query, "query { health }");
    }
}
