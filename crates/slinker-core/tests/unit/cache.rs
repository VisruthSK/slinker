use super::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Entry {
    value: usize,
}

fn cache(directory: &std::path::Path) -> Cache {
    Cache::new(CacheLocation::Directory(directory.into()), "schema").unwrap()
}

fn key(name: &str) -> ArtifactKey {
    ArtifactKey {
        kind: ArtifactKind::Index,
        package: None,
        digest: Digest::of(name),
    }
}

#[test]
fn published_entries_survive_independent_invocations() {
    let directory = tempfile::tempdir().unwrap();
    for value in 0..12 {
        cache(directory.path()).publish(&key(&format!("entry-{value}")), &Entry { value });
    }
    let cache = cache(directory.path());
    for value in 0..12 {
        assert_eq!(
            cache.read::<Entry>(&key(&format!("entry-{value}"))),
            Some(Entry { value })
        );
    }
}

#[test]
fn removing_a_package_deletes_every_kind_of_its_artifacts_and_nothing_else() {
    const KINDS: [ArtifactKind; 5] = [
        ArtifactKind::Index,
        ArtifactKind::Binding,
        ArtifactKind::Environment,
        ArtifactKind::Normalization,
        ArtifactKind::Dispatch,
    ];
    let artifact = |kind, package: Option<&str>| ArtifactKey {
        kind,
        package: package.map(PackageName::from),
        digest: Digest::of("shared"),
    };
    let directory = tempfile::tempdir().unwrap();
    {
        let cache = cache(directory.path());
        for kind in KINDS {
            for package in [Some("removed"), Some("removed2"), None] {
                cache.publish(&artifact(kind, package), &Entry { value: 1 });
            }
        }
    }
    let removed = cache(directory.path())
        .remove_package(&PackageName::from("removed"))
        .unwrap();
    assert_eq!(removed, KINDS.len());
    let cache = cache(directory.path());
    for kind in KINDS {
        assert_eq!(cache.read::<Entry>(&artifact(kind, Some("removed"))), None);
        for package in [Some("removed2"), None] {
            assert_eq!(
                cache.read::<Entry>(&artifact(kind, package)),
                Some(Entry { value: 1 })
            );
        }
    }
}

#[test]
fn concurrent_publication_keeps_one_complete_immutable_entry() {
    let directory = tempfile::tempdir().unwrap();
    let cache = Arc::new(cache(directory.path()));
    let writers = (0..8)
        .map(|value| {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || cache.publish(&key("entry"), &Entry { value }))
        })
        .collect::<Vec<_>>();
    for writer in writers {
        writer.join().unwrap();
    }
    let winner = cache.read::<Entry>(&key("entry")).unwrap();
    assert!(winner.value < 8);
    cache.publish(&key("entry"), &Entry { value: 99 });
    assert_eq!(cache.read::<Entry>(&key("entry")), Some(winner.clone()));
    drop(cache);
    assert_eq!(
        self::cache(directory.path()).read::<Entry>(&key("entry")),
        Some(winner)
    );
}

#[test]
fn malformed_serialized_entry_is_a_miss_without_hiding_valid_entries() {
    let directory = tempfile::tempdir().unwrap();
    {
        cache(directory.path()).publish(&key("valid"), &Entry { value: 42 });
    }
    let database = Connection::open(directory.path().join("analysis/schema/cache.sqlite")).unwrap();
    database
        .execute(
            "INSERT INTO artifacts(kind,package,key,bytes,digest) VALUES ('index','',?1,?2,?3)",
            (
                Digest::of("corrupt").as_str(),
                b"{truncated".as_slice(),
                Digest::of(b"{truncated").as_str(),
            ),
        )
        .unwrap();
    drop(database);
    let cache = cache(directory.path());
    assert_eq!(cache.read::<Entry>(&key("corrupt")), None);
    assert_eq!(
        cache.read::<Entry>(&key("valid")),
        Some(Entry { value: 42 })
    );
}

#[test]
fn damaged_database_is_a_disposable_cache_miss() {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir_all(directory.path().join("analysis/schema")).unwrap();
    fs::write(
        directory.path().join("analysis/schema/cache.sqlite"),
        b"not a database",
    )
    .unwrap();
    let cache = cache(directory.path());
    assert_eq!(cache.read::<Entry>(&key("entry")), None);
    cache.publish(&key("entry"), &Entry { value: 42 });
    assert_eq!(cache.read::<Entry>(&key("entry")), None);
}

#[test]
fn changed_bytes_that_still_decode_are_not_trusted_and_can_be_replaced() {
    let directory = tempfile::tempdir().unwrap();
    {
        cache(directory.path()).publish(&key("entry"), &Entry { value: 42 });
    }
    let database = Connection::open(directory.path().join("analysis/schema/cache.sqlite")).unwrap();
    let changed = serde_json::to_vec(&Entry { value: 43 }).unwrap();
    database
        .execute("UPDATE artifacts SET bytes=?1", [changed])
        .unwrap();
    drop(database);
    let cache = cache(directory.path());
    assert_eq!(cache.read::<Entry>(&key("entry")), None);
    cache.publish(&key("entry"), &Entry { value: 42 });
    assert_eq!(
        cache.read::<Entry>(&key("entry")),
        Some(Entry { value: 42 })
    );
}

#[test]
fn disabled_cache_never_retains_entries() {
    let cache = Cache::new(CacheLocation::Disabled, "schema").unwrap();
    cache.publish(&key("entry"), &Entry { value: 42 });
    assert_eq!(cache.read::<Entry>(&key("entry")), None);
    assert_eq!(cache.remove_package(&PackageName::from("any")).unwrap(), 0);
}

#[test]
fn concurrent_reports_of_one_package_are_all_saved_whole() {
    let directory = tempfile::tempdir().expect("cache directory");
    let location = CacheLocation::Directory(directory.path().to_path_buf());
    let reports = (b'a'..b'i')
        .map(|letter| vec![letter; 4096])
        .collect::<Vec<_>>();
    std::thread::scope(|scope| {
        for report in &reports {
            scope.spawn(|| {
                for _ in 0..50 {
                    save_report(&location, "linkroot", report).expect("save report");
                }
            });
        }
    });
    let path = save_report(&location, "other", b"other")
        .expect("save report")
        .expect("report path");
    let saved = std::fs::read(path.with_file_name("linkroot.json")).expect("saved report");
    assert!(reports.contains(&saved));
}
