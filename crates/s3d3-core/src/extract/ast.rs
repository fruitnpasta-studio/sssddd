use tree_sitter::{Language, Node, Parser};

use crate::error::{Result, S3d3Error};
use crate::extract::normalize_literal;
use crate::model::{ExtractedEdge, ExtractedSymbol};

#[derive(Debug, Clone, Default)]
pub struct AstExtraction {
    pub symbols: Vec<ExtractedSymbol>,
    pub edges: Vec<ExtractedEdge>,
    pub parse_had_error: bool,
}

fn make_edge(
    src_file: &str,
    src_symbol: &str,
    dst_symbol: &str,
    relation: &str,
    confidence: &str,
    confidence_score: f64,
    line_start: usize,
) -> ExtractedEdge {
    ExtractedEdge {
        src_file: src_file.to_string(),
        src_symbol: src_symbol.to_string(),
        dst_file: String::new(),
        dst_symbol: dst_symbol.to_string(),
        relation: relation.to_string(),
        confidence: confidence.to_string(),
        confidence_score,
        line_start,
    }
}

/// Filter ubiquitous stdlib/builtin call targets so `god_nodes` is never polluted.
pub fn is_builtin_callee(lang: &str, name: &str) -> bool {
    let base = name
        .rsplit("::")
        .next()
        .unwrap_or(name)
        .rsplit('.')
        .next()
        .unwrap_or(name)
        .trim();
    if base.is_empty() || base.len() <= 1 {
        return true;
    }
    match lang {
        "rust" => matches!(
            base,
            "Some"
                | "None"
                | "Ok"
                | "Err"
                | "println"
                | "eprintln"
                | "print"
                | "eprint"
                | "format"
                | "write"
                | "writeln"
                | "vec"
                | "panic"
                | "assert"
                | "assert_eq"
                | "assert_ne"
                | "dbg"
                | "todo"
                | "unimplemented"
                | "unreachable"
                | "len"
                | "is_empty"
                | "push"
                | "pop"
                | "insert"
                | "remove"
                | "get"
                | "get_mut"
                | "contains"
                | "contains_key"
                | "entry"
                | "or_default"
                | "or_insert"
                | "or_insert_with"
                | "clone"
                | "to_string"
                | "to_owned"
                | "to_vec"
                | "into"
                | "from"
                | "try_from"
                | "try_into"
                | "as_str"
                | "as_ref"
                | "as_deref"
                | "as_slice"
                | "as_bytes"
                | "as_mut"
                | "unwrap"
                | "unwrap_or"
                | "unwrap_or_else"
                | "unwrap_or_default"
                | "expect"
                | "ok"
                | "err"
                | "is_some"
                | "is_none"
                | "is_ok"
                | "is_err"
                | "map"
                | "map_err"
                | "and_then"
                | "or_else"
                | "filter"
                | "filter_map"
                | "flat_map"
                | "flatten"
                | "fold"
                | "iter"
                | "iter_mut"
                | "into_iter"
                | "collect"
                | "enumerate"
                | "zip"
                | "any"
                | "all"
                | "find"
                | "position"
                | "count"
                | "sum"
                | "max"
                | "min"
                | "sort"
                | "sort_by"
                | "sort_by_key"
                | "dedup"
                | "retain"
                | "extend"
                | "clear"
                | "trim"
                | "trim_start"
                | "trim_end"
                | "split"
                | "split_once"
                | "rsplit"
                | "rsplit_once"
                | "lines"
                | "chars"
                | "bytes"
                | "starts_with"
                | "ends_with"
                | "replace"
                | "join"
                | "strip_prefix"
                | "strip_suffix"
                | "to_ascii_lowercase"
                | "to_lowercase"
                | "to_uppercase"
                | "parse"
                | "default"
                | "new"
                | "with_capacity"
                | "drop"
                | "display"
                | "exists"
                | "is_file"
                | "is_dir"
                | "parent"
                | "extension"
                | "file_name"
                | "file_stem"
                | "canonicalize"
                | "read_to_string"
                | "execute"
                | "execute_batch"
                | "prepare"
                | "query_row"
                | "query_map"
                | "optional"
                | "commit"
                | "rollback"
                | "last_insert_rowid"
                | "params"
                | "json"
                | "to_value"
                | "from_str"
                | "from_slice"
                | "to_string_pretty"
                | "now"
                | "elapsed"
                | "as_millis"
                | "as_secs"
                | "as_nanos"
                | "duration_since"
                | "copied"
                | "cloned"
                | "next"
                | "take"
                | "rev"
                | "first"
                | "last"
                | "keys"
                | "values"
                | "sort_unstable"
                | "min_by"
                | "max_by"
                | "clamp"
        ),
        "python" => matches!(
            base,
            "print"
                | "len"
                | "range"
                | "enumerate"
                | "zip"
                | "map"
                | "filter"
                | "list"
                | "dict"
                | "set"
                | "tuple"
                | "str"
                | "int"
                | "float"
                | "bool"
                | "isinstance"
                | "issubclass"
                | "hasattr"
                | "getattr"
                | "setattr"
                | "append"
                | "extend"
                | "insert"
                | "pop"
                | "remove"
                | "clear"
                | "get"
                | "items"
                | "keys"
                | "values"
                | "update"
                | "join"
                | "split"
                | "strip"
                | "lstrip"
                | "rstrip"
                | "replace"
                | "lower"
                | "upper"
                | "startswith"
                | "endswith"
                | "format"
                | "sorted"
                | "sum"
                | "min"
                | "max"
                | "abs"
                | "any"
                | "all"
                | "open"
                | "super"
                | "type"
                | "id"
                | "repr"
                | "next"
                | "iter"
                | "reversed"
        ),
        "ts" => matches!(
            base,
            "console"
                | "log"
                | "warn"
                | "error"
                | "info"
                | "debug"
                | "push"
                | "pop"
                | "shift"
                | "unshift"
                | "splice"
                | "slice"
                | "map"
                | "filter"
                | "reduce"
                | "forEach"
                | "find"
                | "findIndex"
                | "some"
                | "every"
                | "includes"
                | "indexOf"
                | "join"
                | "split"
                | "trim"
                | "replace"
                | "toLowerCase"
                | "toUpperCase"
                | "startsWith"
                | "endsWith"
                | "substring"
                | "keys"
                | "values"
                | "entries"
                | "assign"
                | "stringify"
                | "parse"
                | "resolve"
                | "reject"
                | "then"
                | "catch"
                | "finally"
                | "fetch"
                | "setTimeout"
                | "clearTimeout"
                | "setInterval"
                | "clearInterval"
                | "getElementById"
                | "querySelector"
                | "querySelectorAll"
                | "addEventListener"
                | "Number"
                | "String"
                | "Boolean"
                | "Array"
                | "Object"
                | "JSON"
                | "Math"
                | "Date"
                | "Promise"
                | "Error"
                | "Map"
                | "Set"
        ),
        "gdscript" => matches!(
            base,
            "print"
                | "prints"
                | "printt"
                | "printerr"
                | "push_error"
                | "push_warning"
                | "str"
                | "int"
                | "float"
                | "bool"
                | "len"
                | "size"
                | "empty"
                | "is_empty"
                | "append"
                | "push_back"
                | "pop_back"
                | "insert"
                | "erase"
                | "remove_at"
                | "clear"
                | "has"
                | "get"
                | "keys"
                | "values"
                | "find"
                | "clamp"
                | "lerp"
                | "min"
                | "max"
                | "abs"
                | "floor"
                | "ceil"
                | "round"
                | "randf"
                | "randi"
                | "range"
                | "is_instance_valid"
                | "queue_free"
                | "free"
                | "emit_signal"
                | "connect"
                | "disconnect"
                | "get_node"
                | "get_tree"
                | "get_parent"
                | "add_child"
                | "remove_child"
                | "duplicate"
                | "preload"
                | "load"
        ),
        _ => false,
    }
}

