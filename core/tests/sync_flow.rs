//! Two-device sync flow over a real (local, bare) git remote.
//!
//! Covers AC-12: after pulling someone else's changes, a local edit must not wipe
//! them out. The remote is a bare repository on disk, so no network is involved and
//! the test is fast and deterministic.

use std::path::Path;
use std::process::Command;

use securefox_core::git_sync::GitSync;
use securefox_core::models::{Item, Vault};
use securefox_core::storage::VaultStorage;

const PASSWORD: &str = "test-master-password";

fn git(args: &[&str], cwd: &Path) {
    let status = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "SecureFox Test")
        .env("GIT_AUTHOR_EMAIL", "test@securefox.local")
        .env("GIT_COMMITTER_NAME", "SecureFox Test")
        .env("GIT_COMMITTER_EMAIL", "test@securefox.local")
        .output()
        .expect("git must be installed to run this test");

    assert!(
        status.status.success(),
        "git {:?} failed: {} {} ",
        args,
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr),
    );
}

fn seed_vault(dir: &Path, item_name: &str) {
    let mut vault = Vault::new();
    vault.add_item(Item::new_login(item_name));

    VaultStorage::with_path(dir.join("vault.sf"))
        .save(&vault, PASSWORD)
        .expect("seed vault");
}

fn names(dir: &Path) -> Vec<String> {
    let vault = VaultStorage::with_path(dir.join("vault.sf"))
        .load(PASSWORD)
        .expect("load vault");

    let mut names: Vec<String> = vault.items.into_iter().map(|item| item.name).collect();
    names.sort();
    names
}

#[test]
fn pull_brings_remote_changes_and_local_edits_survive() {
    let root = tempfile::tempdir().expect("tempdir");
    let remote_dir = root.path().join("remote.git");
    let device_a = root.path().join("device-a");
    let device_b = root.path().join("device-b");

    std::fs::create_dir_all(&device_a).unwrap();

    // --- fixture: a bare remote plus device A's initial state -------------------
    git(&["init", "--bare", remote_dir.to_str().unwrap()], root.path());

    seed_vault(&device_a, "Alpha");
    git(&["init", "-q"], &device_a);
    git(&["checkout", "-q", "-b", "main"], &device_a);
    git(&["add", "-A"], &device_a);
    git(&["commit", "-qm", "initial vault"], &device_a);
    git(&["remote", "add", "origin", remote_dir.to_str().unwrap()], &device_a);
    git(&["push", "-q", "-u", "origin", "main"], &device_a);

    // --- device B joins by cloning the remote ----------------------------------
    git(&["clone", "-q", remote_dir.to_str().unwrap(), device_b.to_str().unwrap()], root.path());
    assert_eq!(names(&device_b), vec!["Alpha".to_string()]);

    // Device B edits and pushes through our code, not through the git CLI.
    {
        let mut vault = VaultStorage::with_path(device_b.join("vault.sf"))
            .load(PASSWORD)
            .expect("load B");
        vault.add_item(Item::new_login("FromBeta"));
        VaultStorage::with_path(device_b.join("vault.sf"))
            .save(&vault, PASSWORD)
            .expect("save B");

        let sync_b = GitSync::init(&device_b).expect("open B");
        sync_b
            .auto_commit_push("B: add entry")
            .expect("B push must succeed");
    }

    // --- device A pulls: it must observe B's entry ----------------------------
    {
        let sync_a = GitSync::init(&device_a).expect("open A");

        // State is intentionally computed offline, so until A fetches it still sees
        // its last-known upstream ref and reports `clean`. Only a network call can
        // reveal that the remote moved — which is exactly why `sync status --fetch`
        // exists and why `pull` must be the thing that decides.
        assert_eq!(
            sync_a.detect_state().as_str(),
            "clean",
            "offline state must be based on the cached upstream ref"
        );

        assert!(
            sync_a.has_remote_updates().expect("fetch must succeed"),
            "a fetch must reveal B's push"
        );

        sync_a.pull().expect("A pull must succeed");
        assert_eq!(
            sync_a.detect_state().as_str(),
            "clean",
            "A should be in sync after pulling"
        );
    }

    assert_eq!(
        names(&device_a),
        vec!["Alpha".to_string(), "FromBeta".to_string()],
        "pulled change must be present on A"
    );

    // --- A edits on top of the pulled state, then pushes -----------------------
    {
        let mut vault = VaultStorage::with_path(device_a.join("vault.sf"))
            .load(PASSWORD)
            .expect("load A");
        vault.add_item(Item::new_login("FromAlpha"));
        VaultStorage::with_path(device_a.join("vault.sf"))
            .save(&vault, PASSWORD)
            .expect("save A");

        let sync_a = GitSync::init(&device_a).expect("reopen A");
        sync_a
            .auto_commit_push("A: add entry")
            .expect("A push must succeed");
    }

    // The decisive assertion: A's write did not silently drop B's entry.
    assert_eq!(
        names(&device_a),
        vec![
            "Alpha".to_string(),
            "FromAlpha".to_string(),
            "FromBeta".to_string()
        ]
    );

    // And B can pull both back.
    {
        let sync_b = GitSync::init(&device_b).expect("reopen B");
        sync_b.pull().expect("B pull must succeed");
    }

    assert_eq!(
        names(&device_b),
        vec![
            "Alpha".to_string(),
            "FromAlpha".to_string(),
            "FromBeta".to_string()
        ]
    );
}
