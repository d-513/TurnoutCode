//! End-to-end: dirty git worktree -> snapshot -> (blob transfer) -> hydrate onto a clean
//! clone at `base_commit` -> byte-for-byte identical working tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use turnout_cas::{BlobStore, hydrate, snapshot, walker};
use turnout_protocol::config::RepoConfig;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn write(root: &Path, rel: &str, bytes: impl AsRef<[u8]>) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// All files under `root`, skipping `.git` and the given top-level dirs.
fn tree(root: &Path, skip: &[&str]) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, skip: &[&str], out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == ".git" || skip.contains(&rel.as_str()) {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                walk(root, &p, skip, out);
            } else {
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, skip, &mut out);
    out
}

fn init_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    write(
        dir,
        ".gitignore",
        "target/\n.env\n.env.*\n!.env.example\nsecrets/\n*.log\n",
    );
    write(dir, ".env.example", "EXAMPLE=1\n");
    write(dir, "README.md", "# demo\n");
    write(dir, "src/lib.rs", "pub fn a() {}\n");
    write(dir, "src/old.rs", "// to be renamed\npub fn old() {}\n");
    write(dir, "src/gone.rs", "// deleted in worktree\n");
    write(dir, "src/staged_gone.rs", "// git rm\n");
    write(dir, "docs/only/file.md", "only file in dir\n");
    write(dir, "becomes_dir", "file that becomes a directory\n");
    write(dir, "bin.dat", [0u8, 159, 146, 150, 255, 0, 1]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn make_dirty(dir: &Path) {
    write(dir, "README.md", "# demo\nmodified (unstaged)\n");
    write(dir, "src/lib.rs", "pub fn a() { /* staged */ }\n");
    git(dir, &["add", "src/lib.rs"]);
    write(
        dir,
        "src/lib.rs",
        "pub fn a() { /* staged then modified */ }\n",
    );
    git(dir, &["mv", "src/old.rs", "src/new_name.rs"]);
    write(
        dir,
        "src/new_name.rs",
        "// renamed + edited\npub fn new() {}\n",
    );
    std::fs::remove_file(dir.join("src/gone.rs")).unwrap();
    git(dir, &["rm", "-q", "src/staged_gone.rs"]);
    std::fs::remove_file(dir.join("docs/only/file.md")).unwrap();
    std::fs::remove_file(dir.join("becomes_dir")).unwrap();
    write(dir, "becomes_dir/child.txt", "now a dir\n");
    write(dir, "src/added.rs", "// staged new file\n");
    git(dir, &["add", "src/added.rs"]);
    write(
        dir,
        "untracked/deep/dir with space/ünï.txt",
        "untracked unicode\n",
    );
    write(dir, "bin.dat", [255u8, 254, 0, 0, 7]);
    // Ignored: env files carried, build output + logs not.
    write(dir, ".env", "SECRET=1\n");
    write(dir, "apps/web/.env.local", "VITE_X=2\n");
    write(dir, "secrets/creds.json", "{\"k\":1}\n"); // literal include_ignored
    write(dir, "target/debug/out.bin", "build artifact");
    write(dir, "debug.log", "noise");
}

#[tokio::test]
async fn snapshot_then_hydrate_reproduces_dirty_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src_repo");
    init_repo(&src);
    let base = git(&src, &["rev-parse", "HEAD"]).trim().to_owned();
    make_dirty(&src);

    let cfg = RepoConfig {
        include_ignored: vec!["secrets/creds.json".into()],
        ..Default::default()
    };
    let src_store = BlobStore::open(tmp.path().join("src_blobs")).await.unwrap();
    let snap = snapshot::snapshot_worktree(&src, &src_store, "feat/x", 7, &cfg)
        .await
        .unwrap();
    let m = &snap.manifest;

    assert_eq!(m.seq, 7);
    assert_eq!(m.branch, "feat/x");
    assert_eq!(m.base_commit, base);
    let files: Vec<_> = m.files.keys().map(String::as_str).collect();
    assert_eq!(
        files,
        vec![
            "README.md",
            "becomes_dir/child.txt",
            "bin.dat",
            "src/added.rs",
            "src/lib.rs",
            "src/new_name.rs",
            "untracked/deep/dir with space/ünï.txt",
        ]
    );
    assert_eq!(
        m.deleted,
        vec![
            "becomes_dir",
            "docs/only/file.md",
            "src/gone.rs",
            "src/old.rs",
            "src/staged_gone.rs",
        ]
    );
    let env: Vec<_> = m.env_files.keys().map(String::as_str).collect();
    assert_eq!(
        env,
        vec![".env", "apps/web/.env.local", "secrets/creds.json"]
    );
    assert_eq!(snap.blobs.len(), m.blob_hashes().len());

    // Manifest survives JSON (as stored in `cas_snapshots.manifest_json`).
    let json = serde_json::to_string(m).unwrap();
    let m: turnout_protocol::cas::CasManifest = serde_json::from_str(&json).unwrap();

    // Target node: clean clone at base_commit, separate blob store filled via verified puts.
    let dst = tmp.path().join("dst_repo");
    git(
        tmp.path(),
        &["clone", "-q", src.to_str().unwrap(), dst.to_str().unwrap()],
    );
    git(&dst, &["checkout", "-q", "--detach", &m.base_commit]);
    let dst_store = BlobStore::open(tmp.path().join("dst_blobs")).await.unwrap();
    let hashes: Vec<_> = m.blob_hashes().into_iter().cloned().collect();
    let missing = dst_store.missing(&hashes).await;
    assert_eq!(missing.len(), hashes.len());
    for h in &missing {
        let (f, _) = src_store.open_blob(h).await.unwrap();
        dst_store.put_verified(h, f).await.unwrap();
    }
    assert!(dst_store.missing(&hashes).await.is_empty());

    hydrate::apply_manifest(&dst, &dst_store, &m).await.unwrap();

    let skip = ["target", "debug.log"];
    assert_eq!(tree(&src, &skip), tree(&dst, &skip));
    assert!(!dst.join("docs").exists(), "emptied dir should be pruned");

    // Re-snapshotting the hydrated tree yields the same content addresses.
    let again = snapshot::snapshot_worktree(&dst, &dst_store, "feat/x", 8, &cfg)
        .await
        .unwrap();
    assert_eq!(again.manifest.files, m.files);
    assert_eq!(again.manifest.env_files, m.env_files);
    assert_eq!(again.manifest.deleted, m.deleted);

    // Hydration is idempotent.
    hydrate::apply_manifest(&dst, &dst_store, &m).await.unwrap();
    assert_eq!(tree(&src, &skip), tree(&dst, &skip));
}

