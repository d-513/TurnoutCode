//! Which Git host an origin is on, and which repository there.
//!
//! An origin belongs to the configured account of its host name, else to a host everybody knows
//! (github.com, gitlab.com, codeberg.org), else to nobody: then it is plain Git.

use super::RepoRef;
use turnout_protocol::model::ForgeKind;

/// Hosts that need no configuration to be recognised.
pub const KNOWN: &[(&str, ForgeKind)] = &[
    ("github.com", ForgeKind::Github),
    ("gitlab.com", ForgeKind::Gitlab),
    ("codeberg.org", ForgeKind::Gitea),
];

/// A remote origin URL, taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// Lower case, without port.
    pub host: String,
    /// `http(s)://`: the path may start with the host's own base path.
    pub web: bool,
    /// Without leading or trailing `/` and without `.git`.
    pub path: String,
}

/// `https://[user@]host[:port]/path`, `ssh://[user@]host[:port]/path`, `git://…`, and scp-like
/// `[user@]host:path`. `None` for folders and anything else.
pub fn parse(url: &str) -> Option<Origin> {
    let url = url.trim();
    let (authority, path, web) = if let Some((scheme, rest)) = url.split_once("://") {
        let web = match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => true,
            "ssh" | "git" | "git+ssh" | "ssh+git" => false,
            _ => return None,
        };
        let (authority, path) = rest.split_once('/')?;
        (authority, path, web)
    } else {
        // scp-like: no slash before the colon, else it is a path (`./a:b`, `/x`).
        let (authority, path) = url.split_once(':')?;
        if authority.is_empty() || authority.contains('/') || authority.contains('\\') {
            return None;
        }
        (authority, path, false)
    };
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split_once(']')?.0,
        None => host_port.split_once(':').map_or(host_port, |(h, _)| h),
    };
    if host.is_empty() {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    if path.is_empty() {
        return None;
    }
    Some(Origin {
        host: host.to_ascii_lowercase(),
        web,
        path: path.to_owned(),
    })
}

/// Host name of a base URL like `https://git.example.com:3000/gitea`.
pub fn host_of(base_url: &str) -> Option<String> {
    let rest = base_url.trim().split_once("://")?.1;
    let authority = rest.split('/').next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = host_port.split_once(':').map_or(host_port, |(h, _)| h);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// `https://host[:port][/path]` without a trailing slash; `None` if it isn't an http(s) URL.
pub fn normalize_base(base_url: &str) -> Option<String> {
    let s = base_url.trim().trim_end_matches('/');
    let (scheme, _) = s.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    host_of(s)?;
    Some(s.to_owned())
}

/// Where an origin lives: the forge, its web address and the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub kind: ForgeKind,
    /// Web base URL of the host, e.g. `https://gitlab.example.com`.
    pub web: String,
    pub repo: RepoRef,
}

/// An account (or a known host): `(kind, base_url)`.
pub trait HostLike {
    fn kind(&self) -> ForgeKind;
    fn base_url(&self) -> &str;
}

/// Match an origin against accounts first, then [`KNOWN`] hosts.
pub fn locate<'a, H: HostLike>(url: &str, hosts: &'a [H]) -> Option<(Located, Option<&'a H>)> {
    let origin = parse(url)?;
    let account = hosts
        .iter()
        .find(|h| host_of(h.base_url()).as_deref() == Some(origin.host.as_str()));
    let (kind, web) = match account {
        Some(h) => (h.kind(), normalize_base(h.base_url())?),
        None => {
            let (_, kind) = KNOWN.iter().find(|(h, _)| *h == origin.host)?;
            (*kind, format!("https://{}", origin.host))
        }
    };
    // A host under a path (`https://example.com/gitea`) has it in https origins too.
    let base_path = web
        .split_once("://")
        .and_then(|(_, r)| r.split_once('/'))
        .map(|(_, p)| p.trim_matches('/'))
        .unwrap_or_default();
    let mut path = origin.path.as_str();
    if origin.web && !base_path.is_empty() {
        path = path
            .strip_prefix(base_path)
            .and_then(|p| p.strip_prefix('/'))
            .unwrap_or(path);
    }
    let parts = path.split('/').filter(|s| !s.is_empty()).count();
    let fits = match kind {
        ForgeKind::Gitlab => parts >= 2,
        ForgeKind::Github | ForgeKind::Gitea => parts == 2,
    };
    fits.then(|| {
        (
            Located {
                kind,
                web,
                repo: RepoRef { path: path.into() },
            },
            account,
        )
    })
}

