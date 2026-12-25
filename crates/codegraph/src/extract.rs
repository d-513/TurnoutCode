//! Native tree-sitter symbol and reference extraction for 11 languages:
//! Rust, TypeScript/TSX, JavaScript/JSX, Python, Go, Java, C, C++, C#, Ruby, PHP.
//!
//! Resilient to syntax errors (essential for uncommitted working-tree overlays): tree-sitter's
//! error-recovered CST is always walked and any syntax error is recorded as a non-fatal warning.

use crate::filter::{detect_language, is_test_file};
use crate::types::{
    FileExtraction, GraphEdgeRow, SymbolNode, UnresolvedRef, file_node_id, symbol_node_id,
};
use std::collections::HashSet;
use tree_sitter::{Language, Node, Parser};
use turnout_protocol::codegraph::EdgeProvenance;

/// Return the compiled tree-sitter grammar for a language identifier.
pub fn grammar_for(language: &str) -> Option<Language> {
    match language {
        "rust" => Some(tree_sitter_rust::LANGUAGE.into()),
        "typescript" => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        "tsx" => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        "javascript" | "jsx" => Some(tree_sitter_javascript::LANGUAGE.into()),
        "python" => Some(tree_sitter_python::LANGUAGE.into()),
        "go" => Some(tree_sitter_go::LANGUAGE.into()),
        "java" => Some(tree_sitter_java::LANGUAGE.into()),
        "c" => Some(tree_sitter_c::LANGUAGE.into()),
        "cpp" => Some(tree_sitter_cpp::LANGUAGE.into()),
        "csharp" => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        "ruby" => Some(tree_sitter_ruby::LANGUAGE.into()),
        "php" => Some(tree_sitter_php::LANGUAGE_PHP.into()),
        _ => None,
    }
}

/// Supported language names.
pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "rust",
    "typescript",
    "tsx",
    "javascript",
    "jsx",
    "python",
    "go",
    "java",
    "c",
    "cpp",
    "csharp",
    "ruby",
    "php",
];

/// Extract symbols, local containment edges, and unresolved cross-file references from one source file.
pub fn extract_file(
    file_path: &str,
    content: &str,
    language_hint: Option<&str>,
) -> anyhow::Result<FileExtraction> {
    let language = language_hint
        .or_else(|| detect_language(file_path))
        .ok_or_else(|| anyhow::anyhow!("unsupported language for {file_path}"))?;
    let grammar = grammar_for(language)
        .ok_or_else(|| anyhow::anyhow!("no tree-sitter grammar for {language}"))?;

    let mut parser = Parser::new();
    parser.set_language(&grammar)?;
    let tree = parser
        .parse(content, None)
        .ok_or_else(|| anyhow::anyhow!("tree-sitter returned no tree for {file_path}"))?;

    let root = tree.root_node();
    let mut warnings = Vec::new();
    if root.has_error() {
        warnings.push("partial syntax error in file; extracted best-effort symbols".to_owned());
    }

    let total_lines = content.lines().count().max(1) as u32;
    let file_id = file_node_id(file_path);
    let file_is_test = is_test_file(file_path);
    let file_name = file_path.rsplit('/').next().unwrap_or(file_path).to_owned();

    let file_node = SymbolNode {
        id: file_id.clone(),
        file_path: file_path.to_owned(),
        language: language.to_owned(),
        kind: "file".to_owned(),
        name: file_name,
        qualified_name: file_path.to_owned(),
        start_line: 1,
        end_line: total_lines,
        start_col: 0,
        end_col: 0,
        visibility: None,
        is_exported: true,
        is_async: false,
        is_test: file_is_test,
        signature: None,
        docstring: None,
    };

    let mut ctx = ExtractCtx {
        file_path,
        language,
        src: content.as_bytes(),
        file_is_test,
        nodes: vec![file_node],
        local_edges: Vec::new(),
        unresolved_refs: Vec::new(),
        warnings,
        scope_stack: vec![Scope {
            id: file_id,
            name: String::new(),
            is_test_scope: file_is_test,
        }],
        seen_ids: HashSet::new(),
    };
    ctx.seen_ids.insert(file_node_id(file_path));

    match language {
        "rust" => ctx.walk_rust(root),
        "typescript" | "tsx" | "javascript" | "jsx" => ctx.walk_tsjs(root, false),
        "python" => ctx.walk_python(root),
        "go" => ctx.walk_go(root),
        "java" => ctx.walk_java(root),
        "c" | "cpp" => ctx.walk_ccpp(root),
        "csharp" => ctx.walk_csharp(root),
        "ruby" => ctx.walk_ruby(root),
        "php" => ctx.walk_php(root),
        _ => {}
    }

    // Deduplicate local edges and unresolved refs cleanly.
    let mut seen_edges = HashSet::new();
    ctx.local_edges
        .retain(|e| seen_edges.insert((e.source_id.clone(), e.target_id.clone(), e.kind.clone())));
    let mut seen_refs = HashSet::new();
    ctx.unresolved_refs.retain(|r| {
        seen_refs.insert((
            r.from_id.clone(),
            r.kind.clone(),
            r.target_name.clone(),
            r.qualifier.clone(),
            r.line,
        ))
    });

    Ok(FileExtraction {
        file_path: file_path.to_owned(),
        language: language.to_owned(),
        nodes: ctx.nodes,
        local_edges: ctx.local_edges,
        unresolved_refs: ctx.unresolved_refs,
        warnings: ctx.warnings,
    })
}

struct Scope {
    id: String,
    name: String,
    is_test_scope: bool,
}

struct ExtractCtx<'a> {
    file_path: &'a str,
    language: &'a str,
    src: &'a [u8],
    file_is_test: bool,
    nodes: Vec<SymbolNode>,
    local_edges: Vec<GraphEdgeRow>,
    unresolved_refs: Vec<UnresolvedRef>,
    warnings: Vec<String>,
    scope_stack: Vec<Scope>,
    seen_ids: HashSet<String>,
}

