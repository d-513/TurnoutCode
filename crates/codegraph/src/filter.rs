//! Language detection, test-file heuristics, and built-in/user-configured file filtering.

use std::path::Path;

/// Built-in directory segments that are always skipped to avoid indexing vendored/build output.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".cache",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".tox",
    "vendor",
    "third_party",
    ".dev",
    ".artifacts",
    ".tools",
    "coverage",
    ".gradle",
    "bin",
    "obj",
    "Pods",
];

const SKIP_SUFFIXES: &[&str] = &[
    ".min.js",
    ".min.mjs",
    ".min.cjs",
    ".bundle.js",
    ".d.ts.map",
    ".js.map",
    ".pb.go",
    ".pb.rs",
    "_pb2.py",
    ".generated.ts",
    ".generated.rs",
    ".g.cs",
    ".designer.cs",
];

/// Map a file path to one of the 11 supported native tree-sitter languages.
pub fn detect_language(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some("rust"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "mjs" | "cjs" => Some("javascript"),
        "jsx" => Some("jsx"),
        "py" | "pyi" => Some("python"),
        "go" => Some("go"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "inl" => Some("cpp"),
        "cs" => Some("csharp"),
        "rb" | "rake" => Some("ruby"),
        "php" | "phtml" => Some("php"),
        _ => None,
    }
}

/// Returns true if a file should be excluded from indexing based on path, size, or user globs.
pub fn should_skip_path(
    path: &str,
    size_bytes: u64,
    max_file_bytes: u64,
    extra_globs: &[String],
) -> bool {
    if size_bytes == 0 || size_bytes > max_file_bytes {
        return true;
    }
    if detect_language(path).is_none() {
        return true;
    }
    let normalized = path.replace('\\', "/");
    for seg in normalized.split('/') {
        if SKIP_DIRS.contains(&seg) {
            return true;
        }
    }
    let lower = normalized.to_ascii_lowercase();
    if SKIP_SUFFIXES.iter().any(|s| lower.ends_with(s)) {
        return true;
    }
    for pattern in extra_globs {
        let p = pattern.trim().trim_start_matches("./");
        if p.is_empty() {
            continue;
        }
        if matches_simple_glob(&normalized, p) {
            return true;
        }
    }
    false
}

/// Quick binary check: skip files containing NUL bytes in the first 8 KiB.
pub fn is_likely_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    sample.contains(&0)
}

/// Heuristic: does this file path look like a test file?
pub fn is_test_file(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    if lower.contains("/tests/")
        || lower.contains("/__tests__/")
        || lower.contains("/test/")
        || lower.contains("/spec/")
        || lower.starts_with("tests/")
        || lower.starts_with("__tests__/")
        || lower.starts_with("test/")
        || lower.starts_with("spec/")
    {
        return true;
    }
    file_name.starts_with("test_")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
        || file_name.contains("_test.")
        || file_name.contains("_spec.")
        || file_name.ends_with("test.java")
        || file_name.ends_with("tests.java")
        || file_name.ends_with("test.cs")
        || file_name.ends_with("tests.cs")
        || file_name.ends_with("test.php")
        || file_name.ends_with("_tests.rs")
}

/// Simple glob/prefix matcher supporting `*`, `**`, and directory prefixes (`foo/`).
pub fn matches_simple_glob(path: &str, pattern: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('/') {
        return path == prefix
            || path.starts_with(pattern)
            || path.contains(&format!("/{prefix}/"));
    }
    if !pattern.contains('*') && !pattern.contains('?') {
        return path == pattern
            || path.starts_with(&format!("{pattern}/"))
            || path.ends_with(&format!("/{pattern}"));
    }
    glob_match(pattern.as_bytes(), path.as_bytes())
}

fn glob_match(pat: &[u8], text: &[u8]) -> bool {
    let (mut pi, mut ti) = (0, 0);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0;
    while ti < text.len() {
        if pi < pat.len() && pat[pi] == b'*' {
            // Collapse consecutive `*` (treats `**` as multi-segment wildcard).
            while pi < pat.len() && pat[pi] == b'*' {
                pi += 1;
            }
            star_pi = Some(pi);
            star_ti = ti;
        } else if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_languages() {
        assert_eq!(detect_language("src/main.rs"), Some("rust"));
        assert_eq!(detect_language("web/App.tsx"), Some("tsx"));
        assert_eq!(detect_language("lib/util.ts"), Some("typescript"));
        assert_eq!(detect_language("scripts/run.py"), Some("python"));
        assert_eq!(detect_language("cmd/server.go"), Some("go"));
        assert_eq!(detect_language("App.java"), Some("java"));
        assert_eq!(detect_language("core/net.c"), Some("c"));
        assert_eq!(detect_language("core/net.cpp"), Some("cpp"));
        assert_eq!(detect_language("Service.cs"), Some("csharp"));
        assert_eq!(detect_language("app/user.rb"), Some("ruby"));
        assert_eq!(detect_language("src/Index.php"), Some("php"));
        assert_eq!(detect_language("README.md"), None);
    }

    #[test]
    fn skips_vendor_and_custom_globs() {
        assert!(should_skip_path(
            "node_modules/a/index.js",
            100,
            1_000_000,
            &[]
        ));
        assert!(should_skip_path("target/debug/out.rs", 100, 1_000_000, &[]));
        assert!(should_skip_path("dist/bundle.min.js", 100, 1_000_000, &[]));
        assert!(!should_skip_path("src/lib.rs", 100, 1_000_000, &[]));
        assert!(should_skip_path(
            "apps/web/src/bindings.ts",
            100,
            1_000_000,
            &["**/bindings.ts".into()]
        ));
        assert!(should_skip_path(
            "generated/schema.ts",
            100,
            1_000_000,
            &["generated/".into()]
        ));
    }

    #[test]
    fn detects_test_files() {
        assert!(is_test_file(
            "crates/hub-tests/tests/hub/codegraph_tests.rs"
        ));
        assert!(is_test_file("apps/web/src/lib/places.test.ts"));
        assert!(is_test_file("pkg/auth/login_test.go"));
        assert!(is_test_file("tests/test_auth.py"));
        assert!(!is_test_file("crates/hub/src/auth.rs"));
    }
}