/// Path of the repository on its host, for any remote origin (known host or not).
pub fn repo_path(url: &str) -> Option<String> {
    parse(url).map(|o| o.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct H(ForgeKind, &'static str);
    impl HostLike for H {
        fn kind(&self) -> ForgeKind {
            self.0
        }
        fn base_url(&self) -> &str {
            self.1
        }
    }

    fn o(host: &str, web: bool, path: &str) -> Option<Origin> {
        Some(Origin {
            host: host.into(),
            web,
            path: path.into(),
        })
    }

    #[test]
    fn parses_urls() {
        assert_eq!(
            parse("https://github.com/o/r.git"),
            o("github.com", true, "o/r")
        );
        assert_eq!(
            parse("https://github.com/o/r/"),
            o("github.com", true, "o/r")
        );
        assert_eq!(
            parse("git@gitlab.example.com:group/sub/repo.git"),
            o("gitlab.example.com", false, "group/sub/repo")
        );
        assert_eq!(
            parse("ssh://git@Git.Example.com:2222/o/r.git"),
            o("git.example.com", false, "o/r")
        );
        assert_eq!(
            parse("https://user:pw@git.example.com:3000/gitea/o/r"),
            o("git.example.com", true, "gitea/o/r")
        );
        assert_eq!(parse("http://[::1]:3000/o/r.git"), o("::1", true, "o/r"));
        assert_eq!(parse("host:o/r"), o("host", false, "o/r"));
        for local in [
            "/home/u/repo",
            "file:///home/u/repo",
            "./a:b",
            "repo",
            "https://h/",
        ] {
            assert_eq!(parse(local), None, "{local}");
        }
        assert_eq!(
            host_of("http://localhost:3000/").as_deref(),
            Some("localhost")
        );
        assert_eq!(
            normalize_base("https://example.com/gitea/").as_deref(),
            Some("https://example.com/gitea")
        );
        assert_eq!(normalize_base("example.com"), None);
        assert_eq!(normalize_base("ssh://example.com"), None);
    }

    #[test]
    fn locates_forges() {
        let none: [H; 0] = [];
        let (l, _) = locate("git@github.com:o/r.git", &none).unwrap();
        assert_eq!(
            (l.kind, l.web.as_str(), l.repo.path.as_str()),
            (ForgeKind::Github, "https://github.com", "o/r")
        );
        let (l, _) = locate("https://gitlab.com/group/sub/repo.git", &none).unwrap();
        assert_eq!(
            (l.kind, l.repo.path.as_str()),
            (ForgeKind::Gitlab, "group/sub/repo")
        );
        assert_eq!(
            locate("https://codeberg.org/o/r", &none).unwrap().0.kind,
            ForgeKind::Gitea
        );
        // Unknown host, or a shape the forge doesn't have.
        assert!(locate("https://git.example.com/o/r", &none).is_none());
        assert!(locate("https://github.com/o", &none).is_none());
        assert!(locate("https://github.com/a/b/c", &none).is_none());
        assert!(locate("/home/u/repo", &none).is_none());

        let hosts = [
            H(ForgeKind::Gitlab, "https://gitlab.example.com:8443/"),
            H(ForgeKind::Gitea, "https://example.com/gitea"),
        ];
        // ssh on another port than the web address: the host name decides.
        let (l, h) = locate("ssh://git@gitlab.example.com:2222/a/b/c.git", &hosts).unwrap();
        assert_eq!(
            (l.kind, l.web.as_str(), l.repo.path.as_str()),
            (
                ForgeKind::Gitlab,
                "https://gitlab.example.com:8443",
                "a/b/c"
            )
        );
        assert!(h.is_some());
        let (l, _) = locate("https://example.com/gitea/o/r.git", &hosts).unwrap();
        assert_eq!((l.kind, l.repo.path.as_str()), (ForgeKind::Gitea, "o/r"));
        let (l, _) = locate("git@example.com:o/r.git", &hosts).unwrap();
        assert_eq!(l.repo.path, "o/r");
        // An account wins over what is known about a host.
        let hosts = [H(ForgeKind::Gitea, "https://github.com")];
        assert_eq!(
            locate("https://github.com/o/r", &hosts).unwrap().0.kind,
            ForgeKind::Gitea
        );
    }
}
