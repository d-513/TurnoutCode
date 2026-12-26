//! Code Graph query engine: `explore`, `impact`, `callers`, `callees`, `path`, `search`, `symbol`.
//!
//! Queries run against the indexed base (`default_branch`) SQLite graph with `blob_cache`-backed
//! diff overlays for any other branch AND any live uncommitted working-tree changes.

use crate::filter::detect_language;
use crate::resolve::resolve_graph;
use crate::store::CodeGraphStore;
use crate::types::{DirtyFile, FileExtraction, GraphEdgeRow, SymbolNode};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use turnout_protocol::codegraph::{
    CodeGraphQueryKind, CodeGraphQueryRequest, CodeGraphQueryResponse, EdgeProvenance, GraphEdge,
    GraphHit, GraphPath, GraphSymbol, SourceSnippet,
};

const DEFAULT_MAX_DEPTH: u32 = 3;
const MAX_ALLOWED_DEPTH: u32 = 8;
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 100;
const DEFAULT_BUDGET_CHARS: usize = 14_000;

/// Metadata about the branch being queried and any files that differ from the indexed base branch.
#[derive(Clone, Debug)]
pub struct QueryContext {
    pub branch: String,
    pub commit_sha: Option<String>,
    /// Files differing from the indexed base branch (committed branch diff + uncommitted edits).
    pub overlay_files: HashMap<String, DirtyFile>,
    /// Total uncommitted working-tree files on `branch` (both indexed and overlaid).
    pub uncommitted_count: u32,
}

struct MergedGraph {
    commit_sha: Option<String>,
    nodes: HashMap<String, (SymbolNode, bool)>, // id -> (node, uncommitted)
    outgoing: HashMap<String, Vec<GraphEdgeRow>>,
    incoming: HashMap<String, Vec<GraphEdgeRow>>,
    has_overlay: bool,
}

impl MergedGraph {
    fn graph_symbol(&self, id: &str) -> Option<GraphSymbol> {
        let (n, dirty) = self.nodes.get(id)?;
        Some(n.to_graph_symbol(*dirty))
    }
}

