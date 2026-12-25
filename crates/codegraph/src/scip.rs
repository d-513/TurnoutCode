//! Zero-dependency SCIP index ingestion (protobuf wire format + JSON).
//!
//! Inspired by SpannerCG's `scip-adapter.ts`:
//! - Tree-sitter remains the sole producer of symbol nodes and spans.
//! - SCIP occurrences and symbol relationships upgrade cross-file edges to compiler-verified
//!   (`EdgeProvenance::Scip`), matching occurrences to the innermost enclosing tree-sitter node
//!   by `[start_line, end_line]` span.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// SCIP SymbolRole bitflags (per `scip.proto`).
const ROLE_DEFINITION: u64 = 0x1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipIndex {
    pub tool_name: Option<String>,
    pub tool_version: Option<String>,
    pub documents: Vec<ScipDocument>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipDocument {
    pub relative_path: String,
    pub occurrences: Vec<ScipOccurrence>,
    pub symbols: Vec<ScipSymbolInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipOccurrence {
    /// 1-based start line (converted from SCIP's 0-based lines during decode).
    pub line: u32,
    pub symbol: String,
    pub is_definition: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipSymbolInfo {
    pub symbol: String,
    pub relationships: Vec<ScipRelationship>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScipRelationship {
    pub symbol: String,
    pub is_implementation: bool,
    pub is_reference: bool,
    pub is_type_definition: bool,
}

/// Compiler-verified file/line edge distilled from a SCIP index, stored in SQLite so future
/// branch re-indexes automatically re-apply SCIP accuracy.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScipResolvedEdge {
    pub source_file: String,
    pub source_line: u32,
    pub target_file: String,
    pub target_line: u32,
    /// `calls`, `references`, `implements`, `extends`.
    pub kind: String,
    pub scip_symbol: String,
}

/// Decode either a JSON-formatted SCIP index or a standard binary protobuf `.scip` file.
pub fn parse_scip(bytes: &[u8]) -> anyhow::Result<ScipIndex> {
    let trimmed = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(bytes, |i| &bytes[i..]);
    if trimmed.starts_with(b"{") {
        return parse_scip_json(trimmed);
    }
    parse_scip_protobuf(bytes)
}

#[derive(Deserialize)]
struct JsonScipIndex {
    #[serde(default)]
    metadata: Option<JsonScipMeta>,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    tool_version: Option<String>,
    #[serde(default)]
    documents: Vec<JsonScipDoc>,
}

#[derive(Deserialize)]
struct JsonScipMeta {
    #[serde(default)]
    tool_info: Option<JsonToolInfo>,
}

#[derive(Deserialize)]
struct JsonToolInfo {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize)]
struct JsonScipDoc {
    relative_path: String,
    #[serde(default)]
    occurrences: Vec<JsonScipOcc>,
    #[serde(default)]
    symbols: Vec<JsonScipSym>,
}

#[derive(Deserialize)]
struct JsonScipOcc {
    #[serde(default)]
    range: Vec<u32>,
    #[serde(default)]
    line: Option<u32>,
    symbol: String,
    #[serde(default)]
    symbol_roles: u64,
    #[serde(default)]
    is_definition: bool,
}

#[derive(Deserialize)]
struct JsonScipSym {
    symbol: String,
    #[serde(default)]
    relationships: Vec<JsonScipRel>,
}

#[derive(Deserialize)]
struct JsonScipRel {
    symbol: String,
    #[serde(default)]
    is_implementation: bool,
    #[serde(default)]
    is_reference: bool,
    #[serde(default)]
    is_type_definition: bool,
}

fn parse_scip_json(bytes: &[u8]) -> anyhow::Result<ScipIndex> {
    let parsed: JsonScipIndex = serde_json::from_slice(bytes)?;
    let tool_name = parsed
        .tool_name
        .or_else(|| parsed.metadata.as_ref()?.tool_info.as_ref()?.name.clone());
    let tool_version = parsed.tool_version.or_else(|| {
        parsed
            .metadata
            .as_ref()?
            .tool_info
            .as_ref()?
            .version
            .clone()
    });
    let documents = parsed
        .documents
        .into_iter()
        .map(|d| ScipDocument {
            relative_path: normalize_path(&d.relative_path),
            occurrences: d
                .occurrences
                .into_iter()
                .filter(|o| !o.symbol.is_empty())
                .map(|o| {
                    let line = o
                        .line
                        .unwrap_or_else(|| o.range.first().copied().unwrap_or(0) + 1);
                    ScipOccurrence {
                        line: line.max(1),
                        symbol: o.symbol,
                        is_definition: o.is_definition || (o.symbol_roles & ROLE_DEFINITION) != 0,
                    }
                })
                .collect(),
            symbols: d
                .symbols
                .into_iter()
                .map(|s| ScipSymbolInfo {
                    symbol: s.symbol,
                    relationships: s
                        .relationships
                        .into_iter()
                        .map(|r| ScipRelationship {
                            symbol: r.symbol,
                            is_implementation: r.is_implementation,
                            is_reference: r.is_reference,
                            is_type_definition: r.is_type_definition,
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    Ok(ScipIndex {
        tool_name,
        tool_version,
        documents,
    })
}

// ---------------------------------------------------------------------------
// Minimal proto3 wire decoder following `scip.proto`
// ---------------------------------------------------------------------------

struct Wire<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Wire<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn done(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn varint(&mut self) -> anyhow::Result<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        loop {
            if self.pos >= self.buf.len() {
                anyhow::bail!("unexpected EOF in SCIP varint");
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            if shift < 64 {
                out |= u64::from(b & 0x7f) << shift;
            }
            if (b & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
            if shift > 70 {
                anyhow::bail!("malformed SCIP varint");
            }
        }
    }

    fn tag(&mut self) -> anyhow::Result<(u32, u8)> {
        let v = self.varint()?;
        Ok(((v >> 3) as u32, (v & 7) as u8))
    }

    fn bytes(&mut self) -> anyhow::Result<&'a [u8]> {
        let len = self.varint()? as usize;
        let end = self
            .pos
            .checked_add(len)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| anyhow::anyhow!("SCIP length-delimited field out of bounds"))?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn string(&mut self) -> anyhow::Result<String> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }

    fn skip(&mut self, wire_type: u8) -> anyhow::Result<()> {
        match wire_type {
            0 => {
                let _ = self.varint()?;
            }
            1 => {
                self.pos = self
                    .pos
                    .checked_add(8)
                    .filter(|&e| e <= self.buf.len())
                    .ok_or_else(|| anyhow::anyhow!("SCIP fixed64 out of bounds"))?;
            }
            2 => {
                let _ = self.bytes()?;
            }
            5 => {
                self.pos = self
                    .pos
                    .checked_add(4)
                    .filter(|&e| e <= self.buf.len())
                    .ok_or_else(|| anyhow::anyhow!("SCIP fixed32 out of bounds"))?;
            }
            w => anyhow::bail!("unsupported SCIP protobuf wire type {w}"),
        }
        Ok(())
    }
}

fn parse_scip_protobuf(bytes: &[u8]) -> anyhow::Result<ScipIndex> {
    let mut w = Wire::new(bytes);
    let mut out = ScipIndex::default();
    while !w.done() {
        let (field, wire) = w.tag()?;
        match (field, wire) {
            (1, 2) => {
                // Metadata
                let sub = w.bytes()?;
                let (name, ver) = read_metadata(sub)?;
                out.tool_name = name;
                out.tool_version = ver;
            }
            (2, 2) => {
                // Document
                let sub = w.bytes()?;
                out.documents.push(read_document(sub)?);
            }
            _ => w.skip(wire)?,
        }
    }
    Ok(out)
}

fn read_metadata(buf: &[u8]) -> anyhow::Result<(Option<String>, Option<String>)> {
    let mut w = Wire::new(buf);
    let (mut name, mut version) = (None, None);
    while !w.done() {
        let (field, wire) = w.tag()?;
        if field == 2 && wire == 2 {
            // ToolInfo: field 1 = name, field 2 = version
            let mut tw = Wire::new(w.bytes()?);
            while !tw.done() {
                let (tf, twire) = tw.tag()?;
                match (tf, twire) {
                    (1, 2) => name = Some(tw.string()?),
                    (2, 2) => version = Some(tw.string()?),
                    _ => tw.skip(twire)?,
                }
            }
        } else {
            w.skip(wire)?;
        }
    }
    Ok((name, version))
}

fn read_document(buf: &[u8]) -> anyhow::Result<ScipDocument> {
    let mut w = Wire::new(buf);
    let mut doc = ScipDocument::default();
    while !w.done() {
        let (field, wire) = w.tag()?;
        match (field, wire) {
            (1, 2) => doc.relative_path = normalize_path(&w.string()?),
            (2, 2) => {
                let occ = read_occurrence(w.bytes()?)?;
                if !occ.symbol.is_empty() {
                    doc.occurrences.push(occ);
                }
            }
            (3, 2) => doc.symbols.push(read_symbol_info(w.bytes()?)?),
            _ => w.skip(wire)?,
        }
    }
    Ok(doc)
}

fn read_occurrence(buf: &[u8]) -> anyhow::Result<ScipOccurrence> {
    let mut w = Wire::new(buf);
    let mut line_zero: Option<u32> = None;
    let mut symbol = String::new();
    let mut roles = 0u64;
    while !w.done() {
        let (field, wire) = w.tag()?;
        match (field, wire) {
            (1, 2) => {
                // Packed repeated int32 range [start_line, start_char, ...]
                let mut rw = Wire::new(w.bytes()?);
                if !rw.done() && line_zero.is_none() {
                    line_zero = Some(rw.varint()? as u32);
                }
            }
            (1, 0) => {
                let v = w.varint()? as u32;
                if line_zero.is_none() {
                    line_zero = Some(v);
                }
            }
            (2, 2) => symbol = w.string()?,
            (3, 0) => roles = w.varint()?,
            (8, 2) | (9, 2) => {
                // single_line_range / multi_line_range: field 1 is 0-based start line.
                let mut lw = Wire::new(w.bytes()?);
                while !lw.done() {
                    let (lf, lwire) = lw.tag()?;
                    if lf == 1 && lwire == 0 {
                        line_zero = Some(lw.varint()? as u32);
                    } else {
                        lw.skip(lwire)?;
                    }
                }
            }
            _ => w.skip(wire)?,
        }
    }
    Ok(ScipOccurrence {
        line: line_zero.unwrap_or(0) + 1,
        symbol,
        is_definition: (roles & ROLE_DEFINITION) != 0,
    })
}

fn read_symbol_info(buf: &[u8]) -> anyhow::Result<ScipSymbolInfo> {
    let mut w = Wire::new(buf);
    let mut info = ScipSymbolInfo::default();
    while !w.done() {
        let (field, wire) = w.tag()?;
        match (field, wire) {
            (1, 2) => info.symbol = w.string()?,
            (4, 2) => info.relationships.push(read_relationship(w.bytes()?)?),
            _ => w.skip(wire)?,
        }
    }
    Ok(info)
}

fn read_relationship(buf: &[u8]) -> anyhow::Result<ScipRelationship> {
    let mut w = Wire::new(buf);
    let mut rel = ScipRelationship::default();
    while !w.done() {
        let (field, wire) = w.tag()?;
        match (field, wire) {
            (1, 2) => rel.symbol = w.string()?,
            (2, 0) => rel.is_reference = w.varint()? != 0,
            (3, 0) => rel.is_implementation = w.varint()? != 0,
            (4, 0) => rel.is_type_definition = w.varint()? != 0,
            _ => w.skip(wire)?,
        }
    }
    Ok(rel)
}

fn normalize_path(p: &str) -> String {
    p.replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_owned()
}

/// Distill a decoded `ScipIndex` into concrete `(source_file, source_line) -> (target_file, target_line)`
/// edges plus the set of covered relative file paths.
pub fn distill_scip_edges(index: &ScipIndex) -> (HashSet<String>, Vec<ScipResolvedEdge>) {
    // 1. Index every symbol's definition location(s).
    let mut defs: HashMap<&str, (String, u32)> = HashMap::new();
    let mut covered_files = HashSet::new();
    for doc in &index.documents {
        if doc.relative_path.is_empty() {
            continue;
        }
        covered_files.insert(doc.relative_path.clone());
        for occ in &doc.occurrences {
            if occ.is_definition && !occ.symbol.starts_with("local ") {
                defs.entry(occ.symbol.as_str())
                    .or_insert_with(|| (doc.relative_path.clone(), occ.line));
            }
        }
    }

    let mut edges = Vec::new();
    let mut seen = HashSet::new();

    for doc in &index.documents {
        // 2. Non-definition occurrences -> references/calls to the symbol's definition.
        for occ in &doc.occurrences {
            if occ.is_definition || occ.symbol.starts_with("local ") {
                continue;
            }
            if let Some((target_file, target_line)) = defs.get(occ.symbol.as_str()) {
                // Skip trivial self-same-line references.
                if target_file == &doc.relative_path && *target_line == occ.line {
                    continue;
                }
                let kind = if occ.symbol.ends_with("().") || occ.symbol.ends_with(").") {
                    "calls"
                } else {
                    "references"
                };
                let edge = ScipResolvedEdge {
                    source_file: doc.relative_path.clone(),
                    source_line: occ.line,
                    target_file: target_file.clone(),
                    target_line: *target_line,
                    kind: kind.to_owned(),
                    scip_symbol: occ.symbol.clone(),
                };
                if seen.insert(edge.clone()) {
                    edges.push(edge);
                }
            }
        }
        // 3. Symbol relationships (e.g. trait/interface implementation).
        for sym in &doc.symbols {
            let Some((src_file, src_line)) = defs.get(sym.symbol.as_str()) else {
                continue;
            };
            for rel in &sym.relationships {
                if let Some((dst_file, dst_line)) = defs.get(rel.symbol.as_str()) {
                    let kind = if rel.is_implementation {
                        "implements"
                    } else if rel.is_type_definition {
                        "extends"
                    } else {
                        "references"
                    };
                    let edge = ScipResolvedEdge {
                        source_file: src_file.clone(),
                        source_line: *src_line,
                        target_file: dst_file.clone(),
                        target_line: *dst_line,
                        kind: kind.to_owned(),
                        scip_symbol: rel.symbol.clone(),
                    };
                    if seen.insert(edge.clone()) {
                        edges.push(edge);
                    }
                }
            }
        }
    }

    (covered_files, edges)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn encode_bytes(field: u32, data: &[u8], out: &mut Vec<u8>) {
        encode_varint((u64::from(field) << 3) | 2, out);
        encode_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    fn encode_varint_field(field: u32, val: u64, out: &mut Vec<u8>) {
        encode_varint(u64::from(field) << 3, out);
        encode_varint(val, out);
    }

    #[test]
    fn decodes_scip_protobuf_wire_format() {
        // Build a valid minimal SCIP protobuf Index with 2 documents and 1 call edge.
        let mut occ_def = Vec::new();
        let mut range_def = Vec::new();
        encode_varint(4, &mut range_def); // 0-based line 4 -> line 5
        encode_bytes(1, &range_def, &mut occ_def);
        encode_bytes(
            2,
            b"rust-analyzer cargo app 0.1 auth/verify().",
            &mut occ_def,
        );
        encode_varint_field(3, 1, &mut occ_def); // Definition

        let mut doc1 = Vec::new();
        encode_bytes(1, b"src/auth.rs", &mut doc1);
        encode_bytes(2, &occ_def, &mut doc1);

        let mut occ_ref = Vec::new();
        let mut range_ref = Vec::new();
        encode_varint(9, &mut range_ref); // 0-based line 9 -> line 10
        encode_bytes(1, &range_ref, &mut occ_ref);
        encode_bytes(
            2,
            b"rust-analyzer cargo app 0.1 auth/verify().",
            &mut occ_ref,
        );
        encode_varint_field(3, 0, &mut occ_ref); // Reference

        let mut doc2 = Vec::new();
        encode_bytes(1, b"src/api.rs", &mut doc2);
        encode_bytes(2, &occ_ref, &mut doc2);

        let mut tool = Vec::new();
        encode_bytes(1, b"rust-analyzer", &mut tool);
        encode_bytes(2, b"0.3.2000", &mut tool);
        let mut meta = Vec::new();
        encode_bytes(2, &tool, &mut meta);

        let mut index = Vec::new();
        encode_bytes(1, &meta, &mut index);
        encode_bytes(2, &doc1, &mut index);
        encode_bytes(2, &doc2, &mut index);

        let parsed = parse_scip(&index).unwrap();
        assert_eq!(parsed.tool_name.as_deref(), Some("rust-analyzer"));
        assert_eq!(parsed.documents.len(), 2);

        let (covered, edges) = distill_scip_edges(&parsed);
        assert!(covered.contains("src/auth.rs"));
        assert!(covered.contains("src/api.rs"));
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].source_file, "src/api.rs");
        assert_eq!(edges[0].source_line, 10);
        assert_eq!(edges[0].target_file, "src/auth.rs");
        assert_eq!(edges[0].target_line, 5);
        assert_eq!(edges[0].kind, "calls");
    }

    #[test]
    fn decodes_scip_json_format() {
        let json = serde_json::json!({
            "metadata": { "tool_info": { "name": "scip-typescript", "version": "0.4.0" } },
            "documents": [
                {
                    "relative_path": "src/a.ts",
                    "occurrences": [{ "range": [1, 0, 5], "symbol": "scip-ts npm pkg 1.0 a/foo().", "symbol_roles": 1 }]
                },
                {
                    "relative_path": "src/b.ts",
                    "occurrences": [{ "range": [7, 2, 5], "symbol": "scip-ts npm pkg 1.0 a/foo().", "symbol_roles": 0 }]
                }
            ]
        });
        let parsed = parse_scip(json.to_string().as_bytes()).unwrap();
        let (_, edges) = distill_scip_edges(&parsed);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].kind, "calls");
    }
}