impl<'a> ExtractCtx<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    fn current_scope(&self) -> &Scope {
        self.scope_stack
            .last()
            .expect("root file scope always present")
    }

    fn qualified(&self, name: &str) -> String {
        let sep = match self.language {
            "rust" | "cpp" | "ruby" | "php" => "::",
            _ => ".",
        };
        let parts: Vec<&str> = self
            .scope_stack
            .iter()
            .filter(|s| !s.name.is_empty())
            .map(|s| s.name.as_str())
            .chain(std::iter::once(name))
            .collect();
        parts.join(sep)
    }

    fn signature_line(&self, node: Node<'_>) -> Option<String> {
        let raw = self.text(node);
        let first = raw.lines().next()?.trim();
        // Trim opening brace/body suffix for concise signatures.
        let cleaned = first
            .split('{')
            .next()
            .unwrap_or(first)
            .trim()
            .trim_end_matches(':')
            .trim();
        if cleaned.is_empty() {
            None
        } else if cleaned.len() > 220 {
            Some(format!("{}…", &cleaned[..220]))
        } else {
            Some(cleaned.to_owned())
        }
    }

    fn preceding_doc(&self, node: Node<'_>) -> Option<String> {
        let mut docs = Vec::new();
        let mut cur = node.prev_sibling();
        while let Some(sib) = cur {
            let k = sib.kind();
            if k.contains("comment") {
                let t = self.text(sib).trim();
                let cleaned = t
                    .trim_start_matches("///")
                    .trim_start_matches("//!")
                    .trim_start_matches("//")
                    .trim_start_matches("/**")
                    .trim_start_matches("/*")
                    .trim_end_matches("*/")
                    .trim_start_matches('#')
                    .trim();
                if !cleaned.is_empty() {
                    docs.push(cleaned.to_owned());
                }
                cur = sib.prev_sibling();
            } else if matches!(
                k,
                "attribute_item"
                    | "decorator"
                    | "annotation"
                    | "marker_annotation"
                    | "attribute_list"
            ) {
                // Keep scanning past attributes/decorators to capture doc comments above them!
                cur = sib.prev_sibling();
            } else {
                break;
            }
        }
        if docs.is_empty() {
            return None;
        }
        docs.reverse();
        let joined = docs.join("\n");
        if joined.len() > 600 {
            Some(format!("{}…", &joined[..600]))
        } else {
            Some(joined)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_symbol(
        &mut self,
        node: Node<'_>,
        kind: &str,
        name: String,
        visibility: Option<String>,
        is_exported: bool,
        is_async: bool,
        is_test: bool,
        docstring: Option<String>,
    ) -> String {
        let start = node.start_position();
        let end = node.end_position();
        let start_line = start.row as u32 + 1;
        let end_line = end.row as u32 + 1;
        let qn = self.qualified(&name);
        let mut id = symbol_node_id(self.file_path, kind, &qn, start_line);
        if !self.seen_ids.insert(id.clone()) {
            // Disambiguate rare same-line duplicates with column.
            id = symbol_node_id(
                self.file_path,
                kind,
                &format!("{qn}@{}", start.column),
                start_line,
            );
            self.seen_ids.insert(id.clone());
        }
        let parent_id = self.current_scope().id.clone();
        let effective_test = is_test || self.current_scope().is_test_scope;
        self.nodes.push(SymbolNode {
            id: id.clone(),
            file_path: self.file_path.to_owned(),
            language: self.language.to_owned(),
            kind: kind.to_owned(),
            name,
            qualified_name: qn,
            start_line,
            end_line,
            start_col: start.column as u32,
            end_col: end.column as u32,
            visibility,
            is_exported,
            is_async,
            is_test: effective_test,
            signature: self.signature_line(node),
            docstring: docstring.or_else(|| self.preceding_doc(node)),
        });
        self.local_edges.push(GraphEdgeRow {
            source_id: parent_id,
            target_id: id.clone(),
            kind: "contains".to_owned(),
            provenance: EdgeProvenance::TreeSitter,
            line: Some(start_line),
        });
        id
    }

    fn push_ref(&mut self, kind: &str, target: &str, qualifier: Option<String>, line: u32) {
        let t = target.trim();
        if t.is_empty() || t.len() > 240 {
            return;
        }
        if is_noise_callee(t) {
            return;
        }
        self.unresolved_refs.push(UnresolvedRef {
            from_id: self.current_scope().id.clone(),
            kind: kind.to_owned(),
            target_name: t.to_owned(),
            qualifier: qualifier.filter(|q| !q.is_empty() && q != "self" && q != "this"),
            line,
        });
    }

    fn with_scope<F: FnOnce(&mut Self)>(&mut self, id: String, name: String, is_test: bool, f: F) {
        let inherit_test = is_test || self.current_scope().is_test_scope;
        self.scope_stack.push(Scope {
            id,
            name,
            is_test_scope: inherit_test,
        });
        f(self);
        self.scope_stack.pop();
    }

    // -----------------------------------------------------------------------
    // Rust
    // -----------------------------------------------------------------------
    fn walk_rust(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "function_item" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let vis = self.rust_visibility(child);
                    let is_pub = vis.is_some();
                    let is_async = self.has_token(child, "async");
                    let is_test = self.rust_has_test_attr(child) || name.starts_with("test_");
                    let in_type = self.scope_stack.len() > 1
                        && self
                            .current_scope()
                            .name
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_uppercase());
                    let kind = if in_type { "method" } else { "function" };
                    let id = self.push_symbol(
                        child,
                        kind,
                        name.clone(),
                        vis,
                        is_pub,
                        is_async,
                        is_test,
                        None,
                    );
                    self.extract_rust_attrs(child, &id);
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(id, name, is_test, |s| s.walk_rust_body(body));
                    }
                }
                "struct_item" | "enum_item" | "trait_item" | "union_item" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let vis = self.rust_visibility(child);
                    let is_pub = vis.is_some();
                    let kind = match child.kind() {
                        "struct_item" | "union_item" => "struct",
                        "enum_item" => "enum",
                        "trait_item" => "trait",
                        _ => "struct",
                    };
                    let id = self.push_symbol(
                        child,
                        kind,
                        name.clone(),
                        vis,
                        is_pub,
                        false,
                        false,
                        None,
                    );
                    self.extract_rust_attrs(child, &id);
                    if child.kind() == "trait_item" {
                        // Supertraits (`trait Foo: Bar + Baz`).
                        self.with_scope(id.clone(), name.clone(), false, |s| {
                            s.extract_rust_trait_bounds(child);
                            if let Some(body) = child.child_by_field_name("body") {
                                s.walk_rust(body);
                            }
                        });
                    }
                }
                "impl_item" => {
                    let type_name = child
                        .child_by_field_name("type")
                        .map(|n| clean_generic_type(self.text(n)))
                        .unwrap_or_default();
                    let trait_name = child
                        .child_by_field_name("trait")
                        .map(|n| clean_generic_type(self.text(n)));
                    let line = child.start_position().row as u32 + 1;
                    // Link to existing struct/enum in this file if already declared, else attach to current scope.
                    let owner_id = self
                        .nodes
                        .iter()
                        .find(|n| {
                            matches!(n.kind.as_str(), "struct" | "enum") && n.name == type_name
                        })
                        .map(|n| n.id.clone())
                        .unwrap_or_else(|| self.current_scope().id.clone());
                    if let Some(tr) = &trait_name
                        && !tr.is_empty()
                    {
                        self.unresolved_refs.push(UnresolvedRef {
                            from_id: owner_id.clone(),
                            kind: "implements".to_owned(),
                            target_name: tr.clone(),
                            qualifier: None,
                            line,
                        });
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(owner_id, type_name, false, |s| s.walk_rust(body));
                    }
                }
                "mod_item" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let vis = self.rust_visibility(child);
                    let is_pub = vis.is_some();
                    let is_test =
                        name == "tests" || name == "test" || self.rust_has_cfg_test(child);
                    let id = self.push_symbol(
                        child,
                        "module",
                        name.clone(),
                        vis,
                        is_pub,
                        false,
                        is_test,
                        None,
                    );
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(id, name, is_test, |s| s.walk_rust(body));
                    } else {
                        // External module declaration `mod foo;` -> imports reference.
                        self.push_ref(
                            "imports",
                            &name,
                            None,
                            child.start_position().row as u32 + 1,
                        );
                    }
                }
                "const_item" | "static_item" | "type_item" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let vis = self.rust_visibility(child);
                    let is_pub = vis.is_some();
                    let kind = if child.kind() == "type_item" {
                        "type_alias"
                    } else {
                        "constant"
                    };
                    let _ = self.push_symbol(child, kind, name, vis, is_pub, false, false, None);
                }
                "use_declaration" => {
                    let text = self
                        .text(child)
                        .trim()
                        .trim_start_matches("pub ")
                        .trim_start_matches("use ")
                        .trim_end_matches(';')
                        .trim()
                        .to_owned();
                    let line = child.start_position().row as u32 + 1;
                    for path in expand_rust_use(&text) {
                        self.push_ref("imports", &path, None, line);
                    }
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_rust(child);
                    }
                }
            }
        }
    }

    fn walk_rust_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "call_expression" => {
                    if let Some(func) = child.child_by_field_name("function") {
                        let line = child.start_position().row as u32 + 1;
                        let (target, qual) = self.rust_callee(func);
                        self.push_ref("calls", &target, qual, line);
                    }
                    self.walk_rust_body(child);
                }
                "macro_invocation" => {
                    if let Some(mac) = child.child_by_field_name("macro") {
                        let name = self.text(mac);
                        if !matches!(
                            name,
                            "format"
                                | "vec"
                                | "println"
                                | "eprintln"
                                | "assert"
                                | "assert_eq"
                                | "assert_ne"
                                | "debug_assert"
                                | "todo"
                                | "unimplemented"
                                | "unreachable"
                                | "panic"
                                | "matches"
                                | "write"
                                | "writeln"
                                | "include_str"
                                | "env"
                        ) {
                            self.push_ref(
                                "calls",
                                name,
                                None,
                                child.start_position().row as u32 + 1,
                            );
                        }
                    }
                    self.extract_rust_macro_calls(child);
                }
                "struct_expression" => {
                    if let Some(name) = child.child_by_field_name("name") {
                        let ty = clean_generic_type(self.text(name));
                        self.push_ref(
                            "instantiates",
                            &ty,
                            None,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_rust_body(child);
                }
                "function_item" => {
                    // Nested helper function inside another function.
                    self.walk_rust(node);
                    return;
                }
                _ => self.walk_rust_body(child),
            }
        }
    }

    /// Scan Rust `macro_invocation` token trees (like `assert!(handle_login("a"))`) for `ident(`
    /// call patterns so test assertions link cleanly to the functions they test.
    fn extract_rust_macro_calls(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for (i, ch) in children.iter().enumerate() {
            if ch.kind() == "token_tree" {
                self.extract_rust_macro_calls(*ch);
            } else if ch.kind() == "identifier"
                && let Some(next) = children.get(i + 1)
                && next.kind() == "token_tree"
                && self.text(*next).starts_with('(')
            {
                let name = self.text(*ch);
                self.push_ref("calls", name, None, ch.start_position().row as u32 + 1);
            }
        }
    }

    fn rust_callee(&self, func: Node<'_>) -> (String, Option<String>) {
        match func.kind() {
            "field_expression" => {
                let field = func
                    .child_by_field_name("field")
                    .map(|n| self.text(n).to_owned())
                    .unwrap_or_default();
                let value = func
                    .child_by_field_name("value")
                    .map(|n| clean_generic_type(self.text(n)));
                (field, value)
            }
            "scoped_identifier" => {
                let full = self.text(func);
                let cleaned = full.split("::<").next().unwrap_or(full);
                if let Some((q, name)) = cleaned.rsplit_once("::") {
                    (name.to_owned(), Some(q.to_owned()))
                } else {
                    (cleaned.to_owned(), None)
                }
            }
            "generic_function" => {
                if let Some(inner) = func.child_by_field_name("function") {
                    self.rust_callee(inner)
                } else {
                    (clean_generic_type(self.text(func)), None)
                }
            }
            _ => (clean_generic_type(self.text(func)), None),
        }
    }

    fn rust_visibility(&self, node: Node<'_>) -> Option<String> {
        let mut cursor = node.walk();
        for c in node.children(&mut cursor) {
            if c.kind() == "visibility_modifier" {
                return Some(self.text(c).trim().to_owned());
            }
        }
        None
    }

    fn rust_has_test_attr(&self, node: Node<'_>) -> bool {
        let mut cur = node.prev_sibling();
        while let Some(sib) = cur {
            if sib.kind() == "attribute_item" {
                let t = self.text(sib);
                if t.contains("test]") || t.contains("::test") || t.contains("rstest") {
                    return true;
                }
                cur = sib.prev_sibling();
            } else if sib.kind().contains("comment") {
                cur = sib.prev_sibling();
            } else {
                break;
            }
        }
        false
    }

    fn rust_has_cfg_test(&self, node: Node<'_>) -> bool {
        let mut cur = node.prev_sibling();
        while let Some(sib) = cur {
            if sib.kind() == "attribute_item" {
                if self.text(sib).contains("cfg(test)") {
                    return true;
                }
                cur = sib.prev_sibling();
            } else if sib.kind().contains("comment") {
                cur = sib.prev_sibling();
            } else {
                break;
            }
        }
        false
    }

    fn extract_rust_attrs(&mut self, node: Node<'_>, symbol_id: &str) {
        let mut cur = node.prev_sibling();
        while let Some(sib) = cur {
            if sib.kind() == "attribute_item" {
                let t = self.text(sib).trim();
                if let Some(inner) = t.strip_prefix("#[").and_then(|s| s.strip_suffix(']')) {
                    let attr_name = inner.split('(').next().unwrap_or(inner).trim();
                    if !matches!(
                        attr_name,
                        "allow" | "deny" | "warn" | "cfg" | "doc" | "inline" | "must_use" | "test"
                    ) {
                        self.unresolved_refs.push(UnresolvedRef {
                            from_id: symbol_id.to_owned(),
                            kind: "decorates".to_owned(),
                            target_name: attr_name.to_owned(),
                            qualifier: None,
                            line: sib.start_position().row as u32 + 1,
                        });
                    }
                }
                cur = sib.prev_sibling();
            } else if sib.kind().contains("comment") {
                cur = sib.prev_sibling();
            } else {
                break;
            }
        }
    }

    fn extract_rust_trait_bounds(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for c in node.children(&mut cursor) {
            if c.kind() == "trait_bounds" {
                let mut bc = c.walk();
                for b in c.named_children(&mut bc) {
                    let ty = clean_generic_type(self.text(b));
                    if !ty.is_empty()
                        && !matches!(
                            ty.as_str(),
                            "Send" | "Sync" | "Sized" | "Clone" | "Debug" | "Copy"
                        )
                    {
                        self.push_ref("extends", &ty, None, b.start_position().row as u32 + 1);
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // TypeScript / TSX / JavaScript / JSX
    // -----------------------------------------------------------------------
    fn walk_tsjs(&mut self, node: Node<'_>, exported: bool) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "export_statement" => {
                    self.walk_tsjs(child, true);
                }
                "function_declaration" | "generator_function_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let is_async = self.has_token(child, "async");
                    let is_test = self.file_is_test && name.starts_with("test");
                    let id = self.push_symbol(
                        child,
                        "function",
                        name.clone(),
                        None,
                        exported,
                        is_async,
                        is_test,
                        None,
                    );
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(id, name, is_test, |s| s.walk_tsjs_body(body));
                    }
                }
                "class_declaration" | "abstract_class_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let id = self.push_symbol(
                        child,
                        "class",
                        name.clone(),
                        None,
                        exported,
                        false,
                        false,
                        None,
                    );
                    self.with_scope(id, name, false, |s| {
                        s.extract_tsjs_heritage(child);
                        if let Some(body) = child.child_by_field_name("body") {
                            s.walk_tsjs_class_body(body);
                        }
                    });
                }
                "interface_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let id = self.push_symbol(
                        child,
                        "interface",
                        name.clone(),
                        None,
                        exported,
                        false,
                        false,
                        None,
                    );
                    self.with_scope(id, name, false, |s| s.extract_tsjs_heritage(child));
                }
                "type_alias_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let _ = self.push_symbol(
                            child,
                            "type_alias",
                            name,
                            None,
                            exported,
                            false,
                            false,
                            None,
                        );
                    }
                }
                "enum_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let _ = self
                            .push_symbol(child, "enum", name, None, exported, false, false, None);
                    }
                }
                "lexical_declaration" | "variable_declaration" => {
                    self.walk_tsjs_var_decl(child, exported);
                }
                "import_statement" => {
                    if let Some(src) = child.child_by_field_name("source") {
                        let path = unquote(self.text(src));
                        let line = child.start_position().row as u32 + 1;
                        self.push_ref("imports", &path, None, line);
                        // Also capture named imports (`import { foo, bar } from "./mod"`).
                        self.extract_tsjs_import_names(child, &path, line);
                    }
                }
                "expression_statement" => {
                    // Catch top-level `describe("...", () => ...)` / `it(...)` / `test(...)` blocks!
                    self.walk_tsjs_expr_stmt(child);
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_tsjs(child, exported);
                    }
                }
            }
        }
    }

    fn walk_tsjs_var_decl(&mut self, decl: Node<'_>, exported: bool) {
        let mut cursor = decl.walk();
        for child in decl.named_children(&mut cursor) {
            if child.kind() != "variable_declarator" {
                continue;
            }
            let Some(name_node) = child.child_by_field_name("name") else {
                continue;
            };
            if name_node.kind() != "identifier" {
                continue;
            }
            let name = self.text(name_node).to_owned();
            if let Some(val) = child.child_by_field_name("value") {
                match val.kind() {
                    "arrow_function" | "function_expression" | "function" => {
                        let is_async = self.has_token(val, "async");
                        let id = self.push_symbol(
                            child,
                            "function",
                            name.clone(),
                            None,
                            exported,
                            is_async,
                            false,
                            None,
                        );
                        if let Some(body) = val.child_by_field_name("body") {
                            self.with_scope(id, name, false, |s| s.walk_tsjs_body(body));
                        }
                    }
                    _ => {
                        let kind = if decl.kind() == "lexical_declaration"
                            && self.text(decl).trim_start().starts_with("const ")
                        {
                            "constant"
                        } else {
                            "variable"
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            exported,
                            false,
                            false,
                            None,
                        );
                        self.with_scope(id, name, false, |s| s.walk_tsjs_body(val));
                    }
                }
            }
        }
    }

    fn walk_tsjs_class_body(&mut self, body: Node<'_>) {
        let mut cursor = body.walk();
        for child in body.named_children(&mut cursor) {
            if child.kind() == "method_definition" {
                let Some(name_node) = child.child_by_field_name("name") else {
                    continue;
                };
                let name = self.text(name_node).to_owned();
                let is_async = self.has_token(child, "async");
                let vis = self.tsjs_visibility(child);
                let is_exported = vis.as_deref() != Some("private");
                let id = self.push_symbol(
                    child,
                    "method",
                    name.clone(),
                    vis,
                    is_exported,
                    is_async,
                    false,
                    None,
                );
                if let Some(mbody) = child.child_by_field_name("body") {
                    self.with_scope(id, name, false, |s| s.walk_tsjs_body(mbody));
                }
            }
        }
    }

    fn walk_tsjs_expr_stmt(&mut self, stmt: Node<'_>) {
        let Some(expr) = stmt.named_child(0) else {
            return;
        };
        if expr.kind() == "call_expression"
            && let Some(func) = expr.child_by_field_name("function")
        {
            let fname = self.text(func);
            if matches!(fname, "describe" | "it" | "test" | "suite")
                && let Some(args) = expr.child_by_field_name("arguments")
            {
                let label = args
                    .named_child(0)
                    .map(|n| unquote(self.text(n)))
                    .unwrap_or_else(|| fname.to_owned());
                let sym_name = format!("{fname}({label})");
                let id = self.push_symbol(
                    expr,
                    "function",
                    sym_name.clone(),
                    None,
                    false,
                    false,
                    true,
                    None,
                );
                self.with_scope(id, sym_name, true, |s| {
                    let mut ac = args.walk();
                    for a in args.named_children(&mut ac) {
                        s.walk_tsjs_body(a);
                    }
                });
                return;
            }
        }
        self.walk_tsjs_body(stmt);
    }

    fn walk_tsjs_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "call_expression" => {
                    if let Some(func) = child.child_by_field_name("function") {
                        let line = child.start_position().row as u32 + 1;
                        let fname = self.text(func);
                        if matches!(fname, "it" | "test" | "describe")
                            && let Some(args) = child.child_by_field_name("arguments")
                        {
                            let label = args
                                .named_child(0)
                                .map(|n| unquote(self.text(n)))
                                .unwrap_or_else(|| fname.to_owned());
                            let sym_name = format!("{fname}({label})");
                            let id = self.push_symbol(
                                child,
                                "function",
                                sym_name.clone(),
                                None,
                                false,
                                false,
                                true,
                                None,
                            );
                            self.with_scope(id, sym_name, true, |s| s.walk_tsjs_body(args));
                            continue;
                        }
                        let (target, qual) = self.member_callee(func, "object", "property");
                        self.push_ref("calls", &target, qual, line);
                    }
                    self.walk_tsjs_body(child);
                }
                "new_expression" => {
                    if let Some(ctor) = child.child_by_field_name("constructor") {
                        let ty = clean_generic_type(self.text(ctor));
                        self.push_ref(
                            "instantiates",
                            &ty,
                            None,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_tsjs_body(child);
                }
                "jsx_opening_element" | "jsx_self_closing_element" => {
                    if let Some(name) = child.child_by_field_name("name") {
                        let t = self.text(name);
                        // React component references start with uppercase.
                        if t.chars().next().is_some_and(|c| c.is_uppercase()) {
                            self.push_ref(
                                "references",
                                t,
                                None,
                                child.start_position().row as u32 + 1,
                            );
                        }
                    }
                    self.walk_tsjs_body(child);
                }
                _ => self.walk_tsjs_body(child),
            }
        }
    }

    fn extract_tsjs_heritage(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "class_heritage" || child.kind() == "extends_type_clause" {
                let mut hc = child.walk();
                for clause in child.named_children(&mut hc) {
                    let edge_kind = if clause.kind().contains("implements") {
                        "implements"
                    } else {
                        "extends"
                    };
                    let mut cc = clause.walk();
                    for ty in clause.named_children(&mut cc) {
                        let name = clean_generic_type(self.text(ty));
                        if !name.is_empty() {
                            self.push_ref(
                                edge_kind,
                                &name,
                                None,
                                ty.start_position().row as u32 + 1,
                            );
                        }
                    }
                }
            }
        }
    }

    fn extract_tsjs_import_names(&mut self, import_node: Node<'_>, source_path: &str, line: u32) {
        let mut stack = vec![import_node];
        while let Some(n) = stack.pop() {
            if n.kind() == "import_specifier"
                && let Some(name) = n.child_by_field_name("name")
            {
                let sym = self.text(name);
                if !sym.is_empty() {
                    self.push_ref("imports", sym, Some(source_path.to_owned()), line);
                }
            }
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn tsjs_visibility(&self, node: Node<'_>) -> Option<String> {
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            if ch.kind() == "accessibility_modifier" {
                return Some(self.text(ch).trim().to_owned());
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // Python
    // -----------------------------------------------------------------------
    fn walk_python(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "decorated_definition" => {
                    let mut decs = Vec::new();
                    let mut dc = child.walk();
                    for sub in child.named_children(&mut dc) {
                        if sub.kind() == "decorator" {
                            let d = self
                                .text(sub)
                                .trim()
                                .trim_start_matches('@')
                                .split('(')
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_owned();
                            if !d.is_empty() {
                                decs.push((d, sub.start_position().row as u32 + 1));
                            }
                        } else if matches!(sub.kind(), "function_definition" | "class_definition") {
                            let id = self.extract_python_def(sub);
                            if let Some(sym_id) = id {
                                for (d, line) in &decs {
                                    self.unresolved_refs.push(UnresolvedRef {
                                        from_id: sym_id.clone(),
                                        kind: "decorates".to_owned(),
                                        target_name: d.clone(),
                                        qualifier: None,
                                        line: *line,
                                    });
                                }
                            }
                        }
                    }
                }
                "function_definition" | "class_definition" => {
                    let _ = self.extract_python_def(child);
                }
                "import_statement" | "import_from_statement" => {
                    let line = child.start_position().row as u32 + 1;
                    let text = self.text(child).trim();
                    if let Some(rest) = text.strip_prefix("from ") {
                        if let Some((module, imports)) = rest.split_once(" import ") {
                            let mod_name = module.trim();
                            self.push_ref("imports", mod_name, None, line);
                            for item in imports.split(',') {
                                let name = item
                                    .split(" as ")
                                    .next()
                                    .unwrap_or("")
                                    .trim()
                                    .trim_matches(|c| c == '(' || c == ')');
                                if !name.is_empty() && name != "*" {
                                    self.push_ref("imports", name, Some(mod_name.to_owned()), line);
                                }
                            }
                        }
                    } else if let Some(rest) = text.strip_prefix("import ") {
                        for item in rest.split(',') {
                            let name = item.split(" as ").next().unwrap_or("").trim();
                            if !name.is_empty() {
                                self.push_ref("imports", name, None, line);
                            }
                        }
                    }
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_python(child);
                    }
                }
            }
        }
    }

    fn extract_python_def(&mut self, node: Node<'_>) -> Option<String> {
        let name_node = node.child_by_field_name("name")?;
        let name = self.text(name_node).to_owned();
        let is_exported = !name.starts_with('_');
        let vis = Some(if is_exported { "public" } else { "private" }.to_owned());
        let body = node.child_by_field_name("body");
        let docstring = body.and_then(|b| self.python_docstring(b));

        if node.kind() == "class_definition" {
            let is_test = name.starts_with("Test");
            let id = self.push_symbol(
                node,
                "class",
                name.clone(),
                vis,
                is_exported,
                false,
                is_test,
                docstring,
            );
            self.with_scope(id.clone(), name, is_test, |s| {
                if let Some(supers) = node.child_by_field_name("superclasses") {
                    let mut sc = supers.walk();
                    for sup in supers.named_children(&mut sc) {
                        let base = s.text(sup).trim();
                        if !base.is_empty() && base != "object" {
                            s.push_ref("extends", base, None, sup.start_position().row as u32 + 1);
                        }
                    }
                }
                if let Some(b) = body {
                    s.walk_python(b);
                }
            });
            Some(id)
        } else {
            let is_async = self.text(node).trim_start().starts_with("async ");
            let in_class = self.scope_stack.len() > 1;
            let kind = if in_class { "method" } else { "function" };
            let is_test = name.starts_with("test_");
            let id = self.push_symbol(
                node,
                kind,
                name.clone(),
                vis,
                is_exported,
                is_async,
                is_test,
                docstring,
            );
            if let Some(b) = body {
                self.with_scope(id.clone(), name, is_test, |s| s.walk_python_body(b));
            }
            Some(id)
        }
    }

    fn python_docstring(&self, body: Node<'_>) -> Option<String> {
        let first = body.named_child(0)?;
        if first.kind() == "expression_statement"
            && let Some(s) = first.named_child(0)
            && s.kind() == "string"
        {
            let cleaned = unquote(self.text(s)).trim().to_owned();
            if !cleaned.is_empty() {
                return Some(cleaned.chars().take(600).collect());
            }
        }
        None
    }

    fn walk_python_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "call" => {
                    if let Some(func) = child.child_by_field_name("function") {
                        let line = child.start_position().row as u32 + 1;
                        let (target, qual) = self.member_callee(func, "object", "attribute");
                        self.push_ref("calls", &target, qual, line);
                    }
                    self.walk_python_body(child);
                }
                "function_definition" | "class_definition" => {
                    let _ = self.extract_python_def(child);
                }
                _ => self.walk_python_body(child),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Go
    // -----------------------------------------------------------------------
    fn walk_go(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "function_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let is_exported = name.chars().next().is_some_and(|c| c.is_uppercase());
                    let is_test = name.starts_with("Test")
                        || name.starts_with("Benchmark")
                        || name.starts_with("Example");
                    let id = self.push_symbol(
                        child,
                        "function",
                        name.clone(),
                        None,
                        is_exported,
                        false,
                        is_test,
                        None,
                    );
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(id, name, is_test, |s| s.walk_go_body(body));
                    }
                }
                "method_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let recv = child
                        .child_by_field_name("receiver")
                        .map(|r| extract_go_receiver(self.text(r)))
                        .unwrap_or_default();
                    let is_exported = name.chars().next().is_some_and(|c| c.is_uppercase());
                    let owner_id = self
                        .nodes
                        .iter()
                        .find(|n| n.kind == "struct" && n.name == recv)
                        .map(|n| n.id.clone())
                        .unwrap_or_else(|| self.current_scope().id.clone());
                    self.with_scope(owner_id, recv, false, |s| {
                        let id = s.push_symbol(
                            child,
                            "method",
                            name.clone(),
                            None,
                            is_exported,
                            false,
                            false,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            s.with_scope(id, name, false, |s2| s2.walk_go_body(body));
                        }
                    });
                }
                "type_declaration" => {
                    let mut tc = child.walk();
                    for spec in child.named_children(&mut tc) {
                        if spec.kind() == "type_spec"
                            && let Some(name_node) = spec.child_by_field_name("name")
                        {
                            let name = self.text(name_node).to_owned();
                            let is_exported = name.chars().next().is_some_and(|c| c.is_uppercase());
                            let ty_kind = match spec.child_by_field_name("type").map(|t| t.kind()) {
                                Some("struct_type") => "struct",
                                Some("interface_type") => "interface",
                                _ => "type_alias",
                            };
                            let _ = self.push_symbol(
                                spec,
                                ty_kind,
                                name,
                                None,
                                is_exported,
                                false,
                                false,
                                None,
                            );
                        }
                    }
                }
                "import_declaration" => {
                    let mut stack = vec![child];
                    while let Some(n) = stack.pop() {
                        if n.kind() == "import_spec"
                            && let Some(p) = n.child_by_field_name("path")
                        {
                            let path = unquote(self.text(p));
                            self.push_ref(
                                "imports",
                                &path,
                                None,
                                n.start_position().row as u32 + 1,
                            );
                        }
                        let mut c = n.walk();
                        for ch in n.named_children(&mut c) {
                            stack.push(ch);
                        }
                    }
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_go(child);
                    }
                }
            }
        }
    }

    fn walk_go_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "call_expression"
                && let Some(func) = child.child_by_field_name("function")
            {
                let line = child.start_position().row as u32 + 1;
                let (target, qual) = self.member_callee(func, "operand", "field");
                self.push_ref("calls", &target, qual, line);
            }
            self.walk_go_body(child);
        }
    }

    // -----------------------------------------------------------------------
    // Java
    // -----------------------------------------------------------------------
    fn walk_java(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let kind = match child.kind() {
                        "interface_declaration" => "interface",
                        "enum_declaration" => "enum",
                        _ => "class",
                    };
                    let vis = self.java_visibility(child);
                    let is_exported = vis.as_deref() == Some("public");
                    let id = self.push_symbol(
                        child,
                        kind,
                        name.clone(),
                        vis,
                        is_exported,
                        false,
                        false,
                        None,
                    );
                    self.with_scope(id, name, false, |s| {
                        if let Some(sc) = child.child_by_field_name("superclass") {
                            let base =
                                clean_generic_type(s.text(sc).trim_start_matches("extends").trim());
                            s.push_ref("extends", &base, None, sc.start_position().row as u32 + 1);
                        }
                        if let Some(ifaces) = child.child_by_field_name("interfaces") {
                            for item in s
                                .text(ifaces)
                                .trim_start_matches("implements")
                                .trim_start_matches("extends")
                                .split(',')
                            {
                                let iface = clean_generic_type(item.trim());
                                if !iface.is_empty() {
                                    let ek = if kind == "interface" {
                                        "extends"
                                    } else {
                                        "implements"
                                    };
                                    s.push_ref(
                                        ek,
                                        &iface,
                                        None,
                                        ifaces.start_position().row as u32 + 1,
                                    );
                                }
                            }
                        }
                        if let Some(body) = child.child_by_field_name("body") {
                            s.walk_java(body);
                        }
                    });
                }
                "method_declaration" | "constructor_declaration" => {
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = self.text(name_node).to_owned();
                    let vis = self.java_visibility(child);
                    let is_exported = vis.as_deref() == Some("public");
                    let is_test = self.text(child).contains("@Test");
                    let id = self.push_symbol(
                        child,
                        "method",
                        name.clone(),
                        vis,
                        is_exported,
                        false,
                        is_test,
                        None,
                    );
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(id, name, is_test, |s| s.walk_java_body(body));
                    }
                }
                "import_declaration" => {
                    let t = self
                        .text(child)
                        .trim()
                        .trim_start_matches("import")
                        .trim_start_matches("static")
                        .trim()
                        .trim_end_matches(';')
                        .trim()
                        .to_owned();
                    self.push_ref("imports", &t, None, child.start_position().row as u32 + 1);
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_java(child);
                    }
                }
            }
        }
    }

    fn walk_java_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "method_invocation" => {
                    if let Some(name) = child.child_by_field_name("name") {
                        let target = self.text(name).to_owned();
                        let qual = child
                            .child_by_field_name("object")
                            .map(|o| clean_generic_type(self.text(o)));
                        self.push_ref(
                            "calls",
                            &target,
                            qual,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_java_body(child);
                }
                "object_creation_expression" => {
                    if let Some(ty) = child.child_by_field_name("type") {
                        let name = clean_generic_type(self.text(ty));
                        self.push_ref(
                            "instantiates",
                            &name,
                            None,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_java_body(child);
                }
                _ => self.walk_java_body(child),
            }
        }
    }

    fn java_visibility(&self, node: Node<'_>) -> Option<String> {
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if ch.kind() == "modifiers" {
                let t = self.text(ch);
                for v in ["public", "protected", "private"] {
                    if t.split_whitespace().any(|w| w == v) {
                        return Some(v.to_owned());
                    }
                }
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // C / C++
    // -----------------------------------------------------------------------
    fn walk_ccpp(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "function_definition" => {
                    if let Some(decl) = child.child_by_field_name("declarator")
                        && let Some(name) = self.ccpp_declarator_name(decl)
                    {
                        let is_static = self.text(child).trim_start().starts_with("static ");
                        let is_test = name.starts_with("test_") || name.starts_with("Test");
                        let kind = if self.scope_stack.len() > 1 || name.contains("::") {
                            "method"
                        } else {
                            "function"
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            !is_static,
                            false,
                            is_test,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, is_test, |s| s.walk_ccpp_body(body));
                        }
                    }
                }
                "struct_specifier" | "class_specifier" | "enum_specifier" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let kind = match child.kind() {
                            "class_specifier" => "class",
                            "enum_specifier" => "enum",
                            _ => "struct",
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            true,
                            false,
                            false,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, false, |s| s.walk_ccpp(body));
                        }
                    }
                }
                "namespace_definition" => {
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_owned())
                        .unwrap_or_else(|| "anonymous".to_owned());
                    let id = self.push_symbol(
                        child,
                        "module",
                        name.clone(),
                        None,
                        true,
                        false,
                        false,
                        None,
                    );
                    if let Some(body) = child.child_by_field_name("body") {
                        self.with_scope(id, name, false, |s| s.walk_ccpp(body));
                    }
                }
                "preproc_include" => {
                    if let Some(path) = child.child_by_field_name("path") {
                        let p = unquote(self.text(path).trim_matches(|c| c == '<' || c == '>'));
                        self.push_ref("imports", &p, None, child.start_position().row as u32 + 1);
                    }
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_ccpp(child);
                    }
                }
            }
        }
    }

    fn walk_ccpp_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "call_expression"
                && let Some(func) = child.child_by_field_name("function")
            {
                let (target, qual) = self.member_callee(func, "argument", "field");
                self.push_ref(
                    "calls",
                    &target,
                    qual,
                    child.start_position().row as u32 + 1,
                );
            }
            self.walk_ccpp_body(child);
        }
    }

    fn ccpp_declarator_name(&self, mut node: Node<'_>) -> Option<String> {
        for _ in 0..8 {
            match node.kind() {
                "identifier" | "field_identifier" | "qualified_identifier" | "destructor_name" => {
                    return Some(self.text(node).to_owned());
                }
                _ => {
                    if let Some(inner) = node.child_by_field_name("declarator") {
                        node = inner;
                    } else {
                        break;
                    }
                }
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // C#
    // -----------------------------------------------------------------------
    fn walk_csharp(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "class_declaration"
                | "struct_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let kind = match child.kind() {
                            "struct_declaration" => "struct",
                            "interface_declaration" => "interface",
                            "enum_declaration" => "enum",
                            _ => "class",
                        };
                        let is_pub = self.text(child).contains("public ");
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            is_pub,
                            false,
                            false,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, false, |s| s.walk_csharp(body));
                        }
                    }
                }
                "method_declaration" | "constructor_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let t = self.text(child);
                        let is_pub = t.contains("public ");
                        let is_async = t.contains("async ");
                        let is_test =
                            t.contains("[Fact") || t.contains("[Theory") || t.contains("[Test");
                        let id = self.push_symbol(
                            child,
                            "method",
                            name.clone(),
                            None,
                            is_pub,
                            is_async,
                            is_test,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, is_test, |s| s.walk_csharp_body(body));
                        }
                    }
                }
                "using_directive" => {
                    let t = self
                        .text(child)
                        .trim()
                        .trim_start_matches("using")
                        .trim()
                        .trim_end_matches(';')
                        .trim()
                        .to_owned();
                    self.push_ref("imports", &t, None, child.start_position().row as u32 + 1);
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_csharp(child);
                    }
                }
            }
        }
    }

    fn walk_csharp_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "invocation_expression" => {
                    if let Some(func) = child.child_by_field_name("function") {
                        let (target, qual) = self.member_callee(func, "expression", "name");
                        self.push_ref(
                            "calls",
                            &target,
                            qual,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_csharp_body(child);
                }
                "object_creation_expression" => {
                    if let Some(ty) = child.child_by_field_name("type") {
                        let name = clean_generic_type(self.text(ty));
                        self.push_ref(
                            "instantiates",
                            &name,
                            None,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_csharp_body(child);
                }
                _ => self.walk_csharp_body(child),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Ruby
    // -----------------------------------------------------------------------
    fn walk_ruby(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "class" | "module" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let kind = if child.kind() == "class" {
                            "class"
                        } else {
                            "module"
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            true,
                            false,
                            false,
                            None,
                        );
                        self.with_scope(id, name, false, |s| {
                            if let Some(sup) = child.child_by_field_name("superclass") {
                                let base = s.text(sup).trim_start_matches('<').trim();
                                s.push_ref(
                                    "extends",
                                    base,
                                    None,
                                    sup.start_position().row as u32 + 1,
                                );
                            }
                            if let Some(body) = child.child_by_field_name("body") {
                                s.walk_ruby(body);
                            }
                        });
                    }
                }
                "method" | "singleton_method" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let is_test = name.starts_with("test_");
                        let kind = if self.scope_stack.len() > 1 {
                            "method"
                        } else {
                            "function"
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            true,
                            false,
                            is_test,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, is_test, |s| s.walk_ruby_body(body));
                        }
                    }
                }
                "call" => {
                    if let Some(meth) = child.child_by_field_name("method") {
                        let m = self.text(meth);
                        if matches!(m, "require" | "require_relative" | "include" | "extend")
                            && let Some(args) = child.child_by_field_name("arguments")
                            && let Some(arg0) = args.named_child(0)
                        {
                            let target = unquote(self.text(arg0));
                            let edge_kind = if matches!(m, "include" | "extend") {
                                "implements"
                            } else {
                                "imports"
                            };
                            self.push_ref(
                                edge_kind,
                                &target,
                                None,
                                child.start_position().row as u32 + 1,
                            );
                        }
                    }
                    self.walk_ruby_body(child);
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_ruby(child);
                    }
                }
            }
        }
    }

    fn walk_ruby_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "call"
                && let Some(meth) = child.child_by_field_name("method")
            {
                let target = self.text(meth).to_owned();
                let qual = child
                    .child_by_field_name("receiver")
                    .map(|r| self.text(r).to_owned());
                self.push_ref(
                    "calls",
                    &target,
                    qual,
                    child.start_position().row as u32 + 1,
                );
            }
            self.walk_ruby_body(child);
        }
    }

    // -----------------------------------------------------------------------
    // PHP
    // -----------------------------------------------------------------------
    fn walk_php(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "class_declaration"
                | "interface_declaration"
                | "trait_declaration"
                | "enum_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let kind = match child.kind() {
                            "interface_declaration" => "interface",
                            "trait_declaration" => "trait",
                            "enum_declaration" => "enum",
                            _ => "class",
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            true,
                            false,
                            false,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, false, |s| s.walk_php(body));
                        }
                    }
                }
                "function_definition" | "method_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = self.text(name_node).to_owned();
                        let is_test = name.starts_with("test");
                        let kind = if child.kind() == "method_declaration" {
                            "method"
                        } else {
                            "function"
                        };
                        let id = self.push_symbol(
                            child,
                            kind,
                            name.clone(),
                            None,
                            true,
                            false,
                            is_test,
                            None,
                        );
                        if let Some(body) = child.child_by_field_name("body") {
                            self.with_scope(id, name, is_test, |s| s.walk_php_body(body));
                        }
                    }
                }
                "namespace_use_declaration" => {
                    let t = self
                        .text(child)
                        .trim()
                        .trim_start_matches("use")
                        .trim()
                        .trim_end_matches(';')
                        .trim()
                        .to_owned();
                    self.push_ref("imports", &t, None, child.start_position().row as u32 + 1);
                }
                _ => {
                    if child.named_child_count() > 0 {
                        self.walk_php(child);
                    }
                }
            }
        }
    }

    fn walk_php_body(&mut self, node: Node<'_>) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "function_call_expression" => {
                    if let Some(func) = child.child_by_field_name("function") {
                        let target = self.text(func).to_owned();
                        self.push_ref(
                            "calls",
                            &target,
                            None,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_php_body(child);
                }
                "member_call_expression" | "scoped_call_expression" => {
                    if let Some(name) = child.child_by_field_name("name") {
                        let target = self.text(name).to_owned();
                        let qual = child
                            .child_by_field_name("object")
                            .or_else(|| child.child_by_field_name("scope"))
                            .map(|o| self.text(o).to_owned());
                        self.push_ref(
                            "calls",
                            &target,
                            qual,
                            child.start_position().row as u32 + 1,
                        );
                    }
                    self.walk_php_body(child);
                }
                _ => self.walk_php_body(child),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Shared helpers
    // -----------------------------------------------------------------------
    fn has_token(&self, node: Node<'_>, token: &str) -> bool {
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            if self.text(ch).trim() == token {
                return true;
            }
            if ch.kind() == "function_modifiers"
                && self.text(ch).split_whitespace().any(|w| w == token)
            {
                return true;
            }
        }
        false
    }

    fn member_callee(
        &self,
        func: Node<'_>,
        obj_field: &str,
        prop_field: &str,
    ) -> (String, Option<String>) {
        if let (Some(obj), Some(prop)) = (
            func.child_by_field_name(obj_field),
            func.child_by_field_name(prop_field),
        ) {
            (
                self.text(prop).to_owned(),
                Some(clean_generic_type(self.text(obj))),
            )
        } else {
            let t = self.text(func);
            if let Some((q, name)) = t.rsplit_once("::").or_else(|| t.rsplit_once('.')) {
                (clean_generic_type(name), Some(clean_generic_type(q)))
            } else {
                (clean_generic_type(t), None)
            }
        }
    }
}

