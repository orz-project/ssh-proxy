use crate::ssh_config::include_glob::*;
use std::{fs, io};

#[test]
fn expands_standard_patterns_in_the_existing_order() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["a.conf", "x.conf", "中.conf", "[bracket].conf"] {
        fs::write(directory.path().join(name), "").unwrap();
    }
    fs::create_dir_all(directory.path().join("zone1/nested")).unwrap();
    fs::create_dir(directory.path().join("zone2")).unwrap();
    fs::create_dir_all(directory.path().join("x/x")).unwrap();
    fs::write(directory.path().join("x/x/f"), "").unwrap();
    for name in [
        "zone1/node0.conf",
        "zone1/node1.conf",
        "zone2/node2.conf",
        "zone1/nested/extra.conf",
    ] {
        fs::write(directory.path().join(name), "").unwrap();
    }
    for text in [
        "*.conf",
        "?.conf",
        "[!x]*.conf",
        "[[]bracket[]].conf",
        "zone?/node[0-2].conf",
        "zone*/**/*.conf",
        "zone1/**",
        "**/x/**/f",
    ] {
        let pattern = directory.path().join(text);
        let expected = glob::glob(pattern.to_str().unwrap())
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            expand(&pattern, &mut IncludeBudget::default(), 1024).unwrap(),
            expected,
            "{text}"
        );
    }
}

#[test]
fn rejects_directory_work_and_match_limits() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        fs::write(directory.path().join(name), "").unwrap();
    }
    let mut budget = IncludeBudget {
        remaining_entries: 2,
        remaining_work: 1024 * 1024,
    };
    assert_eq!(
        expand(&directory.path().join("missing*"), &mut budget, 1024)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        expand(
            &directory.path().join("*"),
            &mut IncludeBudget::default(),
            2
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidData
    );
    let name = "a".repeat(100);
    fs::write(directory.path().join(name), "").unwrap();
    let mut budget = IncludeBudget {
        remaining_entries: 100,
        remaining_work: 10_000,
    };
    assert_eq!(
        expand(
            &directory.path().join(format!("{}z", "*a".repeat(1000))),
            &mut budget,
            1024,
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidData
    );
}

#[cfg(unix)]
#[test]
fn recursive_symlink_cycles_exhaust_the_shared_budget() {
    let directory = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(directory.path(), directory.path().join("cycle")).unwrap();
    let mut budget = IncludeBudget {
        remaining_entries: 16,
        remaining_work: 1024 * 1024,
    };
    assert_eq!(
        expand(&directory.path().join("**/missing.conf"), &mut budget, 1024)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}
