use crate::RelayShell;
use crate::install::AgentTarget;
use crate::install::relay::*;

#[test]
fn distinguishes_linux_android_and_windows() {
    for (os, arch, target) in [
        ("Linux", "x86_64", Some(AgentTarget::LinuxX64)),
        ("Linux", "aarch64", None),
        ("Android", "x86_64", None),
        ("Android", "aarch64", Some(AgentTarget::AndroidArm64)),
    ] {
        let output = format!("login banner\n{MARKER}\n{os}\n{arch}\n/home/relay\nno\n1001\n");
        assert_eq!(
            Relay::parse(&output, RelayShell::Posix).unwrap().target,
            target
        );
    }
    let output = format!("{MARKER}\r\nWindows\r\nAMD64\r\nC:\\Users\\Relay\r\nTrue\r\n");
    let relay = Relay::parse(&output, RelayShell::Cmd).unwrap();
    assert_eq!(relay.target, Some(AgentTarget::WindowsX64));
    assert_eq!(relay.home, r"C:\Users\Relay");
    assert!(relay.legacy);
    assert_eq!(relay.uid, None);
}

#[test]
fn posix_probe_requires_the_authenticated_accounts_numeric_uid() {
    let output = format!("{MARKER}\nLinux\nx86_64\n/home/relay\nno\n");
    for uid in ["", "root", "-1", "4294967296"] {
        assert!(Relay::parse(&format!("{output}{uid}\n"), RelayShell::Posix).is_none());
    }
    assert_eq!(
        Relay::parse(&format!("{output}1001\n"), RelayShell::Posix)
            .unwrap()
            .uid,
        Some(1001)
    );
}