fn unquote(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
        .to_owned()
}

fn clean_generic_type(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches('&')
        .trim_start_matches('*')
        .trim();
    let without_generic = trimmed.split('<').next().unwrap_or(trimmed).trim();
    without_generic
        .rsplit("::")
        .next()
        .unwrap_or(without_generic)
        .trim()
        .to_owned()
}

fn extract_go_receiver(raw: &str) -> String {
    let inner = raw.trim().trim_matches(|c| c == '(' || c == ')').trim();
    let ty = inner.split_whitespace().last().unwrap_or(inner);
    ty.trim_start_matches('*')
        .split('[')
        .next()
        .unwrap_or(ty)
        .to_owned()
}

/// Expand `use crate::foo::{bar, baz as b}` into `["crate::foo::bar", "crate::foo::baz"]`.
fn expand_rust_use(raw: &str) -> Vec<String> {
    let cleaned = raw.replace(['\n', '\r', '\t'], " ");
    if let Some((prefix, rest)) = cleaned.split_once('{') {
        let prefix = prefix.trim().trim_end_matches("::");
        let inside = rest.split('}').next().unwrap_or("");
        inside
            .split(',')
            .filter_map(|item| {
                let item = item.split(" as ").next().unwrap_or("").trim();
                if item.is_empty() || item == "*" {
                    None
                } else if item == "self" {
                    Some(prefix.to_owned())
                } else {
                    Some(format!("{prefix}::{item}"))
                }
            })
            .collect()
    } else {
        let path = cleaned.split(" as ").next().unwrap_or("").trim();
        if path.is_empty() || path.ends_with("::*") {
            Vec::new()
        } else {
            vec![path.to_owned()]
        }
    }
}

