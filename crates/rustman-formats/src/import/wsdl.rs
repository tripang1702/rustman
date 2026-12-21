//! WSDL 1.1 documents: one request per SOAP operation, with a SOAP
//! envelope template built from the inline XML schema.

use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node, ParsingOptions};
use rustman_core::domain::{
    collection::{Collection, SavedRequest},
    group::{ImportedCollection, ImportedGroup},
    request::{BodyType, HttpMethod},
};

use super::ImportOutcome;

const MAX_NODES: u32 = 200_000;
const MAX_SCHEMA_DEPTH: usize = 16;
const SOAP_ENVELOPE_NS: &str = "http://schemas.xmlsoap.org/soap/envelope/";

/// A WSDL file as a collection of service folders, one request per SOAP
/// operation.
#[allow(clippy::too_many_lines)]
pub fn import(input: &str) -> Result<ImportOutcome, String> {
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
    };
    let doc = Document::parse_with_options(input, options)
        .map_err(|e| format!("Not valid WSDL XML: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "definitions" {
        return Err(format!(
            "not a WSDL document (root element is <{}>, expected <definitions>)",
            root.tag_name().name()
        ));
    }
    let target_ns = root
        .attribute("targetNamespace")
        .unwrap_or_default()
        .to_owned();

    let messages = parse_messages(&root);
    let port_types = parse_port_types(&root);
    let bindings = parse_bindings(&root);
    let schema = parse_schema(&root);
    let services = parse_services(&root);

    let mut warnings = Vec::new();
    let mut groups = Vec::new();
    let collection_name = if services.len() == 1 {
        services[0].name.clone()
    } else {
        "Imported WSDL".to_owned()
    };
    let collection = Collection::new(collection_name);

    if services.is_empty() {
        // Some WSDL fragments leave out <service>; keep the operations under
        // one folder and look for any SOAP address.
        let endpoint = root
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "address")
            .and_then(|n| n.attribute("location"))
            .map(str::to_owned);
        let name = bindings
            .keys()
            .next()
            .or_else(|| port_types.keys().next())
            .cloned()
            .unwrap_or_else(|| "Service".to_owned());
        let group_id = uuid::Uuid::new_v4().to_string();
        let requests = collect_binding_requests(
            &collection.id,
            Some(&group_id),
            endpoint.as_deref(),
            &bindings,
            &port_types,
            &messages,
            &schema,
            &target_ns,
            &mut warnings,
        );
        let requests = if requests.is_empty() {
            collect_port_type_requests(
                &collection.id,
                Some(&group_id),
                endpoint.as_deref(),
                &port_types,
                &messages,
                &schema,
                &target_ns,
            )
        } else {
            requests
        };
        if requests.is_empty() {
            warnings.push("the WSDL has no operations to import".to_owned());
        }
        groups.push(ImportedGroup {
            id: group_id,
            parent_id: collection.id.clone(),
            parent_is_collection: true,
            name,
            description: String::new(),
            sort_order: 0,
            requests,
            groups: Vec::new(),
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        });
    } else {
        for (index, service) in services.iter().enumerate() {
            let group_id = uuid::Uuid::new_v4().to_string();
            let mut requests = Vec::new();
            let mut seen = HashSet::new();
            for port in &service.ports {
                let Some(binding) = port.binding.as_ref().and_then(|name| bindings.get(name))
                else {
                    continue;
                };
                let mut for_binding = collect_binding_requests(
                    &collection.id,
                    Some(&group_id),
                    port.endpoint.as_deref(),
                    &HashMap::from([(binding.name.clone(), binding.clone())]),
                    &port_types,
                    &messages,
                    &schema,
                    &target_ns,
                    &mut warnings,
                );
                for mut req in for_binding.drain(..) {
                    if seen.insert(req.name.clone()) {
                        req.sort_order = i64::try_from(requests.len()).unwrap_or(i64::MAX);
                        requests.push(req);
                    }
                }
            }
            if requests.is_empty() {
                let fallback = collect_binding_requests(
                    &collection.id,
                    Some(&group_id),
                    service.ports.first().and_then(|p| p.endpoint.as_deref()),
                    &bindings,
                    &port_types,
                    &messages,
                    &schema,
                    &target_ns,
                    &mut warnings,
                );
                for mut req in fallback {
                    if seen.insert(req.name.clone()) {
                        req.sort_order = i64::try_from(requests.len()).unwrap_or(i64::MAX);
                        requests.push(req);
                    }
                }
            }
            if requests.is_empty() {
                let fallback = collect_port_type_requests(
                    &collection.id,
                    Some(&group_id),
                    service.ports.first().and_then(|p| p.endpoint.as_deref()),
                    &port_types,
                    &messages,
                    &schema,
                    &target_ns,
                );
                for mut req in fallback {
                    if seen.insert(req.name.clone()) {
                        req.sort_order = i64::try_from(requests.len()).unwrap_or(i64::MAX);
                        requests.push(req);
                    }
                }
            }
            groups.push(ImportedGroup {
                id: group_id,
                parent_id: collection.id.clone(),
                parent_is_collection: true,
                name: service.name.clone(),
                description: String::new(),
                sort_order: i64::try_from(index).unwrap_or(i64::MAX),
                requests,
                groups: Vec::new(),
                variables: Vec::new(),
                auth: None,
                tags: Vec::new(),
                scripts: Default::default(),
            });
        }
    }

    Ok(ImportOutcome {
        collections: vec![ImportedCollection {
            collection,
            requests: Vec::new(),
            groups,
        }],
        warnings,
        ..ImportOutcome::default()
    })
}

