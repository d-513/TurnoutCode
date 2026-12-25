//! Multi-tier cross-file symbol resolution + SCIP compiler-verified overlay + test edge synthesis.
//!
//! Resolution precedence (adapted from SpannerCG):
//! 1. SCIP compiler-verified edges (for files covered by an imported SCIP index).
//! 2. Same-file exact symbol match.
//! 3. Import-guided cross-file match (follows resolved file imports).
//! 4. Qualified / receiver match (`Type::method`, `Class.method`, interface/trait implementations).
//! 5. High-confidence unique / exported global match (same language).
//! 6. Synthesizes `tests` edges from test functions/files to the production symbols they call/import.

use crate::scip::ScipResolvedEdge;
use crate::types::{FileExtraction, GraphEdgeRow, SymbolNode, file_node_id};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use turnout_protocol::codegraph::EdgeProvenance;

/// Resolve all symbols and cross-file edges for a collection of extracted files,
/// optionally applying compiler-verified SCIP edges.
pub fn resolve_graph(
    extractions: &[FileExtraction],
    scip_edges: &[ScipResolvedEdge],
    scip_covered_files: &HashSet<String>,
) -> (Vec<SymbolNode>, Vec<GraphEdgeRow>) {
    let mut all_nodes: Vec<SymbolNode> = Vec::new();
    let mut all_edges: Vec<GraphEdgeRow> = Vec::new();

    for ex in extractions {
        all_nodes.extend(ex.nodes.iter().cloned());
        all_edges.extend(ex.local_edges.iter().cloned());
    }

    // Build lookup indexes over all nodes.
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(all_nodes.len());
    let mut by_file: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_qn: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut file_paths: HashSet<&str> = HashSet::new();

    for (idx, n) in all_nodes.iter().enumerate() {
        by_id.insert(n.id.as_str(), idx);
        by_file.entry(n.file_path.as_str()).or_default().push(idx);
        if n.kind != "file" {
            by_name.entry(n.name.as_str()).or_default().push(idx);
            by_qn
                .entry(n.qualified_name.as_str())
                .or_default()
                .push(idx);
        } else {
            file_paths.insert(n.file_path.as_str());
        }
    }

    // Step 1: Apply compiler-verified SCIP edges by matching (file, line) to the innermost node span.
    let mut scip_edge_count = 0usize;
    for se in scip_edges {
        let Some(src_idx) =
            find_enclosing_node(&all_nodes, &by_file, &se.source_file, se.source_line)
        else {
            continue;
        };
        let Some(dst_idx) =
            find_enclosing_node(&all_nodes, &by_file, &se.target_file, se.target_line)
        else {
            continue;
        };
        if src_idx == dst_idx {
            continue;
        }
        all_edges.push(GraphEdgeRow {
            source_id: all_nodes[src_idx].id.clone(),
            target_id: all_nodes[dst_idx].id.clone(),
            kind: se.kind.clone(),
            provenance: EdgeProvenance::Scip,
            line: Some(se.source_line),
        });
        scip_edge_count += 1;
    }

    // Step 2: Resolve file-level import edges first so call resolution knows each file's imports.
    let mut file_imports: HashMap<&str, HashSet<&str>> = HashMap::new();
    for ex in extractions {
        let from_file_id = file_node_id(&ex.file_path);
        for uref in &ex.unresolved_refs {
            if uref.kind != "imports" {
                continue;
            }
            if let Some(target_file) =
                resolve_import_path(&ex.file_path, &uref.target_name, &file_paths)
            {
                file_imports
                    .entry(ex.file_path.as_str())
                    .or_default()
                    .insert(target_file);
                all_edges.push(GraphEdgeRow {
                    source_id: from_file_id.clone(),
                    target_id: file_node_id(target_file),
                    kind: "imports".to_owned(),
                    provenance: EdgeProvenance::TreeSitter,
                    line: Some(uref.line),
                });
            } else if let Some(qual) = &uref.qualifier
                && let Some(target_file) = resolve_import_path(&ex.file_path, qual, &file_paths)
            {
                file_imports
                    .entry(ex.file_path.as_str())
                    .or_default()
                    .insert(target_file);
                all_edges.push(GraphEdgeRow {
                    source_id: from_file_id.clone(),
                    target_id: file_node_id(target_file),
                    kind: "imports".to_owned(),
                    provenance: EdgeProvenance::TreeSitter,
                    line: Some(uref.line),
                });
            }
        }
    }

    // Step 3: Resolve non-import symbol references (calls, extends, implements, instantiates, references, decorates).
    for ex in extractions {
        let scip_owns_file = scip_edge_count > 0 && scip_covered_files.contains(&ex.file_path);
        let imported_files = file_imports.get(ex.file_path.as_str());

        for uref in &ex.unresolved_refs {
            if uref.kind == "imports" {
                continue;
            }
            // If SCIP covers this file, skip heuristic guessing for cross-file calls/references.
            if scip_owns_file && matches!(uref.kind.as_str(), "calls" | "references") {
                // Still allow exact same-file call resolution for local helpers.
                if let Some(target_idx) = resolve_same_file(
                    &all_nodes,
                    &by_file,
                    &ex.file_path,
                    &uref.target_name,
                    &uref.from_id,
                ) {
                    all_edges.push(GraphEdgeRow {
                        source_id: uref.from_id.clone(),
                        target_id: all_nodes[target_idx].id.clone(),
                        kind: uref.kind.clone(),
                        provenance: EdgeProvenance::TreeSitter,
                        line: Some(uref.line),
                    });
                }
                continue;
            }

            let target_idx = resolve_symbol_ref(
                &all_nodes,
                &by_file,
                &by_name,
                &by_qn,
                &ex.file_path,
                &ex.language,
                imported_files,
                uref,
            );
            if let Some(tidx) = target_idx
                && all_nodes[tidx].id != uref.from_id
            {
                all_edges.push(GraphEdgeRow {
                    source_id: uref.from_id.clone(),
                    target_id: all_nodes[tidx].id.clone(),
                    kind: uref.kind.clone(),
                    provenance: EdgeProvenance::TreeSitter,
                    line: Some(uref.line),
                });
            }
        }
    }

    // Step 4: Synthesize `tests` edges from test symbols/files to production symbols they call or import.
    let mut test_edges = Vec::new();
    for edge in &all_edges {
        if !matches!(
            edge.kind.as_str(),
            "calls" | "instantiates" | "references" | "imports"
        ) {
            continue;
        }
        let Some(&src_i) = by_id.get(edge.source_id.as_str()) else {
            continue;
        };
        let Some(&dst_i) = by_id.get(edge.target_id.as_str()) else {
            continue;
        };
        if all_nodes[src_i].is_test && !all_nodes[dst_i].is_test {
            test_edges.push(GraphEdgeRow {
                source_id: edge.source_id.clone(),
                target_id: edge.target_id.clone(),
                kind: "tests".to_owned(),
                provenance: edge.provenance,
                line: edge.line,
            });
        }
    }
    all_edges.extend(test_edges);

    // Deduplicate edges: SCIP provenance wins over TreeSitter for the same (source, target, kind).
    let mut dedup: HashMap<(String, String, String), GraphEdgeRow> =
        HashMap::with_capacity(all_edges.len());
    for edge in all_edges {
        let key = (
            edge.source_id.clone(),
            edge.target_id.clone(),
            edge.kind.clone(),
        );
        match dedup.get(&key) {
            Some(existing) if existing.provenance == EdgeProvenance::Scip => {}
            _ => {
                dedup.insert(key, edge);
            }
        }
    }

    (all_nodes, dedup.into_values().collect())
}

