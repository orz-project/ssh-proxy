use super::load;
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
fn user_and_system_files_share_the_byte_limit() {
    let temp = tempfile::tempdir().unwrap();
    let user = temp.path().join("config");
    fs::write(&user, "#".repeat(crate::config::MAX_CONFIG_BYTES)).unwrap();
    fs::write(temp.path().join("ssh_config"), "Host example\n").unwrap();
    let error = load_configs(Some(&user), Some(temp.path())).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("1 MiB"));
}

#[test]
fn system_drop_ins_ignore_hidden_backups_unless_explicitly_included() -> io::Result<()> {
    for has_main in [false, true] {
        let temp = tempfile::tempdir()?;
        let system = temp.path();
        let snippets = system.join("ssh_config.d");
        fs::create_dir(&snippets)?;
        fs::write(
            snippets.join("10-office.conf"),
            "Host office\n HostName current.example\n",
        )?;
        fs::write(
            snippets.join(".old.conf"),
            "Host office\n HostName old.example\n",
        )?;
        let main = system.join("ssh_config");
        if has_main {
            fs::write(&main, "Include ssh_config.d/*.conf\n")?;
        }

        let rules = load_configs(None, Some(system))?;
        let hosts = crate::ssh_config::list_hosts_from_rules(&rules)?;
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].hostname.as_deref(), Some("current.example"));

        fs::write(&main, "Include ssh_config.d/.*.conf\n")?;
        let rules = load_configs(None, Some(system))?;
        let hosts = crate::ssh_config::list_hosts_from_rules(&rules)?;
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].hostname.as_deref(), Some("old.example"));
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn missing_system_include_targets_do_not_hide_user_or_other_system_hosts() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    for has_main in [false, true] {
        let temp = tempfile::tempdir()?;
        let system = temp.path().join("system");
        let snippets = system.join("ssh_config.d");
        fs::create_dir_all(&snippets)?;
        let user = temp.path().join("config");
        fs::write(&user, "Host personal\n HostName personal.example\n")?;
        fs::write(
            snippets.join("10-office.conf"),
            "Host office\n HostName office.example\n",
        )?;
        symlink("missing", snippets.join("00-broken.conf"))?;
        if has_main {
            fs::write(
                system.join("ssh_config"),
                "Include ssh_config.d/00-broken.conf\nInclude ssh_config.d/*.conf\n",
            )?;
        }

        let rules = load_configs(Some(&user), Some(&system))?;
        let hosts = crate::ssh_config::list_hosts_from_rules(&rules)?;
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "personal");
        assert_eq!(hosts[0].hostname.as_deref(), Some("personal.example"));
        assert_eq!(hosts[1].alias, "office");
        assert_eq!(hosts[1].hostname.as_deref(), Some("office.example"));
    }
    Ok(())
}

#[test]
fn optional_system_includes_still_reject_directories_and_invalid_contents() -> io::Result<()> {
    for has_main in [false, true] {
        let temp = tempfile::tempdir()?;
        let system = temp.path();
        let snippets = system.join("ssh_config.d");
        fs::create_dir(&snippets)?;
        if has_main {
            fs::write(system.join("ssh_config"), "Include ssh_config.d/*.conf\n")?;
        }
        let bad = snippets.join("00-bad.conf");
        fs::create_dir(&bad)?;
        assert!(load_configs(None, Some(system)).is_err());
        fs::remove_dir(&bad)?;
        fs::write(&bad, "Host office\n HostName \"unterminated\n")?;
        let error = load_configs(None, Some(system)).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn optional_system_includes_do_not_ignore_other_filesystem_errors() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir()?;
    let system = temp.path();
    fs::create_dir(system.join("ssh_config.d"))?;
    fs::write(system.join("ssh_config"), "Include ssh_config.d/*.conf\n")?;
    symlink("00-loop.conf", system.join("ssh_config.d/00-loop.conf"))?;
    let error = load_configs(None, Some(system)).err().unwrap();
    assert_eq!(error.raw_os_error(), Some(libc::ELOOP));
    Ok(())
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