// ── WSDL structure ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
struct Part {
    element: Option<String>,
    namespace: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct PortOp {
    input_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct BindingOp {
    name: String,
    soap_action: String,
}

#[derive(Debug, Clone, Default)]
struct Binding {
    name: String,
    port_type: Option<String>,
    operations: Vec<BindingOp>,
}

#[derive(Debug, Clone, Default)]
struct Port {
    binding: Option<String>,
    endpoint: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Service {
    name: String,
    ports: Vec<Port>,
}

fn local_name(name: &str) -> String {
    name.rsplit(':').next().unwrap_or(name).to_owned()
}

fn prefix_of(name: &str) -> Option<&str> {
    name.split_once(':').map(|(prefix, _)| prefix)
}

fn parse_messages(root: &Node<'_, '_>) -> HashMap<String, Vec<Part>> {
    let mut map = HashMap::new();
    for message in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "message")
    {
        let Some(name) = message.attribute("name") else {
            continue;
        };
        let mut parts = Vec::new();
        for part in message
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "part")
        {
            let element_attr = part.attribute("element");
            let (element, namespace) = match element_attr {
                Some(reference) => {
                    let local = local_name(reference);
                    let prefix = prefix_of(reference);
                    let ns = part.lookup_namespace_uri(prefix).map(str::to_owned);
                    (Some(local), ns)
                }
                None => (None, None),
            };
            parts.push(Part { element, namespace });
        }
        map.insert(name.to_owned(), parts);
    }
    map
}

fn parse_port_types(root: &Node<'_, '_>) -> HashMap<String, HashMap<String, PortOp>> {
    let mut map = HashMap::new();
    for port_type in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "portType")
    {
        let Some(name) = port_type.attribute("name") else {
            continue;
        };
        let mut operations = HashMap::new();
        for op in port_type
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "operation")
        {
            let Some(op_name) = op.attribute("name") else {
                continue;
            };
            let input_message = op
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "input")
                .and_then(|input| input.attribute("message"))
                .map(local_name);
            operations.insert(op_name.to_owned(), PortOp { input_message });
        }
        map.insert(name.to_owned(), operations);
    }
    map
}

fn parse_bindings(root: &Node<'_, '_>) -> HashMap<String, Binding> {
    let mut map = HashMap::new();
    for binding_node in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "binding")
    {
        let Some(name) = binding_node.attribute("name") else {
            continue;
        };
        let port_type = binding_node.attribute("type").map(local_name);
        let mut operations = Vec::new();
        for op in binding_node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "operation")
        {
            let Some(op_name) = op.attribute("name") else {
                continue;
            };
            let soap_action = op
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "operation")
                .and_then(|n| n.attribute("soapAction"))
                .unwrap_or_default()
                .to_owned();
            operations.push(BindingOp {
                name: op_name.to_owned(),
                soap_action,
            });
        }
        map.insert(
            name.to_owned(),
            Binding {
                name: name.to_owned(),
                port_type,
                operations,
            },
        );
    }
    map
}