fn parse_with(lang: Language, source: &str, label: &str) -> Result<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&lang)
        .map_err(|e| S3d3Error::InvalidInput(format!("failed to load {label} grammar: {e}")))?;
    parser
        .parse(source, None)
        .ok_or_else(|| S3d3Error::InvalidInput(format!("failed to parse {label} source")))
}

fn node_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or("")
}

fn make_symbol(
    rel_path: &str,
    name: &str,
    qualified_name: &str,
    kind: &str,
    literal_value: Option<String>,
    node: Node<'_>,
) -> ExtractedSymbol {
    ExtractedSymbol {
        file_path: rel_path.to_string(),
        name: name.to_string(),
        qualified_name: qualified_name.to_string(),
        kind: kind.to_string(),
        literal_value,
        line_start: node.start_position().row + 1,
        line_end: node.end_position().row + 1,
        byte_start: node.start_byte(),
        byte_end: node.end_byte(),
    }
}

fn is_upper_const_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && name.chars().any(|c| c.is_ascii_uppercase())
}

fn extract_scalar_literal(node: Node<'_>, source: &str) -> Option<String> {
    match node.kind() {
        "integer_literal"
        | "float_literal"
        | "integer"
        | "float"
        | "number"
        | "boolean_literal"
        | "true"
        | "false"
        | "string_literal"
        | "raw_string_literal"
        | "string" => {
            let text = node_text(node, source);
            if text.is_empty() {
                None
            } else {
                Some(normalize_literal(text))
            }
        }
        "unary_expression" | "unary_operator" => {
            let raw = node_text(node, source).trim();
            if raw.starts_with('-') || raw.starts_with('+') {
                // Ensure the inner operand is a simple literal (not a call or binary op)
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if let Some(inner) = extract_scalar_literal(child, source) {
                        if inner.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                            let sign = if raw.starts_with('-') { "-" } else { "" };
                            return Some(format!("{sign}{inner}"));
                        }
                    }
                }
            }
            None
        }
        "as_expression" | "type_assertion" | "satisfies_expression" => {
            node.named_child(0)
                .and_then(|inner| extract_scalar_literal(inner, source))
        }
        _ => None,
    }
}

