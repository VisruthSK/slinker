use super::*;

#[test]
fn image_fingerprint_reads_current_bytes_even_when_length_is_unchanged() {
    let root = tempfile::tempdir().expect("fixture root");
    let path = root.path().join("R/object.rdb");
    fs::create_dir(root.path().join("R")).expect("code directory");
    fs::write(&path, b"before").expect("write first image");
    let before = fingerprint_image(root.path()).expect("fingerprint first image");
    fs::write(&path, b"after!").expect("rewrite same-length image");
    let after = fingerprint_image(root.path()).expect("fingerprint changed image");

    assert_ne!(before, after);
}

#[test]
fn image_fingerprint_covers_contents_of_analyzed_files_and_only_names_and_sizes_of_the_rest() {
    let root = tempfile::tempdir().expect("fixture root");
    let write = |path: &str, contents: &str| {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, contents).expect("write");
    };
    let fingerprint = || fingerprint_image(root.path()).expect("fingerprint");
    for path in [
        "DESCRIPTION",
        "NAMESPACE",
        "Meta/nsInfo.rds",
        "R/sysdata.rdb",
        "data/Rdata.rds",
        "libs/x64/native.dll",
    ] {
        write(path, "before");
        let before = fingerprint();
        write(path, "after!");
        assert_ne!(before, fingerprint(), "{path}");
    }

    write("help/topic.rdb", "before");
    let before = fingerprint();
    write("help/topic.rdb", "after!");
    assert_eq!(before, fingerprint());
    write("help/topic.rdb", "longer than before");
    assert_ne!(before, fingerprint());
    fs::rename(
        root.path().join("help/topic.rdb"),
        root.path().join("help/renamed.rdb"),
    )
    .expect("rename");
    write("help/renamed.rdb", "before");
    assert_ne!(before, fingerprint());
}

#[test]
fn fingerprint_fields_are_unambiguous() {
    let split = |left: &str, right: &str| Fingerprint::new("t").field(left).field(right).finish();
    assert_ne!(split("ab", "c"), split("a", "bc"));
    let listed = |items: &[&str]| Fingerprint::new("t").list(items.iter().copied()).finish();
    assert_ne!(listed(&["a", "b"]), listed(&["b", "a"]));
    assert_ne!(listed(&["a"]), listed(&["a", ""]));
    assert_eq!(listed(&["a", "b"]), listed(&["a", "b"]));
}

fn target(library: &Path) -> TargetEnvironment {
    TargetEnvironment {
        r_home: PathBuf::new(),
        target: crate::Target {
            r_version: String::new(),
            os: String::new(),
            arch: String::new(),
        },
        libraries: vec![library.to_path_buf()],
        base_bindings: Default::default(),
        base_values: Default::default(),
        base_generics: Default::default(),
        folded_by_the_compiler: Default::default(),
        compiler_names: Default::default(),
    }
}

fn install(library: &Path, name: &str) {
    let root = library.join(name);
    fs::create_dir_all(root.join("R")).expect("package root");
    fs::write(
        root.join("DESCRIPTION"),
        format!("Package: {name}\nVersion: 1.0.0\n"),
    )
    .expect("DESCRIPTION");
    fs::write(root.join("R").join(name), "original").expect("code");
}

#[test]
fn check_detects_changed_removed_and_newly_installed_packages() {
    let changes: [fn(&Path); 3] = [
        |library| fs::write(library.join("fixture/R/fixture"), "mutated!").expect("mutate"),
        |library| fs::remove_dir_all(library.join("fixture")).expect("remove"),
        |library| install(library, "absent"),
    ];
    for change in changes {
        let library = tempfile::tempdir().expect("library");
        install(library.path(), "fixture");
        install(library.path(), "stable");
        let packages = FrozenPackages::new(target(library.path()));
        for name in ["fixture", "stable", "absent"] {
            packages.locate(name).expect("locate");
        }
        packages.check().expect("unchanged packages");
        change(library.path());
        assert!(packages.check().is_err());
    }
}

#[test]
fn identity_excludes_physical_location() {
    let first = tempfile::tempdir().expect("first library");
    let second = tempfile::tempdir().expect("second library");
    for library in [first.path(), second.path()] {
        let root = library.join("fixture");
        fs::create_dir(&root).expect("package root");
        fs::write(
            root.join("DESCRIPTION"),
            "Package: fixture\nVersion: 1.0.0\n",
        )
        .expect("DESCRIPTION");
    }
    let locate = |library: &Path| {
        PackageLocator::new(target(library))
            .locate("fixture")
            .expect("locate fixture")
            .expect("fixture present")
    };

    let (first, second) = (locate(first.path()), locate(second.path()));

    assert_eq!(first.identity, second.identity);
    assert_ne!(first.location, second.location);
}