fn parse_services(root: &Node<'_, '_>) -> Vec<Service> {
    let mut services = Vec::new();
    for service_node in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "service")
    {
        let name = service_node
            .attribute("name")
            .unwrap_or("Service")
            .to_owned();
        let mut ports = Vec::new();
        for port in service_node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "port")
        {
            let binding = port.attribute("binding").map(local_name);
            let endpoint = port
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "address")
                .and_then(|n| n.attribute("location"))
                .map(str::to_owned);
            ports.push(Port { binding, endpoint });
        }
        services.push(Service { name, ports });
    }
    services
}

// ── Inline schema ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
struct ElementDef {
    name: String,
    type_name: Option<String>,
    ref_name: Option<String>,
    children: Vec<ElementDef>,
    doc: String,
}

#[derive(Debug, Clone, Default)]
struct SchemaIndex {
    elements: HashMap<String, ElementDef>,
    complex_types: HashMap<String, ElementDef>,
}

fn parse_schema(root: &Node<'_, '_>) -> SchemaIndex {
    let mut index = SchemaIndex::default();
    for types in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "types")
    {
        for schema in types
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "schema")
        {
            for child in schema.children().filter(Node::is_element) {
                match child.tag_name().name() {
                    "element" => {
                        if let Some(def) = parse_element_def(child, 0)
                            && !def.name.is_empty()
                        {
                            index.elements.insert(def.name.clone(), def);
                        }
                    }
                    "complexType" => {
                        if let Some(name) = child.attribute("name") {
                            let mut def = ElementDef {
                                name: name.to_owned(),
                                ..ElementDef::default()
                            };
                            collect_child_elements(child, 0, &mut def.children);
                            def.doc = documentation(child);
                            index.complex_types.insert(name.to_owned(), def);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    index
}

fn parse_element_def(node: Node<'_, '_>, depth: usize) -> Option<ElementDef> {
    let name = node
        .attribute("name")
        .map(|name| sanitize_xml_name(&local_name(name)))
        .unwrap_or_default();
    let ref_name = node.attribute("ref").map(local_name);
    let type_name = node.attribute("type").map(local_name);
    let mut def = ElementDef {
        name,
        type_name,
        ref_name,
        children: Vec::new(),
        doc: documentation(node),
    };
    if depth < MAX_SCHEMA_DEPTH {
        for child in node
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "complexType")
        {
            collect_child_elements(child, depth + 1, &mut def.children);
        }
    }
    Some(def)
}

fn collect_child_elements(node: Node<'_, '_>, depth: usize, out: &mut Vec<ElementDef>) {
    if depth >= MAX_SCHEMA_DEPTH {
        return;
    }
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "element" => {
                if let Some(def) = parse_element_def(child, depth)
                    && (!def.name.is_empty() || def.ref_name.is_some())
                {
                    out.push(def);
                }
            }
            "sequence" | "all" | "choice" | "complexContent" | "simpleContent" | "extension"
            | "restriction" => collect_child_elements(child, depth + 1, out),
            "any" | "annotation" | "attribute" | "attributeGroup" | "group" => {}
            _ => {}
        }
    }
}

fn documentation(node: Node<'_, '_>) -> String {
    let mut doc = String::new();
    let Some(annotation) = node
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "annotation")
    else {
        return doc;
    };
    for descendant in annotation.descendants().filter(Node::is_element) {
        if descendant.tag_name().name() != "documentation" {
            continue;
        }
        let text = descendant.text().unwrap_or_default().trim();
        if !text.is_empty() {
            if !doc.is_empty() {
                doc.push(' ');
            }
            doc.push_str(text);
        }
    }
    doc
}

fn sanitize_xml_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (i, ch) in name.chars().enumerate() {
        let valid = ch.is_ascii_alphanumeric()
            || matches!(ch, '_' | '-' | '.')
            || (!ch.is_ascii() && ch.is_alphanumeric());
        if valid && (i > 0 || !ch.is_ascii_digit()) {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "element".to_owned()
    } else {
        out
    }
}