/// Execute any Code Graph query (`explore`, `impact`, `callers`, `callees`, `path`, `search`, `symbol`)
/// against `store`, applying `ctx.overlay_files` (using `blob_cache` to avoid re-parsing) and
/// loading verbatim source snippets via `read_source`.
pub async fn run_query<F, Fut>(
    store: &CodeGraphStore,
    ctx: &QueryContext,
    req: &CodeGraphQueryRequest,
    mut read_source: F,
) -> anyhow::Result<CodeGraphQueryResponse>
where
    F: FnMut(&str) -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let max_depth = req
        .max_depth
        .unwrap_or(DEFAULT_MAX_DEPTH)
        .clamp(1, MAX_ALLOWED_DEPTH);
    let limit = req.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let budget = req
        .budget_chars
        .map(|b| (b as usize).clamp(1_000, 64_000))
        .unwrap_or(DEFAULT_BUDGET_CHARS);

    let mut notes = Vec::new();
    let (base_commit, base_nodes, base_edges) = match store.load_base_graph().await? {
        Some(base) => (Some(base.commit_sha), base.nodes, base.edges),
        None => {
            notes.push("Project is not indexed yet; trigger indexing or wait for indexing.".into());
            (None, Vec::new(), Vec::new())
        }
    };

    // Extract/load cached overlays for files differing from the base branch.
    let mut overlay_extractions: Vec<(FileExtraction, bool)> = Vec::new();
    let mut replaced_files: HashSet<String> = HashSet::new();
    for (path, df) in &ctx.overlay_files {
        replaced_files.insert(path.clone());
        match df {
            DirtyFile::Modified {
                content,
                content_hash,
                uncommitted,
            } => {
                if detect_language(path).is_some()
                    && let Ok(ex) = store
                        .get_or_extract_cached(path, content_hash.as_deref(), content)
                        .await
                {
                    overlay_extractions.push((ex, *uncommitted));
                }
            }
            DirtyFile::Deleted { .. } => {}
        }
    }

    let commit_sha = ctx.commit_sha.clone().or(base_commit);
    let graph = build_merged_graph(
        commit_sha,
        base_nodes,
        base_edges,
        &replaced_files,
        overlay_extractions,
    );
    let fts_ids = if graph.commit_sha.is_some() {
        let fts_q = build_fts_query(&req.query);
        store.fts_search(&fts_q, 60).await?
    } else {
        Vec::new()
    };

    let mut resp = match req.kind {
        CodeGraphQueryKind::Search => {
            let matched = rank_symbols(
                &graph,
                &fts_ids,
                &req.query,
                req.symbol_kind.as_deref(),
                limit,
            );
            let symbols = matched
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers: Vec::new(),
                callees: Vec::new(),
                paths: Vec::new(),
                tests: Vec::new(),
                snippets: Vec::new(),
                notes,
                rendered: String::new(),
            }
        }
        CodeGraphQueryKind::Symbol => {
            let matched = rank_symbols(&graph, &fts_ids, &req.query, req.symbol_kind.as_deref(), 5);
            let symbols: Vec<GraphSymbol> = matched
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            let callers = traverse(&graph, &matched, true, 1, limit);
            let callees = traverse(&graph, &matched, false, 1, limit);
            let snippets = collect_snippets(
                &graph,
                &matched,
                &ctx.overlay_files,
                budget,
                &mut read_source,
                &mut notes,
            )
            .await;
            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers,
                callees,
                paths: Vec::new(),
                tests: Vec::new(),
                snippets,
                notes,
                rendered: String::new(),
            }
        }
        CodeGraphQueryKind::Callers => {
            let seeds = rank_symbols(&graph, &fts_ids, &req.query, req.symbol_kind.as_deref(), 5);
            let symbols = seeds
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            let callers = if !graph.has_overlay && graph.commit_sha.is_some() {
                let cte = store
                    .recursive_callers(&seeds, max_depth, limit as u32)
                    .await?;
                cte.into_iter()
                    .filter_map(|(id, depth, edge_kind, provenance, via_id)| {
                        let sym = graph.graph_symbol(&id)?;
                        let via = graph
                            .nodes
                            .get(&via_id)
                            .map(|(n, _)| n.qualified_name.clone());
                        Some(GraphHit {
                            symbol: sym,
                            depth,
                            edge_kind,
                            provenance,
                            via,
                        })
                    })
                    .collect()
            } else {
                traverse(&graph, &seeds, true, max_depth, limit)
            };
            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers,
                callees: Vec::new(),
                paths: Vec::new(),
                tests: Vec::new(),
                snippets: Vec::new(),
                notes,
                rendered: String::new(),
            }
        }
        CodeGraphQueryKind::Callees => {
            let seeds = rank_symbols(&graph, &fts_ids, &req.query, req.symbol_kind.as_deref(), 5);
            let symbols = seeds
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            let callees = traverse(&graph, &seeds, false, max_depth, limit);
            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers: Vec::new(),
                callees,
                paths: Vec::new(),
                tests: Vec::new(),
                snippets: Vec::new(),
                notes,
                rendered: String::new(),
            }
        }
        CodeGraphQueryKind::Path => {
            let from_ids = rank_symbols(&graph, &fts_ids, &req.query, None, 3);
            let target_q = req.target.as_deref().unwrap_or("");
            let to_fts = if graph.commit_sha.is_some() {
                store.fts_search(&build_fts_query(target_q), 20).await?
            } else {
                Vec::new()
            };
            let to_ids = rank_symbols(&graph, &to_fts, target_q, None, 3);
            let mut paths = Vec::new();
            for f in &from_ids {
                for t in &to_ids {
                    if let Some(p) = shortest_path(&graph, f, t, max_depth) {
                        paths.push(p);
                        if paths.len() >= 3 {
                            break;
                        }
                    }
                }
                if paths.len() >= 3 {
                    break;
                }
            }
            let mut anchor_ids = from_ids;
            for t in to_ids {
                if !anchor_ids.contains(&t) {
                    anchor_ids.push(t);
                }
            }
            let symbols = anchor_ids
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers: Vec::new(),
                callees: Vec::new(),
                paths,
                tests: Vec::new(),
                snippets: Vec::new(),
                notes,
                rendered: String::new(),
            }
        }
        CodeGraphQueryKind::Impact => {
            let seeds = expand_impact_seeds(&graph, &fts_ids, &req.query, 8);
            let symbols = seeds
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            let callers = traverse(&graph, &seeds, true, max_depth, limit.max(40));
            let tests = collect_relevant_tests(&graph, &seeds, &callers, 20);
            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers,
                callees: Vec::new(),
                paths: Vec::new(),
                tests,
                snippets: Vec::new(),
                notes,
                rendered: String::new(),
            }
        }
        CodeGraphQueryKind::Explore => {
            let focal_ids = rank_symbols(
                &graph,
                &fts_ids,
                &req.query,
                req.symbol_kind.as_deref(),
                limit.min(12),
            );
            let symbols = focal_ids
                .iter()
                .filter_map(|id| graph.graph_symbol(id))
                .collect();
            let top_anchors: Vec<String> = focal_ids.iter().take(6).cloned().collect();
            let callers = traverse(&graph, &top_anchors, true, max_depth.min(2), 20);
            let callees = traverse(&graph, &top_anchors, false, max_depth.min(2), 20);
            let tests = collect_relevant_tests(&graph, &top_anchors, &callers, 12);

            let mut paths = Vec::new();
            if focal_ids.len() >= 2 {
                let first = &focal_ids[0];
                for other in focal_ids.iter().skip(1).take(4) {
                    if let Some(p) = shortest_path(&graph, first, other, max_depth)
                        .or_else(|| shortest_path(&graph, other, first, max_depth))
                    {
                        paths.push(p);
                        if paths.len() >= 2 {
                            break;
                        }
                    }
                }
            }

            let mut snippet_ids = Vec::new();
            for id in &focal_ids {
                if !snippet_ids.contains(id) {
                    snippet_ids.push(id.clone());
                }
            }
            for p in &paths {
                for step in &p.steps {
                    if !snippet_ids.contains(&step.id) {
                        snippet_ids.push(step.id.clone());
                    }
                }
            }
            let snippets = collect_snippets(
                &graph,
                &snippet_ids,
                &ctx.overlay_files,
                budget,
                &mut read_source,
                &mut notes,
            )
            .await;

            CodeGraphQueryResponse {
                kind: req.kind,
                branch: Some(ctx.branch.clone()),
                commit_sha: graph.commit_sha.clone(),
                dirty_files_overlaid: ctx.uncommitted_count,
                symbols,
                callers,
                callees,
                paths,
                tests,
                snippets,
                notes,
                rendered: String::new(),
            }
        }
    };

    resp.rendered = render_response(&resp);
    Ok(resp)
}

