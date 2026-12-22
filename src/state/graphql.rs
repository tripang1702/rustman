//! Transient GraphQL schema-explorer, query-builder and completion state.
//! It belongs to one request tab and is never persisted in the session.

use std::collections::{BTreeMap, BTreeSet};

use rustman_core::graphql::{
    CompletionCandidate, FieldSelection, GraphQlOperation, GraphQlSchema,
    toggle_root_selection,
};

/// The open schema-aware completion popup in the GraphQL query editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphQlCompletion {
    /// Cursor position when the suggestions were computed, as the editor
    /// reports it (zero-based line and character column).
    pub line: usize,
    pub col: usize,
    pub prefix: String,
    pub replace_chars: usize,
    pub candidates: Vec<CompletionCandidate>,
    pub selected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct GraphQlState {
    pub schema: Option<GraphQlSchema>,
    pub loading: bool,
    pub error: Option<String>,
    /// Which operation the builder preview and Insert button target.
    pub operation: GraphQlOperation,
    pub query_selection: BTreeMap<String, FieldSelection>,
    pub mutation_selection: BTreeMap<String, FieldSelection>,
    /// Expanded explorer nodes, keyed by operation and field path.
    expanded: BTreeSet<String>,
    pub completion: Option<GraphQlCompletion>,
}

impl GraphQlState {
    /// Start (or restart) an introspection request. The previous schema stays
    /// visible while the refresh runs and if it fails.
    pub fn begin_introspection(&mut self) {
        self.loading = true;
        self.error = None;
        self.completion = None;
    }

    /// Keep a freshly parsed schema: clear selections and expansion from the
    /// old schema so stale field paths don't linger.
    pub fn set_schema(&mut self, schema: GraphQlSchema) {
        self.operation = if schema.query_fields().is_empty() && !schema.mutation_fields().is_empty() {
            GraphQlOperation::Mutation
        } else {
            GraphQlOperation::Query
        };
        self.query_selection.clear();
        self.mutation_selection.clear();
        self.expanded.clear();
        self.completion = None;
        self.loading = false;
        self.error = None;
        self.schema = Some(schema);
    }

    pub fn fail_introspection(&mut self, error: String) {
        self.loading = false;
        self.error = Some(error);
        self.completion = None;
    }

    pub fn selection(&self, operation: GraphQlOperation) -> &BTreeMap<String, FieldSelection> {
        match operation {
            GraphQlOperation::Query => &self.query_selection,
            GraphQlOperation::Mutation => &self.mutation_selection,
        }
    }

    fn selection_mut(
        &mut self,
        operation: GraphQlOperation,
    ) -> &mut BTreeMap<String, FieldSelection> {
        match operation {
            GraphQlOperation::Query => &mut self.query_selection,
            GraphQlOperation::Mutation => &mut self.mutation_selection,
        }
    }

    /// Toggle a field checkbox in the explorer and make its operation the
    /// builder's current operation.
    pub fn toggle_field(&mut self, operation: GraphQlOperation, path: &[&str]) {
        self.operation = operation;
        toggle_root_selection(self.selection_mut(operation), path);
    }

    fn expanded_key(operation: GraphQlOperation, path: &[&str]) -> String {
        format!("{}:{}", operation.keyword(), path.join("."))
    }

    pub fn is_expanded(&self, operation: GraphQlOperation, path: &[&str]) -> bool {
        self.expanded.contains(&Self::expanded_key(operation, path))
    }

    pub fn toggle_expanded(&mut self, operation: GraphQlOperation, path: &[&str]) {
        let key = Self::expanded_key(operation, path);
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
    }

    /// Clear the popup; cheap to call on every edit.
    pub fn dismiss_completion(&mut self) {
        self.completion = None;
    }
}