// ── Requests ──────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn collect_binding_requests(
    collection_id: &str,
    group_id: Option<&str>,
    endpoint: Option<&str>,
    bindings: &HashMap<String, Binding>,
    port_types: &HashMap<String, HashMap<String, PortOp>>,
    messages: &HashMap<String, Vec<Part>>,
    schema: &SchemaIndex,
    target_ns: &str,
    warnings: &mut Vec<String>,
) -> Vec<SavedRequest> {
    let mut requests = Vec::new();
    for binding in bindings.values() {
        let port_ops = binding
            .port_type
            .as_ref()
            .and_then(|name| port_types.get(name));
        for op in &binding.operations {
            let port_op = port_ops.and_then(|ops| ops.get(&op.name));
            let (element_name, namespace) =
                operation_element(&op.name, port_op, messages, target_ns);
            let req = build_request(
                collection_id,
                group_id,
                i64::try_from(requests.len()).unwrap_or(i64::MAX),
                &op.name,
                &op.soap_action,
                endpoint.unwrap_or_default(),
                &element_name,
                &namespace,
                schema,
            );
            requests.push(req);
        }
        if binding.operations.is_empty()
            && let Some(port_ops) = port_ops
        {
            for (name, port_op) in port_ops {
                let (element_name, namespace) =
                    operation_element(name, Some(port_op), messages, target_ns);
                let req = build_request(
                    collection_id,
                    group_id,
                    i64::try_from(requests.len()).unwrap_or(i64::MAX),
                    name,
                    "",
                    endpoint.unwrap_or_default(),
                    &element_name,
                    &namespace,
                    schema,
                );
                requests.push(req);
            }
        }
    }
    if requests.is_empty() && !bindings.is_empty() {
        warnings.push("the WSDL bindings have no operations to import".to_owned());
    }
    requests
}

fn collect_port_type_requests(
    collection_id: &str,
    group_id: Option<&str>,
    endpoint: Option<&str>,
    port_types: &HashMap<String, HashMap<String, PortOp>>,
    messages: &HashMap<String, Vec<Part>>,
    schema: &SchemaIndex,
    target_ns: &str,
) -> Vec<SavedRequest> {
    let mut requests = Vec::new();
    for operations in port_types.values() {
        for (name, port_op) in operations {
            let (element_name, namespace) =
                operation_element(name, Some(port_op), messages, target_ns);
            requests.push(build_request(
                collection_id,
                group_id,
                i64::try_from(requests.len()).unwrap_or(i64::MAX),
                name,
                "",
                endpoint.unwrap_or_default(),
                &element_name,
                &namespace,
                schema,
            ));
        }
    }
    requests
}

fn operation_element(
    op_name: &str,
    port_op: Option<&PortOp>,
    messages: &HashMap<String, Vec<Part>>,
    target_ns: &str,
) -> (String, String) {
    let fallback = (sanitize_xml_name(op_name), target_ns.to_owned());
    let Some(input) = port_op.and_then(|op| op.input_message.as_ref()) else {
        return fallback;
    };
    let Some(parts) = messages.get(input) else {
        return fallback;
    };
    let Some(part) = parts.iter().find(|part| part.element.is_some()) else {
        return fallback;
    };
    let element = part
        .element
        .as_ref()
        .map_or_else(|| fallback.0.clone(), |name| sanitize_xml_name(name));
    let namespace = part
        .namespace
        .as_ref()
        .filter(|ns| !ns.is_empty())
        .cloned()
        .unwrap_or_else(|| target_ns.to_owned());
    (element, namespace)
}

#[allow(clippy::too_many_arguments)]
fn build_request(
    collection_id: &str,
    group_id: Option<&str>,
    sort_order: i64,
    name: &str,
    soap_action: &str,
    endpoint: &str,
    element_name: &str,
    namespace: &str,
    schema: &SchemaIndex,
) -> SavedRequest {
    let mut req = SavedRequest::new_in_group(
        collection_id.to_owned(),
        group_id.map(str::to_owned),
        name.to_owned(),
        sort_order,
    );
    req.method = HttpMethod::Post;
    endpoint.clone_into(&mut req.url);
    req.headers = vec![
        super::common::key_value("Content-Type", "text/xml; charset=utf-8", true),
        super::common::key_value("SOAPAction", &format!("\"{soap_action}\""), true),
    ];
    req.body_type = BodyType::Text;
    req.body = envelope(element_name, namespace, schema);
    req
}