fn build_merged_graph(
    commit_sha: Option<String>,
    base_nodes: Vec<(SymbolNode, bool)>,
    base_edges: Vec<GraphEdgeRow>,
    replaced_files: &HashSet<String>,
    overlay_extractions: Vec<(FileExtraction, bool)>,
) -> MergedGraph {
    let has_overlay = !replaced_files.is_empty();
    let mut nodes: HashMap<String, (SymbolNode, bool)> = HashMap::new();
    let mut replaced_node_ids: HashSet<String> = HashSet::new();
    let mut old_by_key: HashMap<(String, String, String), String> = HashMap::new();

    for (n, dirty) in base_nodes {
        if replaced_files.contains(&n.file_path) {
            old_by_key.insert(
                (
                    n.file_path.clone(),
                    n.kind.clone(),
                    n.qualified_name.clone(),
                ),
                n.id.clone(),
            );
            replaced_node_ids.insert(n.id);
        } else {
            nodes.insert(n.id.clone(), (n, dirty));
        }
    }

    // Insert overlay nodes BEFORE filtering base edges, and remap shifted symbol IDs so clean
    // callers keep pointing to modified functions even when line numbers shifted.
    let mut id_remap: HashMap<String, String> = HashMap::new();
    let mut overlay_edges: Vec<GraphEdgeRow> = Vec::new();
    let mut uncommitted_by_file: HashMap<String, bool> = HashMap::new();
    let plain_extractions: Vec<FileExtraction> = overlay_extractions
        .into_iter()
        .map(|(ex, unc)| {
            uncommitted_by_file.insert(ex.file_path.clone(), unc);
            ex
        })
        .collect();

    if !plain_extractions.is_empty() {
        let (ov_nodes, ov_local_edges) = resolve_graph(&plain_extractions, &[], &HashSet::new());
        for dn in ov_nodes {
            if let Some(old_id) = old_by_key.get(&(
                dn.file_path.clone(),
                dn.kind.clone(),
                dn.qualified_name.clone(),
            )) && old_id != &dn.id
            {
                id_remap.insert(old_id.clone(), dn.id.clone());
            }
            let unc = uncommitted_by_file
                .get(&dn.file_path)
                .copied()
                .unwrap_or(false);
            nodes.insert(dn.id.clone(), (dn, unc));
        }
        overlay_edges.extend(ov_local_edges);
    }

    // Keep base edges whose source is from an unchanged file, remapping target IDs when needed.
    let mut edges: Vec<GraphEdgeRow> = Vec::with_capacity(base_edges.len() + overlay_edges.len());
    for mut e in base_edges {
        if replaced_node_ids.contains(&e.source_id) {
            continue;
        }
        if let Some(mapped) = id_remap.get(&e.target_id) {
            e.target_id = mapped.clone();
        }
        if nodes.contains_key(&e.source_id) && nodes.contains_key(&e.target_id) {
            edges.push(e);
        }
    }
    edges.extend(overlay_edges);

    // Resolve overlay unresolved references against the full combined node table (base + overlay)
    // and synthesize `tests` edges for overlay test symbols.
    if !plain_extractions.is_empty() {
        let mut by_qn: HashMap<String, String> = HashMap::new();
        let mut by_name: HashMap<String, String> = HashMap::new();
        for (id, (n, _)) in &nodes {
            if n.kind != "file" {
                by_qn
                    .entry(n.qualified_name.clone())
                    .or_insert_with(|| id.clone());
                by_name.entry(n.name.clone()).or_insert_with(|| id.clone());
            }
        }
        let mut new_edges = Vec::new();
        for ex in &plain_extractions {
            for uref in &ex.unresolved_refs {
                let target_id = by_qn
                    .get(&uref.target_name)
                    .or_else(|| by_name.get(&uref.target_name));
                if let Some(target_id) = target_id
                    && *target_id != uref.from_id
                {
                    new_edges.push(GraphEdgeRow {
                        source_id: uref.from_id.clone(),
                        target_id: target_id.clone(),
                        kind: uref.kind.clone(),
                        provenance: EdgeProvenance::TreeSitter,
                        line: Some(uref.line),
                    });
                }
            }
        }
        let mut test_edges = Vec::new();
        for e in &new_edges {
            if matches!(
                e.kind.as_str(),
                "calls" | "instantiates" | "references" | "imports"
            ) && let Some((src, _)) = nodes.get(&e.source_id)
                && let Some((dst, _)) = nodes.get(&e.target_id)
                && src.is_test
                && !dst.is_test
            {
                test_edges.push(GraphEdgeRow {
                    source_id: e.source_id.clone(),
                    target_id: e.target_id.clone(),
                    kind: "tests".to_owned(),
                    provenance: e.provenance,
                    line: e.line,
                });
            }
        }
        edges.extend(new_edges);
        edges.extend(test_edges);
    }

    let mut outgoing: HashMap<String, Vec<GraphEdgeRow>> = HashMap::new();
    let mut incoming: HashMap<String, Vec<GraphEdgeRow>> = HashMap::new();
    let mut seen = HashSet::new();
    for e in edges {
        if !nodes.contains_key(&e.source_id) || !nodes.contains_key(&e.target_id) {
            continue;
        }
        if !seen.insert((e.source_id.clone(), e.target_id.clone(), e.kind.clone())) {
            continue;
        }
        outgoing
            .entry(e.source_id.clone())
            .or_default()
            .push(e.clone());
        incoming.entry(e.target_id.clone()).or_default().push(e);
    }

    MergedGraph {
        commit_sha,
        nodes,
        outgoing,
        incoming,
        has_overlay,
    }
}