fn is_noise_callee(name: &str) -> bool {
    matches!(
        name,
        "len"
            | "is_empty"
            | "clone"
            | "to_string"
            | "to_owned"
            | "into"
            | "from"
            | "unwrap"
            | "expect"
            | "ok"
            | "err"
            | "some"
            | "none"
            | "map"
            | "and_then"
            | "unwrap_or"
            | "unwrap_or_default"
            | "unwrap_or_else"
            | "push"
            | "pop"
            | "iter"
            | "into_iter"
            | "collect"
            | "as_str"
            | "as_ref"
            | "as_deref"
            | "fmt"
            | "log"
            | "info"
            | "warn"
            | "error"
            | "debug"
            | "trace"
            | "print"
            | "printf"
            | "println"
            | "append"
            | "str"
            | "int"
            | "float"
            | "bool"
            | "list"
            | "dict"
            | "set"
            | "range"
            | "enumerate"
            | "isinstance"
            | "getattr"
            | "setattr"
            | "forEach"
            | "filter"
            | "reduce"
            | "join"
            | "split"
            | "trim"
            | "slice"
            | "includes"
            | "indexOf"
            | "keys"
            | "values"
            | "entries"
            | "stringify"
            | "parse"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_symbols_impls_tests_and_calls() {
        let src = r#"
use crate::auth::{verify_token, Session};

/// Stores user records.
pub struct UserStore {
    pub count: usize,
}

impl UserStore {
    pub async fn fetch_user(&self, id: &str) -> Option<Session> {
        verify_token(id)
    }
}

#[test]
fn test_fetch_user() {
    let s = UserStore { count: 0 };
    let _ = s.fetch_user("u1");
}
"#;
        let ex = extract_file("src/users.rs", src, Some("rust")).unwrap();
        assert!(ex.warnings.is_empty());
        assert!(ex.nodes.iter().any(|n| n.kind == "struct"
            && n.name == "UserStore"
            && n.docstring.as_deref() == Some("Stores user records.")));
        assert!(ex.nodes.iter().any(|n| n.kind == "method"
            && n.name == "fetch_user"
            && n.is_async
            && n.qualified_name == "UserStore::fetch_user"));
        assert!(
            ex.nodes
                .iter()
                .any(|n| n.kind == "function" && n.name == "test_fetch_user" && n.is_test)
        );
        assert!(
            ex.unresolved_refs
                .iter()
                .any(|r| r.kind == "calls" && r.target_name == "verify_token")
        );
        assert!(
            ex.unresolved_refs
                .iter()
                .any(|r| r.kind == "calls" && r.target_name == "fetch_user")
        );
        assert!(
            ex.unresolved_refs
                .iter()
                .any(|r| r.kind == "imports" && r.target_name == "crate::auth::verify_token")
        );
    }

    #[test]
    fn extracts_typescript_python_go_java_c_csharp_ruby_php() {
        let ts = r#"
import { hash } from "./crypto";
export class AuthService extends BaseService {
  async login(user: string) { return hash(user); }
}
describe("auth", () => { it("logs in", () => { new AuthService().login("a"); }); });
"#;
        let ex_ts = extract_file("src/auth.test.ts", ts, Some("typescript")).unwrap();
        assert!(
            ex_ts
                .nodes
                .iter()
                .any(|n| n.kind == "class" && n.name == "AuthService" && n.is_exported)
        );
        assert!(
            ex_ts
                .nodes
                .iter()
                .any(|n| n.kind == "method" && n.name == "login" && n.is_async)
        );
        assert!(
            ex_ts
                .unresolved_refs
                .iter()
                .any(|r| r.kind == "extends" && r.target_name == "BaseService")
        );
        assert!(
            ex_ts
                .unresolved_refs
                .iter()
                .any(|r| r.kind == "instantiates" && r.target_name == "AuthService")
        );

        let py = r#"
from app.db import connect
class Worker(BaseWorker):
    """Runs jobs."""
    async def run(self):
        return connect()
def test_worker():
    Worker().run()
"#;
        let ex_py = extract_file("tests/test_worker.py", py, Some("python")).unwrap();
        assert!(ex_py.nodes.iter().any(|n| n.kind == "class"
            && n.name == "Worker"
            && n.docstring.as_deref() == Some("Runs jobs.")));
        assert!(
            ex_py
                .nodes
                .iter()
                .any(|n| n.kind == "method" && n.name == "run" && n.is_async)
        );
        assert!(
            ex_py
                .nodes
                .iter()
                .any(|n| n.kind == "function" && n.name == "test_worker" && n.is_test)
        );

        let go = r#"
package srv
import "net/http"
type Server struct{}
func (s *Server) Start() { http.ListenAndServe(":8080", nil) }
func TestStart(t *testing.T) { (&Server{}).Start() }
"#;
        let ex_go = extract_file("srv/server_test.go", go, Some("go")).unwrap();
        assert!(
            ex_go
                .nodes
                .iter()
                .any(|n| n.kind == "struct" && n.name == "Server")
        );
        assert!(ex_go.nodes.iter().any(|n| n.kind == "method"
            && n.name == "Start"
            && n.qualified_name == "Server.Start"));
        assert!(
            ex_go
                .nodes
                .iter()
                .any(|n| n.kind == "function" && n.name == "TestStart" && n.is_test)
        );

        let java =
            "import foo.Bar;\npublic class App extends Base { public void run() { helper(); } }\n";
        let ex_java = extract_file("App.java", java, Some("java")).unwrap();
        assert!(
            ex_java
                .nodes
                .iter()
                .any(|n| n.kind == "class" && n.name == "App")
        );
        assert!(
            ex_java
                .unresolved_refs
                .iter()
                .any(|r| r.kind == "calls" && r.target_name == "helper")
        );

        let c_code = "#include \"net.h\"\nstruct Packet { int len; };\nint send_pkt(void) { return transmit(); }\n";
        let ex_c = extract_file("net.c", c_code, Some("c")).unwrap();
        assert!(
            ex_c.nodes
                .iter()
                .any(|n| n.kind == "function" && n.name == "send_pkt")
        );

        let cs = "using System;\npublic class Svc { public void Run() { Work(); } }\n";
        let ex_cs = extract_file("Svc.cs", cs, Some("csharp")).unwrap();
        assert!(
            ex_cs
                .nodes
                .iter()
                .any(|n| n.kind == "method" && n.name == "Run")
        );

        let rb = "require 'json'\nclass Greeter < Base\n  def greet\n    say_hi()\n  end\nend\n";
        let ex_rb = extract_file("greeter.rb", rb, Some("ruby")).unwrap();
        assert!(
            ex_rb
                .nodes
                .iter()
                .any(|n| n.kind == "class" && n.name == "Greeter")
        );

        let php = "<?php\nclass Api { public function ping() { return pong(); } }\n";
        let ex_php = extract_file("Api.php", php, Some("php")).unwrap();
        assert!(
            ex_php
                .nodes
                .iter()
                .any(|n| n.kind == "method" && n.name == "ping")
        );
    }

    #[test]
    fn tolerates_partial_syntax_errors() {
        let broken = "pub fn valid_fn() { helper(); }\npub fn broken( { \n";
        let ex = extract_file("src/wip.rs", broken, Some("rust")).unwrap();
        assert!(!ex.warnings.is_empty());
        assert!(ex.nodes.iter().any(|n| n.name == "valid_fn"));
    }
}