fn envelope(element_name: &str, namespace: &str, schema: &SchemaIndex) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    out.push_str(&format!(
        "<soap:Envelope xmlns:soap=\"{SOAP_ENVELOPE_NS}\">\n"
    ));
    out.push_str("  <soap:Header>\n");
    out.push_str("    <!-- Optional header elements -->\n");
    out.push_str("  </soap:Header>\n");
    out.push_str("  <soap:Body>\n");
    let attr = if namespace.is_empty() {
        String::new()
    } else {
        format!(" xmlns=\"{}\"", xml_escape(namespace))
    };
    let children = schema_children_for(element_name, schema);
    out.push_str(&format!("    <{element_name}{attr}>\n"));
    let mut stack = HashSet::new();
    for child in &children {
        render_element(child, schema, 3, &mut stack, &mut out);
    }
    out.push_str(&format!("    </{element_name}>\n"));
    out.push_str("  </soap:Body>\n");
    out.push_str("</soap:Envelope>\n");
    out
}

fn schema_children_for(element_name: &str, schema: &SchemaIndex) -> Vec<ElementDef> {
    let Some(def) = schema.elements.get(element_name) else {
        return Vec::new();
    };
    children_of_def(def, schema, &mut HashSet::new(), 0)
}

fn children_of_def(
    def: &ElementDef,
    schema: &SchemaIndex,
    stack: &mut HashSet<String>,
    depth: usize,
) -> Vec<ElementDef> {
    if depth >= MAX_SCHEMA_DEPTH {
        return Vec::new();
    }
    if !def.children.is_empty() {
        return def.children.clone();
    }
    if let Some(type_name) = &def.type_name {
        if !stack.insert(type_name.clone()) {
            return Vec::new();
        }
        let children = schema
            .complex_types
            .get(type_name)
            .map(|complex| children_of_def(complex, schema, stack, depth + 1))
            .unwrap_or_default();
        stack.remove(type_name);
        return children;
    }
    if let Some(ref_name) = &def.ref_name {
        if !stack.insert(ref_name.clone()) {
            return Vec::new();
        }
        let children = schema
            .elements
            .get(ref_name)
            .map(|target| children_of_def(target, schema, stack, depth + 1))
            .unwrap_or_default();
        stack.remove(ref_name);
        return children;
    }
    Vec::new()
}

/// The children of `def`, and the type or element name to keep on `stack`
/// while they are rendered, so recursive schemas stop at the first repeat.
fn children_for_render(
    def: &ElementDef,
    schema: &SchemaIndex,
    stack: &mut HashSet<String>,
    depth: usize,
) -> (Vec<ElementDef>, Option<String>) {
    if depth >= MAX_SCHEMA_DEPTH {
        return (Vec::new(), None);
    }
    if !def.children.is_empty() {
        return (def.children.clone(), None);
    }
    if let Some(type_name) = &def.type_name {
        if !stack.insert(type_name.clone()) {
            return (Vec::new(), None);
        }
        let children = schema
            .complex_types
            .get(type_name)
            .map(|complex| children_of_def(complex, schema, stack, depth + 1))
            .unwrap_or_default();
        return (children, Some(type_name.clone()));
    }
    if let Some(ref_name) = &def.ref_name {
        if !stack.insert(ref_name.clone()) {
            return (Vec::new(), None);
        }
        let children = schema
            .elements
            .get(ref_name)
            .map(|target| children_of_def(target, schema, stack, depth + 1))
            .unwrap_or_default();
        return (children, Some(ref_name.clone()));
    }
    (Vec::new(), None)
}