fn build_fts_query(raw: &str) -> String {
    let tokens = tokenize_query(raw);
    if tokens.is_empty() {
        return String::new();
    }
    tokens
        .into_iter()
        .take(8)
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn tokenize_query(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let trimmed = part.trim();
        if trimmed.len() < 2 {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_stopword(&lower) {
            continue;
        }
        if !out.contains(&lower) {
            out.push(lower);
        }
    }
    out
}

fn is_stopword(w: &str) -> bool {
    matches!(
        w,
        "how"
            | "does"
            | "what"
            | "where"
            | "when"
            | "why"
            | "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "that"
            | "this"
            | "into"
            | "about"
            | "work"
            | "works"
            | "find"
            | "show"
            | "list"
            | "all"
            | "are"
            | "can"
    )
}

fn rank_symbols(
    graph: &MergedGraph,
    fts_ids: &[String],
    raw_query: &str,
    kind_filter: Option<&str>,
    limit: usize,
) -> Vec<String> {
    let q_trim = raw_query.trim();
    if q_trim.is_empty() {
        return Vec::new();
    }
    if graph.nodes.contains_key(q_trim) {
        return vec![q_trim.to_owned()];
    }

    let q_lower = q_trim.to_ascii_lowercase();
    let tokens = tokenize_query(q_trim);
    let wants_tests = tokens.iter().any(|t| t.contains("test"));
    let fts_rank: HashMap<&str, usize> = fts_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let mut scored: Vec<(String, i64)> = Vec::new();
    for (id, (node, dirty)) in &graph.nodes {
        if let Some(k) = kind_filter
            && node.kind != k
        {
            continue;
        }
        let name_l = node.name.to_ascii_lowercase();
        let qn_l = node.qualified_name.to_ascii_lowercase();
        let path_l = node.file_path.to_ascii_lowercase();
        let sig_l = node.signature.as_deref().unwrap_or("").to_ascii_lowercase();
        let doc_l = node.docstring.as_deref().unwrap_or("").to_ascii_lowercase();

        let mut score = 0i64;
        if name_l == q_lower || qn_l == q_lower {
            score += 500;
        } else if path_l == q_lower || path_l.ends_with(&format!("/{q_lower}")) {
            score += 420;
        } else if name_l.starts_with(&q_lower) || qn_l.contains(&q_lower) {
            score += 240;
        }

        if let Some(&rank) = fts_rank.get(id.as_str()) {
            score += (160i64 - (rank as i64 * 2)).max(20);
        }

        let mut matched_tokens = 0i64;
        for tok in &tokens {
            if name_l == *tok {
                score += 180;
                matched_tokens += 1;
            } else if name_l.contains(tok) {
                score += 80;
                matched_tokens += 1;
            } else if qn_l.contains(tok) {
                score += 65;
                matched_tokens += 1;
            } else if path_l.contains(tok) {
                score += 45;
                matched_tokens += 1;
            } else if sig_l.contains(tok) || doc_l.contains(tok) {
                score += 25;
                matched_tokens += 1;
            }
        }
        if matched_tokens > 1 {
            score += matched_tokens * 30;
        }

        if score <= 0 {
            continue;
        }

        let in_deg = graph.incoming.get(id).map_or(0, Vec::len) as i64;
        let out_deg = graph.outgoing.get(id).map_or(0, Vec::len) as i64;
        score += (in_deg * 6 + out_deg * 2).min(80);
        if node.kind == "file" && !q_trim.contains('.') && !q_trim.contains('/') {
            score -= 60;
        }
        if node.is_exported {
            score += 15;
        }
        if node.is_test && !wants_tests {
            score -= 45;
        }
        if *dirty {
            score += 20;
        }
        scored.push((id.clone(), score));
    }

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored.into_iter().take(limit).map(|(id, _)| id).collect()
}

fn expand_impact_seeds(
    graph: &MergedGraph,
    fts_ids: &[String],
    raw_query: &str,
    limit: usize,
) -> Vec<String> {
    let mut seeds = rank_symbols(graph, fts_ids, raw_query, None, limit);
    let q_trim = raw_query.trim();
    let mut extra = Vec::new();
    for (id, (node, _)) in &graph.nodes {
        if (node.file_path == q_trim || node.file_path.ends_with(&format!("/{q_trim}")))
            && node.kind != "file"
            && !seeds.contains(id)
        {
            extra.push(id.clone());
        }
    }
    seeds.extend(extra.into_iter().take(32));
    seeds
}

fn traverse(
    graph: &MergedGraph,
    seeds: &[String],
    incoming_dir: bool,
    max_depth: u32,
    limit: usize,
) -> Vec<GraphHit> {
    let mut visited: HashSet<String> = seeds.iter().cloned().collect();
    let mut queue: VecDeque<(String, u32)> = seeds.iter().map(|s| (s.clone(), 0)).collect();
    let mut hits = Vec::new();

    while let Some((cur, depth)) = queue.pop_front() {
        if depth >= max_depth || hits.len() >= limit {
            continue;
        }
        let edges = if incoming_dir {
            graph.incoming.get(&cur)
        } else {
            graph.outgoing.get(&cur)
        };
        let Some(edges) = edges else {
            continue;
        };
        for e in edges {
            if e.kind == "contains" {
                continue;
            }
            let next_id = if incoming_dir {
                &e.source_id
            } else {
                &e.target_id
            };
            if !visited.insert(next_id.clone()) {
                continue;
            }
            if let Some(sym) = graph.graph_symbol(next_id) {
                let via = graph.nodes.get(&cur).map(|(n, _)| n.qualified_name.clone());
                hits.push(GraphHit {
                    symbol: sym,
                    depth: depth + 1,
                    edge_kind: e.kind.clone(),
                    provenance: e.provenance,
                    via,
                });
                if hits.len() >= limit {
                    break;
                }
                queue.push_back((next_id.clone(), depth + 1));
            }
        }
    }

    hits.sort_by(|a, b| {
        a.depth
            .cmp(&b.depth)
            .then_with(|| a.symbol.file_path.cmp(&b.symbol.file_path))
            .then_with(|| a.symbol.start_line.cmp(&b.symbol.start_line))
    });
    hits
}

fn shortest_path(graph: &MergedGraph, from: &str, to: &str, max_depth: u32) -> Option<GraphPath> {
    if from == to {
        return None;
    }
    let mut queue: VecDeque<(String, u32)> = VecDeque::from([(from.to_owned(), 0)]);
    let mut parent: HashMap<String, (String, GraphEdgeRow)> = HashMap::new();
    let mut visited: HashSet<String> = HashSet::from([from.to_owned()]);

    while let Some((cur, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        let Some(edges) = graph.outgoing.get(&cur) else {
            continue;
        };
        for e in edges {
            if e.kind == "contains" {
                continue;
            }
            if !visited.insert(e.target_id.clone()) {
                continue;
            }
            parent.insert(e.target_id.clone(), (cur.clone(), e.clone()));
            if e.target_id == to {
                let mut rev_nodes = vec![to.to_owned()];
                let mut rev_edges = Vec::new();
                let mut walk = to.to_owned();
                while let Some((prev, edge)) = parent.get(&walk) {
                    rev_edges.push(edge.clone());
                    rev_nodes.push(prev.clone());
                    if prev == from {
                        break;
                    }
                    walk = prev.clone();
                }
                rev_nodes.reverse();
                rev_edges.reverse();
                let steps = rev_nodes
                    .iter()
                    .filter_map(|id| graph.graph_symbol(id))
                    .collect();
                let edges = rev_edges
                    .iter()
                    .filter_map(|e| {
                        let (src, _) = graph.nodes.get(&e.source_id)?;
                        let (dst, _) = graph.nodes.get(&e.target_id)?;
                        Some(GraphEdge {
                            source_id: e.source_id.clone(),
                            source_name: src.qualified_name.clone(),
                            source_file: src.file_path.clone(),
                            target_id: e.target_id.clone(),
                            target_name: dst.qualified_name.clone(),
                            target_file: dst.file_path.clone(),
                            kind: e.kind.clone(),
                            provenance: e.provenance,
                            line: e.line,
                        })
                    })
                    .collect();
                return Some(GraphPath {
                    from_id: from.to_owned(),
                    to_id: to.to_owned(),
                    steps,
                    edges,
                });
            }
            queue.push_back((e.target_id.clone(), depth + 1));
        }
    }
    None
}

fn collect_relevant_tests(
    graph: &MergedGraph,
    seeds: &[String],
    callers: &[GraphHit],
    limit: usize,
) -> Vec<GraphSymbol> {
    let mut test_ids = Vec::new();
    let mut seen = HashSet::new();

    for hit in callers {
        if hit.symbol.is_test && seen.insert(hit.symbol.id.clone()) {
            test_ids.push(hit.symbol.id.clone());
        }
    }
    let targets: Vec<String> = seeds
        .iter()
        .cloned()
        .chain(callers.iter().map(|c| c.symbol.id.clone()))
        .collect();
    for tid in targets {
        if let Some(inc) = graph.incoming.get(&tid) {
            for e in inc {
                if e.kind == "tests" && seen.insert(e.source_id.clone()) {
                    test_ids.push(e.source_id.clone());
                }
            }
        }
    }

    test_ids
        .into_iter()
        .take(limit)
        .filter_map(|id| graph.graph_symbol(&id))
        .collect()
}

async fn collect_snippets<F, Fut>(
    graph: &MergedGraph,
    symbol_ids: &[String],
    overlay_files: &HashMap<String, DirtyFile>,
    budget_chars: usize,
    read_source: &mut F,
    notes: &mut Vec<String>,
) -> Vec<SourceSnippet>
where
    F: FnMut(&str) -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let mut by_file: BTreeMap<String, (Vec<(u32, u32)>, bool)> = BTreeMap::new();
    for id in symbol_ids {
        let Some((node, dirty)) = graph.nodes.get(id) else {
            continue;
        };
        let start = node.start_line.max(1);
        let end = node.end_line.max(start).min(start + 120);
        let entry = by_file
            .entry(node.file_path.clone())
            .or_insert_with(|| (Vec::new(), *dirty));
        entry.0.push((start, end));
        entry.1 |= *dirty;
    }

    let mut snippets = Vec::new();
    let mut used = 0usize;
    let mut truncated = false;

    for (file_path, (mut spans, node_dirty)) in by_file {
        if used >= budget_chars {
            truncated = true;
            break;
        }
        spans.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::new();
        for (s, e) in spans {
            if let Some(last) = merged.last_mut()
                && s <= last.1 + 3
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }

        let (text, dirty) = match overlay_files.get(&file_path) {
            Some(DirtyFile::Modified {
                content,
                uncommitted,
                ..
            }) => (Some(content.clone()), *uncommitted),
            Some(DirtyFile::Deleted { .. }) => (None, true),
            None => (read_source(&file_path).await, node_dirty),
        };
        let Some(text) = text else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();

        for (s, e) in merged {
            if used >= budget_chars {
                truncated = true;
                break;
            }
            let start_idx = (s as usize).saturating_sub(1);
            let end_idx = (e as usize).min(lines.len());
            if start_idx >= end_idx {
                continue;
            }
            let mut block = String::new();
            let mut actual_end = s;
            for (offset, line) in lines[start_idx..end_idx].iter().enumerate() {
                let line_no = s + offset as u32;
                let formatted = format!("{line_no}\t{line}\n");
                if used + block.len() + formatted.len() > budget_chars {
                    truncated = true;
                    break;
                }
                block.push_str(&formatted);
                actual_end = line_no;
            }
            if !block.is_empty() {
                used += block.len();
                snippets.push(SourceSnippet {
                    file_path: file_path.clone(),
                    start_line: s,
                    end_line: actual_end,
                    dirty,
                    content: block,
                });
            }
        }
    }

    if truncated {
        notes.push(format!(
            "Source snippets capped to {budget_chars} chars; narrow query for full bodies."
        ));
    }
    snippets
}

/// Compact, high-signal plain/markdown rendering for agents (MCP) and CLI output.
pub fn render_response(r: &CodeGraphQueryResponse) -> String {
    let mut out = String::new();
    if let Some(b) = &r.branch {
        out.push_str(&format!("Branch: {b}"));
        if let Some(sha) = &r.commit_sha {
            let short = &sha[..sha.len().min(8)];
            out.push_str(&format!(" ({short})"));
        }
        if r.dirty_files_overlaid > 0 {
            out.push_str(&format!(" + {} uncommitted", r.dirty_files_overlaid));
        }
        out.push('\n');
    }

    for note in &r.notes {
        out.push_str(&format!("Note: {note}\n"));
    }

    if !r.symbols.is_empty() {
        out.push_str("\n## Symbols\n");
        for s in &r.symbols {
            let dirty = if s.dirty { " [uncommitted]" } else { "" };
            let test = if s.is_test { " [test]" } else { "" };
            out.push_str(&format!(
                "- {} ({}) — {}:{}-{}{}{}\n",
                s.qualified_name, s.kind, s.file_path, s.start_line, s.end_line, dirty, test
            ));
            if let Some(sig) = &s.signature {
                out.push_str(&format!("  `{sig}`\n"));
            }
        }
    }

    if !r.paths.is_empty() {
        out.push_str("\n## Call Paths\n");
        for p in &r.paths {
            let chain: Vec<String> = p
                .steps
                .iter()
                .map(|s| format!("{} ({}:{})", s.qualified_name, s.file_path, s.start_line))
                .collect();
            out.push_str(&format!("- {}\n", chain.join(" -> ")));
        }
    }

    if !r.callers.is_empty() {
        out.push_str("\n## Callers / Dependents\n");
        for h in &r.callers {
            let prov = if h.provenance == EdgeProvenance::Scip {
                " [SCIP]"
            } else {
                ""
            };
            let via = h
                .via
                .as_deref()
                .map(|v| format!(" via {v}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "- [d{}] {} ({}) {}:{} ({}{}{})\n",
                h.depth,
                h.symbol.qualified_name,
                h.symbol.kind,
                h.symbol.file_path,
                h.symbol.start_line,
                h.edge_kind,
                via,
                prov
            ));
        }
    }

    if !r.callees.is_empty() {
        out.push_str("\n## Callees / Dependencies\n");
        for h in &r.callees {
            let prov = if h.provenance == EdgeProvenance::Scip {
                " [SCIP]"
            } else {
                ""
            };
            out.push_str(&format!(
                "- [d{}] {} ({}) {}:{} ({}{})\n",
                h.depth,
                h.symbol.qualified_name,
                h.symbol.kind,
                h.symbol.file_path,
                h.symbol.start_line,
                h.edge_kind,
                prov
            ));
        }
    }

    if !r.tests.is_empty() {
        out.push_str("\n## Relevant Tests\n");
        for t in &r.tests {
            out.push_str(&format!(
                "- {} ({}:{}-{})\n",
                t.qualified_name, t.file_path, t.start_line, t.end_line
            ));
        }
    }

    if !r.snippets.is_empty() {
        out.push_str("\n## Source\n");
        for sn in &r.snippets {
            let dirty = if sn.dirty { " [uncommitted]" } else { "" };
            out.push_str(&format!(
                "### {}:{}-{}{}\n```\n{}```\n",
                sn.file_path, sn.start_line, sn.end_line, dirty, sn.content
            ));
        }
    }

    if r.symbols.is_empty() && r.callers.is_empty() && r.callees.is_empty() && r.paths.is_empty() {
        out.push_str("\nNo matching symbols found.\n");
    }

    out
}