// --- Rust ---

pub fn extract_rust(rel_path: &str, source: &str) -> Result<Vec<ExtractedSymbol>> {
    Ok(extract_rust_full(rel_path, source)?.symbols)
}

pub fn extract_rust_full(rel_path: &str, source: &str) -> Result<AstExtraction> {
    let tree = parse_with(tree_sitter_rust::LANGUAGE.into(), source, "rust")?;
    let mut symbols = Vec::new();
    let mut edges = Vec::new();
    let root = tree.root_node();
    walk_rust(rel_path, source, root, None, &mut symbols, &mut edges);
    Ok(AstExtraction {
        symbols,
        edges,
        parse_had_error: root.has_error(),
    })
}

fn walk_rust(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    scope: Option<&str>,
    symbols: &mut Vec<ExtractedSymbol>,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "use_declaration" => {
                if let Some(arg) = child.child_by_field_name("argument") {
                    let line = child.start_position().row + 1;
                    let mut paths = Vec::new();
                    expand_rust_use(arg, source, "", &mut paths);
                    for p in paths {
                        edges.push(make_edge(
                            rel_path,
                            scope.unwrap_or(""),
                            &p,
                            "imports",
                            "EXTRACTED",
                            1.0,
                            line,
                        ));
                    }
                }
            }
            "const_item" | "static_item" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    let lit = child
                        .child_by_field_name("value")
                        .and_then(|v| extract_scalar_literal(v, source));
                    symbols.push(make_symbol(rel_path, name, &qname, "const", lit, child));
                }
            }
            "function_item" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "func", None, child));
                    if let Some(body) = child.child_by_field_name("body") {
                        collect_rust_calls(rel_path, source, body, &qname, edges);
                    }
                }
            }
            "struct_item" | "trait_item" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "class", None, child));
                }
            }
            "enum_item" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "enum", None, child));
                }
            }
            "impl_item" => {
                let type_name = child
                    .child_by_field_name("type")
                    .map(|t| clean_rust_type_name(node_text(t, source)));
                if let (Some(trait_node), Some(tname)) =
                    (child.child_by_field_name("trait"), type_name.as_deref())
                {
                    let trait_name = clean_rust_type_name(node_text(trait_node, source));
                    if !trait_name.is_empty() {
                        edges.push(make_edge(
                            rel_path,
                            tname,
                            &trait_name,
                            "implements",
                            "EXTRACTED",
                            1.0,
                            child.start_position().row + 1,
                        ));
                    }
                }
                if let Some(body) = child.child_by_field_name("body") {
                    walk_rust(rel_path, source, body, type_name.as_deref(), symbols, edges);
                }
            }
            "mod_item" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    if child.child_by_field_name("body").is_none() {
                        let mod_name = node_text(name_node, source);
                        if !mod_name.is_empty() {
                            edges.push(make_edge(
                                rel_path,
                                scope.unwrap_or(""),
                                &format!("self::{mod_name}"),
                                "imports",
                                "EXTRACTED",
                                1.0,
                                child.start_position().row + 1,
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn expand_rust_use(node: Node<'_>, source: &str, prefix: &str, out: &mut Vec<String>) {
    match node.kind() {
        "scoped_identifier" | "identifier" | "crate" | "self" | "super" => {
            let txt = node_text(node, source).trim();
            if !txt.is_empty() {
                let full = if prefix.is_empty() {
                    txt.to_string()
                } else if txt == "self" {
                    prefix.to_string()
                } else {
                    format!("{prefix}::{txt}")
                };
                out.push(full);
            }
        }
        "use_as_clause" => {
            if let Some(path) = node.child_by_field_name("path") {
                expand_rust_use(path, source, prefix, out);
            }
        }
        "scoped_use_list" => {
            let next_prefix = match node.child_by_field_name("path") {
                Some(p) => {
                    let ptxt = node_text(p, source).trim();
                    if prefix.is_empty() {
                        ptxt.to_string()
                    } else {
                        format!("{prefix}::{ptxt}")
                    }
                }
                None => prefix.to_string(),
            };
            if let Some(list) = node.child_by_field_name("list") {
                expand_rust_use(list, source, &next_prefix, out);
            }
        }
        "use_list" => {
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                expand_rust_use(ch, source, prefix, out);
            }
        }
        "use_wildcard" => {
            if !prefix.is_empty() {
                out.push(prefix.to_string());
            } else if let Some(p) = node.named_child(0) {
                out.push(node_text(p, source).trim().to_string());
            }
        }
        _ => {}
    }
}

fn collect_rust_calls(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    src_symbol: &str,
    edges: &mut Vec<ExtractedEdge>,
) {
    if node.kind() == "call_expression" {
        if let Some(func) = node.child_by_field_name("function") {
            let raw = match func.kind() {
                "field_expression" => func
                    .child_by_field_name("field")
                    .map(|f| node_text(f, source).to_string())
                    .unwrap_or_default(),
                "scoped_identifier" | "identifier" => node_text(func, source).to_string(),
                _ => String::new(),
            };
            let cleaned = raw.split('<').next().unwrap_or(&raw).trim();
            if !cleaned.is_empty() && !is_builtin_callee("rust", cleaned) {
                edges.push(make_edge(
                    rel_path,
                    src_symbol,
                    cleaned,
                    "calls",
                    "INFERRED",
                    0.85,
                    node.start_position().row + 1,
                ));
            }
        }
    }
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        collect_rust_calls(rel_path, source, ch, src_symbol, edges);
    }
}

fn clean_rust_type_name(raw: &str) -> String {
    raw.split('<').next().unwrap_or(raw).trim().to_string()
}

// --- Python ---

pub fn extract_python(rel_path: &str, source: &str) -> Result<Vec<ExtractedSymbol>> {
    Ok(extract_python_full(rel_path, source)?.symbols)
}

pub fn extract_python_full(rel_path: &str, source: &str) -> Result<AstExtraction> {
    let tree = parse_with(tree_sitter_python::LANGUAGE.into(), source, "python")?;
    let mut symbols = Vec::new();
    let mut edges = Vec::new();
    let root = tree.root_node();
    walk_python(rel_path, source, root, None, &mut symbols, &mut edges);
    Ok(AstExtraction {
        symbols,
        edges,
        parse_had_error: root.has_error(),
    })
}

fn walk_python(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    scope: Option<&str>,
    symbols: &mut Vec<ExtractedSymbol>,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let target = if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition").unwrap_or(child)
        } else {
            child
        };
        match target.kind() {
            "import_statement" => {
                let line = target.start_position().row + 1;
                let mut cur = target.walk();
                for sub in target.named_children(&mut cur) {
                    let mod_name = match sub.kind() {
                        "aliased_import" => sub
                            .child_by_field_name("name")
                            .map(|n| node_text(n, source)),
                        _ => Some(node_text(sub, source)),
                    };
                    if let Some(m) = mod_name.map(str::trim).filter(|s| !s.is_empty()) {
                        edges.push(make_edge(
                            rel_path,
                            scope.unwrap_or(""),
                            m,
                            "imports",
                            "EXTRACTED",
                            1.0,
                            line,
                        ));
                    }
                }
            }
            "import_from_statement" => {
                let line = target.start_position().row + 1;
                if let Some(mod_node) = target.child_by_field_name("module_name") {
                    let m = node_text(mod_node, source).trim();
                    if !m.is_empty() {
                        edges.push(make_edge(
                            rel_path,
                            scope.unwrap_or(""),
                            m,
                            "imports",
                            "EXTRACTED",
                            1.0,
                            line,
                        ));
                    }
                }
            }
            "expression_statement" => {
                let mut inner_cur = target.walk();
                for inner in target.named_children(&mut inner_cur) {
                    if inner.kind() == "assignment" {
                        extract_python_assignment(rel_path, source, inner, scope, symbols);
                    }
                }
            }
            "assignment" => {
                extract_python_assignment(rel_path, source, target, scope, symbols);
            }
            "function_definition" => {
                if let Some(name_node) = target.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "func", None, child));
                    if let Some(body) = target.child_by_field_name("body") {
                        collect_python_calls(rel_path, source, body, &qname, edges);
                    }
                }
            }
            "class_definition" => {
                if let Some(name_node) = target.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "class", None, child));
                    if let Some(supers) = target.child_by_field_name("superclasses") {
                        let line = target.start_position().row + 1;
                        let mut scur = supers.walk();
                        for base in supers.named_children(&mut scur) {
                            let bname = node_text(base, source).trim();
                            if !bname.is_empty() && bname != "object" {
                                edges.push(make_edge(
                                    rel_path,
                                    &qname,
                                    bname,
                                    "extends",
                                    "EXTRACTED",
                                    1.0,
                                    line,
                                ));
                            }
                        }
                    }
                    if let Some(body) = target.child_by_field_name("body") {
                        walk_python(rel_path, source, body, Some(&qname), symbols, edges);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_python_calls(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    src_symbol: &str,
    edges: &mut Vec<ExtractedEdge>,
) {
    if node.kind() == "call" {
        if let Some(func) = node.child_by_field_name("function") {
            let raw = match func.kind() {
                "attribute" => func
                    .child_by_field_name("attribute")
                    .map(|a| node_text(a, source).to_string())
                    .unwrap_or_default(),
                "identifier" => node_text(func, source).to_string(),
                _ => String::new(),
            };
            let cleaned = raw.trim();
            if !cleaned.is_empty() && !is_builtin_callee("python", cleaned) {
                edges.push(make_edge(
                    rel_path,
                    src_symbol,
                    cleaned,
                    "calls",
                    "INFERRED",
                    0.85,
                    node.start_position().row + 1,
                ));
            }
        }
    }
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        collect_python_calls(rel_path, source, ch, src_symbol, edges);
    }
}