fn render_element(
    def: &ElementDef,
    schema: &SchemaIndex,
    depth: usize,
    stack: &mut HashSet<String>,
    out: &mut String,
) {
    if depth > MAX_SCHEMA_DEPTH {
        return;
    }
    let indent = "  ".repeat(depth);
    if !def.doc.is_empty() {
        let doc = def.doc.replace("--", "- -");
        out.push_str(&format!("{indent}<!-- {} -->\n", xml_escape(&doc)));
    }
    let name = if def.name.is_empty() {
        def.ref_name
            .as_deref()
            .map_or_else(|| "element".to_owned(), sanitize_xml_name)
    } else {
        def.name.clone()
    };
    let (children, pushed) = children_for_render(def, schema, stack, 0);
    if children.is_empty() {
        out.push_str(&format!("{indent}<{name}>value</{name}>\n"));
    } else {
        out.push_str(&format!("{indent}<{name}>\n"));
        for child in &children {
            render_element(child, schema, depth + 1, stack, out);
        }
        out.push_str(&format!("{indent}</{name}>\n"));
    }
    if let Some(key) = pushed {
        stack.remove(&key);
    }
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_operations_become_soap_requests() {
        let outcome = import(include_str!("../../tests/fixtures/wsdl-calculator.wsdl")).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let ic = &outcome.collections[0];
        assert_eq!(ic.collection.name, "CalculatorService");
        assert!(ic.requests.is_empty());
        let [folder] = ic.groups.as_slice() else {
            panic!("expected one service folder: {:?}", ic.groups);
        };
        assert_eq!(folder.name, "CalculatorService");
        assert_eq!(folder.requests.len(), 2);

        let add = &folder.requests[0];
        assert_eq!(add.name, "Add");
        assert_eq!(add.method, HttpMethod::Post);
        assert_eq!(add.url, "http://example.com/calculator");
        assert_eq!(
            add.headers
                .iter()
                .map(|h| (h.key.as_str(), h.value.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Content-Type", "text/xml; charset=utf-8"),
                ("SOAPAction", "\"http://example.com/calculator/Add\""),
            ]
        );
        assert_eq!(add.body_type, BodyType::Text);
        assert!(
            add.body
                .starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>")
        );
        assert!(
            add.body.contains(
                "<soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\">"
            )
        );
        assert!(add.body.contains("<soap:Header>"));
        assert!(
            add.body
                .contains("<Add xmlns=\"http://example.com/calculator\">")
        );
        assert!(add.body.contains("<!-- First number -->"));
        assert!(add.body.contains("<a>value</a>"));
        assert!(add.body.contains("<b>value</b>"));
        assert!(add.body.ends_with("</soap:Envelope>\n"));

        let subtract = &folder.requests[1];
        assert_eq!(subtract.name, "Subtract");
        assert!(subtract.body.contains("<left>value</left>"));
        assert!(subtract.body.contains("<right>value</right>"));
        assert!(
            subtract.body.contains("SOAPAction") || subtract.headers[1].value.contains("/Subtract")
        );
    }

    #[test]
    fn recursive_schema_types_terminate() {
        let xml = r#"<?xml version="1.0"?>
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/"
             xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/"
             xmlns:xsd="http://www.w3.org/2001/XMLSchema"
             xmlns:tns="urn:tree"
             targetNamespace="urn:tree" name="Tree">
  <types>
    <xsd:schema targetNamespace="urn:tree">
      <xsd:element name="Grow" type="tns:NodeType"/>
      <xsd:complexType name="NodeType">
        <xsd:sequence>
          <xsd:element name="child" type="tns:NodeType" minOccurs="0"/>
        </xsd:sequence>
      </xsd:complexType>
    </xsd:schema>
  </types>
  <message name="GrowRequest"><part name="parameters" element="tns:Grow"/></message>
  <portType name="TreePort"><operation name="Grow"><input message="tns:GrowRequest"/></operation></portType>
  <binding name="TreeBinding" type="tns:TreePort">
    <soap:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="Grow"><soap:operation soapAction="urn:grow"/></operation>
  </binding>
  <service name="TreeService">
    <port name="TreePort" binding="tns:TreeBinding"><soap:address location="http://example.com/tree"/></port>
  </service>
</definitions>"#;
        let outcome = import(xml).unwrap();
        let req = &outcome.collections[0].groups[0].requests[0];
        assert!(req.body.contains("<Grow xmlns=\"urn:tree\">"));
        assert!(req.body.contains("<child>"));
        assert!(
            req.body.contains("<child>value</child>"),
            "recursion stops: {}",
            req.body
        );
        assert!(req.body.ends_with("</soap:Envelope>\n"));
    }

    #[test]
    fn a_document_without_a_service_still_imports_its_operations() {
        let xml = r#"<definitions xmlns="http://schemas.xmlsoap.org/wsdl/"
             xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/"
             xmlns:tns="urn:ping" targetNamespace="urn:ping">
  <portType name="PingPort"><operation name="Ping"><input message="tns:In"/></operation></portType>
  <binding name="PingBinding" type="tns:PingPort">
    <soap:binding transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="Ping"><soap:operation soapAction="urn:ping"/></operation>
  </binding>
  <service name="PingService"><port name="P" binding="tns:PingBinding">
    <soap:address location="http://example.com/ping"/>
  </port></service>
</definitions>"#;
        let outcome = import(xml).unwrap();
        let req = &outcome.collections[0].groups[0].requests[0];
        assert_eq!(req.name, "Ping");
        assert_eq!(req.url, "http://example.com/ping");
        assert!(req.body.contains("<Ping xmlns=\"urn:ping\">"));
    }
}
