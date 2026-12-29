use crate::ssh_config::parser::*;
use std::{fs, io};

#[test]
fn keyword_equals_and_quoted_values_follow_ssh_syntax() {
    assert_eq!(
        split("HostName = relay.example # comment").unwrap(),
        ["HostName", "relay.example"]
    );
    assert_eq!(
        split("HostName=relay.example").unwrap(),
        ["HostName", "relay.example"]
    );
    assert_eq!(
        split("IdentityFile \"a b=key\"").unwrap(),
        ["IdentityFile", "a b=key"]
    );
    assert_eq!(
        split("ProxyCommand command arg=value").unwrap(),
        ["ProxyCommand", "command", "arg=value"]
    );
    assert_eq!(
        split(r"IdentityFile a\ b\#key").unwrap(),
        ["IdentityFile", "a b#key"]
    );
}

#[test]
fn shares_include_work_across_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config");
    let included = directory.path().join("child");
    // Each pass uses about 10 MiB of the shared 16 MiB matching budget.
    let pattern = format!("Include {}*\n", "x".repeat(1024));
    fs::write(directory.path().join("a".repeat(100)), "").unwrap();
    fs::write(&included, pattern.repeat(85)).unwrap();
    fs::write(&path, "Include child\n").unwrap();
    load(&path).unwrap();

    fs::write(&path, "Include child\nInclude child\n").unwrap();
    let error = load(&path).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("Include expansion limit"));
}

#[cfg(unix)]
#[test]
fn rejects_fifo_configs_and_includes_without_waiting_for_a_writer() {
    use std::{ffi::CString, os::unix::fs::symlink, time::Duration};

    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("pipe");
    let name = CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let config = directory.path().join("config");
    fs::write(&config, "Include pipe\n").unwrap();
    let link = directory.path().join("link");
    symlink(&fifo, &link).unwrap();

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for path in [fifo, config, link] {
            let error = load(&path).err().expect("non-regular file rejected");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("普通文件"));
        }
        sender.send(()).unwrap();
    });
    receiver.recv_timeout(Duration::from_secs(2)).unwrap();
}

#[test]
fn host_listing_budget_counts_long_literals_before_classifying_them() {
    let rules = [Rule::Host(vec!["long-literal".repeat(1000)])];
    let mut budget = 100;
    let result = collect_options_with_budget(&rules, "office", Some(&mut budget));
    assert!(result.is_err());
}