fn extract_python_assignment(
    rel_path: &str,
    source: &str,
    assign: Node<'_>,
    scope: Option<&str>,
    symbols: &mut Vec<ExtractedSymbol>,
) {
    let Some(left) = assign.child_by_field_name("left") else {
        return;
    };
    if left.kind() != "identifier" {
        return;
    }
    let name = node_text(left, source);
    let qname = qualify(scope, name);
    let kind = if is_upper_const_name(name) {
        "const"
    } else {
        "var"
    };
    let lit = assign
        .child_by_field_name("right")
        .and_then(|r| extract_scalar_literal(r, source));
    symbols.push(make_symbol(rel_path, name, &qname, kind, lit, assign));
}

// --- TypeScript / JavaScript / TSX / JSX ---

pub fn extract_typescript(
    rel_path: &str,
    source: &str,
    tsx: bool,
) -> Result<Vec<ExtractedSymbol>> {
    Ok(extract_typescript_full(rel_path, source, tsx)?.symbols)
}

pub fn extract_typescript_full(
    rel_path: &str,
    source: &str,
    tsx: bool,
) -> Result<AstExtraction> {
    let lang: Language = if tsx {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    } else {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
    };
    let tree = parse_with(lang, source, "typescript")?;
    let mut symbols = Vec::new();
    let mut edges = Vec::new();
    let root = tree.root_node();
    walk_ts(rel_path, source, root, None, &mut symbols, &mut edges);
    Ok(AstExtraction {
        symbols,
        edges,
        parse_had_error: root.has_error(),
    })
}

