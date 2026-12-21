//! Commit messages that Hub and nodes both make: the style of a repository's recent history, and
//! a message made from the changed files for when no agent writes one.

use crate::{api::FileStatus, config::CommitStyle};

/// How many recent subjects show a repository's style.
pub const RECENT: usize = 20;

/// Most recent subjects are Conventional Commits (`feat(ui): …`).
pub fn conventional(subjects: &[String]) -> bool {
    let n = subjects.iter().filter(|s| is_conventional(s)).count();
    n > 0 && n * 2 >= subjects.len()
}

fn is_conventional(subject: &str) -> bool {
    let Some((head, rest)) = subject.split_once(": ") else {
        return false;
    };
    let head = head.strip_suffix('!').unwrap_or(head);
    let kind = match head.split_once('(') {
        Some((kind, scope)) => match scope.strip_suffix(')') {
            Some(scope) if !scope.is_empty() => kind,
            _ => return false,
        },
        None => head,
    };
    (2..=12).contains(&kind.len())
        && kind.chars().all(|c| c.is_ascii_lowercase())
        && !rest.trim().is_empty()
}

/// Directories that say nothing about what a file belongs to.
const GENERIC: &[&str] = &[
    "src", "lib", "libs", "crates", "apps", "packages", "pkg", "cmd", "internal", "app", "modules",
    "services", "source", "sources",
];

/// What a file belongs to: its first telling directory, else its name.
fn area(path: &str) -> &str {
    let mut parts: Vec<&str> = path.split('/').collect();
    let name = parts.pop().unwrap_or(path);
    parts
        .into_iter()
        .find(|d| !GENERIC.contains(d))
        .unwrap_or(name)
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `a`, `a and b`, `a, b and c`.
fn list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Unique, most frequent first, then in order of appearance.
fn ranked<'a>(items: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen: Vec<(&str, usize)> = Vec::new();
    for i in items {
        match seen.iter_mut().find(|(s, _)| *s == i) {
            Some((_, n)) => *n += 1,
            None => seen.push((i, 1)),
        }
    }
    seen.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    seen.into_iter().map(|(s, _)| s).collect()
}

/// A plain message from the changed files, in the style `.turnout.toml` names, else the repository's: "Update a.rs and b.rs",
/// "Add hub, web and 2 more", "docs: update README.md".
pub fn fallback(
    files: &[(String, FileStatus)],
    subjects: &[String],
    style: Option<CommitStyle>,
) -> String {
    let files: Vec<_> = files
        .iter()
        .filter(|(_, s)| *s != FileStatus::Env)
        .collect();
    let all = |want: FileStatus| !files.is_empty() && files.iter().all(|(_, s)| *s == want);
    let verb = if all(FileStatus::Added) {
        "Add"
    } else if all(FileStatus::Deleted) {
        "Remove"
    } else if all(FileStatus::Renamed) {
        "Rename"
    } else {
        "Update"
    };
    let what = if files.is_empty() {
        "files".to_owned()
    } else if files.len() <= 3 {
        list(&ranked(files.iter().map(|(p, _)| name(p))))
    } else {
        let areas = ranked(files.iter().map(|(p, _)| area(p)));
        match areas.len() {
            0..=3 => list(&areas),
            n => format!("{} and {} more", areas[..2].join(", "), n - 2),
        }
    };
    if style != Some(CommitStyle::Conventional) && !conventional(subjects) {
        return format!("{verb} {what}");
    }
    let docs = files.iter().all(|(p, _)| p.ends_with(".md"));
    let kind = if docs && !files.is_empty() {
        "docs"
    } else {
        "chore"
    };
    format!("{kind}: {} {what}", verb.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use FileStatus::*;

    fn files(f: &[(&str, FileStatus)]) -> Vec<(String, FileStatus)> {
        f.iter().map(|(p, s)| ((*p).to_owned(), *s)).collect()
    }

    fn subjects(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn detects_conventional_commits() {
        assert!(conventional(&subjects(&[
            "feat(ui): add a button",
            "fix: crash on start",
            "Merge branch 'x'",
        ])));
        assert!(conventional(&subjects(&["refactor!: drop the old API"])));
        assert!(!conventional(&subjects(&[
            "Add a button",
            "Fix: crash",
            "feat: x"
        ])));
        assert!(!conventional(&subjects(&["Note: this is prose", "Update"])));
        assert!(!conventional(&[]));
        assert!(!is_conventional("feat(): empty scope"));
    }

    #[test]
    fn names_few_files() {
        let none: Vec<String> = vec![];
        assert_eq!(
            fallback(&files(&[("README.md", Modified)]), &none, None),
            "Update README.md"
        );
        assert_eq!(
            fallback(
                &files(&[("src/a.rs", Added), ("src/b.rs", Added), (".env", Env)]),
                &none,
                None
            ),
            "Add a.rs and b.rs"
        );
        assert_eq!(
            fallback(&files(&[("old.txt", Deleted)]), &none, None),
            "Remove old.txt"
        );
        assert_eq!(fallback(&[], &none, None), "Update files");
    }

    #[test]
    fn names_areas_of_many_files() {
        let none: Vec<String> = vec![];
        let f = files(&[
            ("crates/hub/src/a.rs", Modified),
            ("crates/hub/src/b.rs", Modified),
            ("apps/web/src/c.tsx", Added),
            ("README.md", Modified),
        ]);
        assert_eq!(fallback(&f, &none, None), "Update hub, web and README.md");
        let f = files(&[
            ("a/1", Modified),
            ("b/1", Modified),
            ("c/1", Modified),
            ("d/1", Modified),
            ("d/2", Modified),
        ]);
        assert_eq!(fallback(&f, &none, None), "Update d, a and 2 more");
    }

    #[test]
    fn follows_conventional_style() {
        let conv = subjects(&["feat: a", "fix(x): b"]);
        assert_eq!(
            fallback(&files(&[("src/main.rs", Modified)]), &conv, None),
            "chore: update main.rs"
        );
        assert_eq!(
            fallback(&files(&[("docs/a.md", Added)]), &conv, None),
            "docs: add a.md"
        );
        // The repo's `.turnout.toml` asks for it, whatever its history looks like.
        let style = Some(CommitStyle::Conventional);
        assert_eq!(
            fallback(&files(&[("src/main.rs", Modified)]), &[], style),
            "chore: update main.rs"
        );
    }
}