/// Find the innermost symbol node whose `[start_line, end_line]` contains `line`.
pub fn find_enclosing_node(
    nodes: &[SymbolNode],
    by_file: &HashMap<&str, Vec<usize>>,
    file_path: &str,
    line: u32,
) -> Option<usize> {
    let candidates = by_file.get(file_path)?;
    let mut best: Option<(usize, u32, bool)> = None;
    for &idx in candidates {
        let n = &nodes[idx];
        if n.start_line <= line && line <= n.end_line {
            let span = n.end_line.saturating_sub(n.start_line);
            let is_file = n.kind == "file";
            let better = match best {
                None => true,
                Some((_, best_span, best_is_file)) => {
                    (!is_file && best_is_file) || (is_file == best_is_file && span < best_span)
                }
            };
            if better {
                best = Some((idx, span, is_file));
            }
        }
    }
    best.map(|(idx, _, _)| idx)
}

fn resolve_same_file(
    nodes: &[SymbolNode],
    by_file: &HashMap<&str, Vec<usize>>,
    file_path: &str,
    target_name: &str,
    from_id: &str,
) -> Option<usize> {
    let indices = by_file.get(file_path)?;
    indices.iter().copied().find(|&i| {
        nodes[i].kind != "file" && nodes[i].id != from_id && nodes[i].name == target_name
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_symbol_ref(
    nodes: &[SymbolNode],
    by_file: &HashMap<&str, Vec<usize>>,
    by_name: &HashMap<&str, Vec<usize>>,
    by_qn: &HashMap<&str, Vec<usize>>,
    from_file: &str,
    language: &str,
    imported_files: Option<&HashSet<&str>>,
    uref: &crate::types::UnresolvedRef,
) -> Option<usize> {
    // 1. Qualified name exact match (`Type::method` or `Type.method`).
    if let Some(qual) = &uref.qualifier {
        for sep in ["::", "."] {
            let qn = format!("{qual}{sep}{}", uref.target_name);
            if let Some(cands) = by_qn.get(qn.as_str())
                && let Some(&best) = pick_best_candidate(
                    nodes,
                    cands,
                    from_file,
                    language,
                    imported_files,
                    &uref.from_id,
                )
            {
                return Some(best);
            }
        }
    }

    // 2. Same-file exact match.
    if let Some(idx) =
        resolve_same_file(nodes, by_file, from_file, &uref.target_name, &uref.from_id)
    {
        return Some(idx);
    }

    // 3. Name lookup across project, scored by imported file -> same language -> exported -> non-test.
    let bare = uref
        .target_name
        .rsplit("::")
        .next()
        .unwrap_or(&uref.target_name);
    let cands = by_name.get(bare)?;
    pick_best_candidate(
        nodes,
        cands,
        from_file,
        language,
        imported_files,
        &uref.from_id,
    )
    .copied()
}

fn pick_best_candidate<'a>(
    nodes: &[SymbolNode],
    cands: &'a [usize],
    from_file: &str,
    language: &str,
    imported_files: Option<&HashSet<&str>>,
    from_id: &str,
) -> Option<&'a usize> {
    let same_lang = |lang: &str| {
        lang == language
            || (matches!(language, "typescript" | "tsx" | "javascript" | "jsx")
                && matches!(lang, "typescript" | "tsx" | "javascript" | "jsx"))
            || (matches!(language, "c" | "cpp") && matches!(lang, "c" | "cpp"))
    };

    let mut best: Option<(&usize, i32)> = None;
    for c in cands {
        let n = &nodes[*c];
        if n.id == from_id || !same_lang(&n.language) {
            continue;
        }
        let mut score = 0i32;
        if n.file_path == from_file {
            score += 100;
        } else if imported_files.is_some_and(|set| set.contains(n.file_path.as_str())) {
            score += 70;
        } else if same_directory(from_file, &n.file_path) {
            score += 30;
        }
        if n.is_exported {
            score += 15;
        }
        if !n.is_test {
            score += 10;
        }
        // Only take ambiguous global fallback if there are few candidates or a strong signal.
        if score < 30 && cands.len() > 4 {
            continue;
        }
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((c, score));
        }
    }
    best.map(|(idx, _)| idx)
}