fn walk_ts(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    scope: Option<&str>,
    symbols: &mut Vec<ExtractedSymbol>,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let target = if child.kind() == "export_statement" {
            child
                .child_by_field_name("declaration")
                .or_else(|| child.named_child(0))
                .unwrap_or(child)
        } else {
            child
        };
        match target.kind() {
            "import_statement" => {
                if let Some(src_node) = target.child_by_field_name("source") {
                    let mod_path = normalize_literal(node_text(src_node, source));
                    if !mod_path.is_empty() {
                        edges.push(make_edge(
                            rel_path,
                            scope.unwrap_or(""),
                            &mod_path,
                            "imports",
                            "EXTRACTED",
                            1.0,
                            target.start_position().row + 1,
                        ));
                    }
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let raw_decl = node_text(target, source).trim_start();
                let kind = if raw_decl.starts_with("const ") {
                    "const"
                } else {
                    "var"
                };
                let mut dcur = target.walk();
                for sub in target.named_children(&mut dcur) {
                    if sub.kind() == "variable_declarator" {
                        if let Some(name_node) = sub.child_by_field_name("name") {
                            if name_node.kind() == "identifier" {
                                let name = node_text(name_node, source);
                                let qname = qualify(scope, name);
                                let lit = sub
                                    .child_by_field_name("value")
                                    .and_then(|v| extract_scalar_literal(v, source));
                                symbols.push(make_symbol(
                                    rel_path, name, &qname, kind, lit, target,
                                ));
                                if let Some(val) = sub.child_by_field_name("value") {
                                    collect_ts_calls(rel_path, source, val, &qname, edges);
                                }
                            }
                        }
                    }
                }
            }
            "function_declaration" => {
                if let Some(name_node) = target.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "func", None, child));
                    if let Some(body) = target.child_by_field_name("body") {
                        collect_ts_calls(rel_path, source, body, &qname, edges);
                    }
                }
            }
            "enum_declaration" => {
                if let Some(name_node) = target.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "enum", None, child));
                }
            }
            "interface_declaration" | "type_alias_declaration" => {
                if let Some(name_node) = target.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "class", None, child));
                }
            }
            "class_declaration" => {
                if let Some(name_node) = target.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "class", None, child));
                    collect_ts_heritage(rel_path, source, target, &qname, edges);
                    if let Some(body) = target.child_by_field_name("body") {
                        walk_ts_class_body(rel_path, source, body, &qname, symbols, edges);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_ts_heritage(
    rel_path: &str,
    source: &str,
    class_node: Node<'_>,
    class_name: &str,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut cur = class_node.walk();
    for ch in class_node.named_children(&mut cur) {
        if ch.kind() == "class_heritage" {
            let mut hcur = ch.walk();
            for clause in ch.named_children(&mut hcur) {
                let rel = if clause.kind() == "implements_clause" {
                    "implements"
                } else {
                    "extends"
                };
                let mut ccur = clause.walk();
                for target in clause.named_children(&mut ccur) {
                    let txt = node_text(target, source)
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !txt.is_empty() {
                        edges.push(make_edge(
                            rel_path,
                            class_name,
                            txt,
                            rel,
                            "EXTRACTED",
                            1.0,
                            target.start_position().row + 1,
                        ));
                    }
                }
            }
        }
    }
}

fn collect_ts_calls(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    src_symbol: &str,
    edges: &mut Vec<ExtractedEdge>,
) {
    if node.kind() == "call_expression" {
        if let Some(func) = node.child_by_field_name("function") {
            let raw = match func.kind() {
                "member_expression" => func
                    .child_by_field_name("property")
                    .map(|p| node_text(p, source).to_string())
                    .unwrap_or_default(),
                "identifier" => node_text(func, source).to_string(),
                _ => String::new(),
            };
            let cleaned = raw.trim();
            if !cleaned.is_empty() && !is_builtin_callee("ts", cleaned) {
                edges.push(make_edge(
                    rel_path,
                    src_symbol,
                    cleaned,
                    "calls",
                    "INFERRED",
                    0.85,
                    node.start_position().row + 1,
                ));
            }
        }
    }
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        collect_ts_calls(rel_path, source, ch, src_symbol, edges);
    }
}