#[tokio::test]
async fn clean_tree_gives_empty_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("r");
    init_repo(&repo);
    let d = walker::dirty_tree(&repo).await.unwrap();
    assert!(d.changed.is_empty() && d.deleted.is_empty());
    assert_eq!(d.head_commit.len(), 40);
    let store = BlobStore::open(tmp.path().join("b")).await.unwrap();
    let s = snapshot::snapshot_worktree(&repo, &store, "main", 1, &RepoConfig::default())
        .await
        .unwrap();
    assert!(s.manifest.files.is_empty() && s.manifest.env_files.is_empty());
    assert!(s.blobs.is_empty());
}

#[tokio::test]
async fn not_a_repo_is_git_error() {
    let tmp = tempfile::tempdir().unwrap();
    let err = walker::dirty_tree(tmp.path()).await.unwrap_err();
    assert!(matches!(err, turnout_cas::CasError::Git { .. }), "{err}");
}

#[tokio::test]
async fn glob_include_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let repo: PathBuf = tmp.path().join("r");
    init_repo(&repo);
    write(&repo, "x.log", "log");
    write(&repo, "nested/y.log", "log2");
    let cfg = RepoConfig {
        include_ignored: vec!["*.log".into()],
        ..Default::default()
    };
    let store = BlobStore::open(tmp.path().join("b")).await.unwrap();
    let s = snapshot::snapshot_worktree(&repo, &store, "main", 1, &cfg)
        .await
        .unwrap();
    let env: Vec<_> = s.manifest.env_files.keys().map(String::as_str).collect();
    assert_eq!(env, vec!["nested/y.log", "x.log"]);
}

#[tokio::test]
async fn unborn_head_snapshots_with_empty_base() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    git(&wt, &["init", "-q", "-b", "main"]);
    std::fs::write(wt.join("new.txt"), "hi").unwrap();
    let store = BlobStore::open(tmp.path().join("store")).await.unwrap();
    let snap = snapshot::snapshot_worktree(&wt, &store, "main", 1, &RepoConfig::default())
        .await
        .unwrap();
    assert_eq!(snap.manifest.base_commit, "");
    assert!(snap.manifest.files.contains_key("new.txt"));
}