fn same_directory(a: &str, b: &str) -> bool {
    Path::new(a).parent() == Path::new(b).parent()
}

/// Resolve an import specifier (relative TS/JS path, Rust `crate::foo::bar`, Python `pkg.mod`, C header)
/// against the set of indexed repository file paths.
fn resolve_import_path<'a>(
    from_file: &str,
    spec: &str,
    all_files: &HashSet<&'a str>,
) -> Option<&'a str> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }

    // 1. Relative JS/TS/Ruby imports (`./foo`, `../bar/baz`).
    if spec.starts_with("./") || spec.starts_with("../") {
        let base_dir = Path::new(from_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let joined = normalize_rel_path(&base_dir.join(spec));
        if let Some(found) = match_with_extensions(&joined, all_files) {
            return Some(found);
        }
    }

    // 2. Rust paths (`crate::auth::token` or `super::db`).
    if spec.contains("::") {
        let stripped = spec
            .trim_start_matches("crate::")
            .trim_start_matches("self::")
            .trim_start_matches("super::");
        let segs: Vec<&str> = stripped.split("::").collect();
        for take in (1..=segs.len()).rev() {
            let suffix = segs[..take].join("/");
            for cand in [format!("{suffix}.rs"), format!("{suffix}/mod.rs")] {
                if let Some(&f) = all_files
                    .iter()
                    .find(|f| **f == cand || f.ends_with(&format!("/{cand}")))
                {
                    return Some(f);
                }
            }
        }
    }

    // 3. Python dotted imports (`app.db.users`) or Java/C# dotted imports.
    if spec.contains('.') && !spec.contains('/') {
        let slash = spec.replace('.', "/");
        if let Some(found) = match_with_extensions(&slash, all_files) {
            return Some(found);
        }
        // Suffix match for packages inside `src/` or `crates/`.
        for ext in [".py", ".java", ".cs", "/__init__.py"] {
            let suffix = format!("{slash}{ext}");
            if let Some(&f) = all_files
                .iter()
                .find(|f| **f == suffix || f.ends_with(&format!("/{suffix}")))
            {
                return Some(f);
            }
        }
    }

    // 4. Direct path or suffix match (Go packages, C `#include "net.h"`, Rust `mod foo;`).
    if let Some(found) = match_with_extensions(spec, all_files) {
        return Some(found);
    }
    let suffix_slash = format!("/{spec}");
    if let Some(&f) = all_files
        .iter()
        .find(|f| **f == spec || f.ends_with(&suffix_slash))
    {
        return Some(f);
    }
    // Single-segment module name in same directory (`mod foo;` -> `<dir>/foo.rs` or `<dir>/foo/mod.rs`).
    if !spec.contains('/') {
        let dir = Path::new(from_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let joined = normalize_rel_path(&dir.join(spec));
        if let Some(found) = match_with_extensions(&joined, all_files) {
            return Some(found);
        }
    }
    None
}

fn match_with_extensions<'a>(stem: &str, all_files: &HashSet<&'a str>) -> Option<&'a str> {
    if let Some(&f) = all_files.get(stem) {
        return Some(f);
    }
    for ext in [
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        ".rs",
        ".py",
        ".go",
        ".rb",
        ".php",
        ".h",
        ".hpp",
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/mod.rs",
        "/__init__.py",
    ] {
        let cand = format!("{stem}{ext}");
        if let Some(&f) = all_files.get(cand.as_str()) {
            return Some(f);
        }
    }
    None
}

fn normalize_rel_path(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            std::path::Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    parts.join("/")
}