fn walk_ts_class_body(
    rel_path: &str,
    source: &str,
    body: Node<'_>,
    class_name: &str,
    symbols: &mut Vec<ExtractedSymbol>,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut cursor = body.walk();
    for member in body.named_children(&mut cursor) {
        match member.kind() {
            "method_definition" => {
                if let Some(name_node) = member.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(Some(class_name), name);
                    symbols.push(make_symbol(rel_path, name, &qname, "func", None, member));
                    if let Some(mbody) = member.child_by_field_name("body") {
                        collect_ts_calls(rel_path, source, mbody, &qname, edges);
                    }
                }
            }
            "public_field_definition" | "field_definition" => {
                if let Some(name_node) = member.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(Some(class_name), name);
                    let lit = member
                        .child_by_field_name("value")
                        .and_then(|v| extract_scalar_literal(v, source));
                    symbols.push(make_symbol(rel_path, name, &qname, "var", lit, member));
                }
            }
            _ => {}
        }
    }
}

// --- GDScript ---

pub fn extract_gdscript(rel_path: &str, source: &str) -> Result<Vec<ExtractedSymbol>> {
    Ok(extract_gdscript_full(rel_path, source)?.symbols)
}

pub fn extract_gdscript_full(rel_path: &str, source: &str) -> Result<AstExtraction> {
    let tree = parse_with(tree_sitter_gdscript::LANGUAGE.into(), source, "gdscript")?;
    let mut symbols = Vec::new();
    let mut edges = Vec::new();
    let root = tree.root_node();
    walk_gdscript(rel_path, source, root, None, &mut symbols, &mut edges);
    Ok(AstExtraction {
        symbols,
        edges,
        parse_had_error: root.has_error(),
    })
}

fn walk_gdscript(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    scope: Option<&str>,
    symbols: &mut Vec<ExtractedSymbol>,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "extends_statement" => {
                let raw = node_text(child, source)
                    .trim_start_matches("extends")
                    .trim();
                let cleaned = normalize_literal(raw);
                if !cleaned.is_empty() {
                    edges.push(make_edge(
                        rel_path,
                        scope.unwrap_or(""),
                        &cleaned,
                        "extends",
                        "EXTRACTED",
                        1.0,
                        child.start_position().row + 1,
                    ));
                }
            }
            "const_statement" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    let lit = child
                        .child_by_field_name("value")
                        .and_then(|v| extract_scalar_literal(v, source));
                    symbols.push(make_symbol(rel_path, name, &qname, "const", lit, child));
                    if let Some(val) = child.child_by_field_name("value") {
                        collect_gd_calls(rel_path, source, val, &qname, edges);
                    }
                }
            }
            "variable_statement" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    let lit = child
                        .child_by_field_name("value")
                        .and_then(|v| extract_scalar_literal(v, source));
                    symbols.push(make_symbol(rel_path, name, &qname, "var", lit, child));
                    if let Some(val) = child.child_by_field_name("value") {
                        collect_gd_calls(rel_path, source, val, &qname, edges);
                    }
                }
            }
            "function_definition" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "func", None, child));
                    if let Some(body) = child.child_by_field_name("body") {
                        collect_gd_calls(rel_path, source, body, &qname, edges);
                    }
                }
            }
            "enum_definition" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "enum", None, child));
                }
            }
            "class_definition" => {
                if let Some(name_node) = child.child_by_field_name("name") {
                    let name = node_text(name_node, source);
                    let qname = qualify(scope, name);
                    symbols.push(make_symbol(rel_path, name, &qname, "class", None, child));
                    if let Some(body) = child.child_by_field_name("body") {
                        walk_gdscript(rel_path, source, body, Some(&qname), symbols, edges);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_gd_calls(
    rel_path: &str,
    source: &str,
    node: Node<'_>,
    src_symbol: &str,
    edges: &mut Vec<ExtractedEdge>,
) {
    if node.kind() == "call" {
        let callee = node
            .named_child(0)
            .map(|c| node_text(c, source).trim().to_string())
            .unwrap_or_default();
        if callee == "preload" || callee == "load" {
            if let Some(args) = node.child_by_field_name("arguments").or_else(|| node.named_child(1)) {
                if let Some(first_arg) = args.named_child(0) {
                    let path = normalize_literal(node_text(first_arg, source));
                    if !path.is_empty() {
                        edges.push(make_edge(
                            rel_path,
                            src_symbol,
                            &path,
                            "imports",
                            "EXTRACTED",
                            1.0,
                            node.start_position().row + 1,
                        ));
                    }
                }
            }
        } else if !callee.is_empty() && !is_builtin_callee("gdscript", &callee) {
            edges.push(make_edge(
                rel_path,
                src_symbol,
                &callee,
                "calls",
                "INFERRED",
                0.85,
                node.start_position().row + 1,
            ));
        }
    }
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        collect_gd_calls(rel_path, source, ch, src_symbol, edges);
    }
}

fn qualify(scope: Option<&str>, name: &str) -> String {
    match scope {
        Some(s) if !s.is_empty() => format!("{s}.{name}"),
        _ => name.to_string(),
    }
}
