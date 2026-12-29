//! Exercise the actual CONIN$/ReadConsoleW backend in an isolated child console.

use super::{Language, read_prompted_line, render_auth_prompt};
use std::{
    ffi::c_void,
    io,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const CHILD_ENV: &str = "SSH_PROXY_AUTH_WINDOWS_TEST_CHILD";
const CHILD_SUCCESS: &str = "SSH_PROXY_AUTH_WINDOWS_UTF16_OK";

#[link(name = "kernel32")]
unsafe extern "system" {
    #[link_name = "CreateFileW"]
    fn create_file(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    #[link_name = "CloseHandle"]
    fn close_handle(handle: *mut c_void) -> i32;
    #[link_name = "GetConsoleMode"]
    fn get_console_mode(handle: *mut c_void, mode: *mut u32) -> i32;
    #[link_name = "GetConsoleCP"]
    fn get_console_cp() -> u32;
    #[link_name = "GetConsoleOutputCP"]
    fn get_console_output_cp() -> u32;
    #[link_name = "WriteConsoleInputW"]
    fn write_console_input(
        handle: *mut c_void,
        records: *const InputRecord,
        count: u32,
        written: *mut u32,
    ) -> i32;
}

#[derive(Clone, Copy)]
#[repr(C)]
struct KeyEvent {
    key_down: i32,
    repeat_count: u16,
    virtual_key: u16,
    scan_code: u16,
    unicode_char: u16,
    control_state: u32,
}

#[repr(C)]
union InputEvent {
    key: KeyEvent,
    storage: [u32; 4],
}

#[repr(C)]
struct InputRecord {
    event_type: u16,
    event: InputEvent,
}

struct ConsoleInput(*mut c_void);

impl Drop for ConsoleInput {
    fn drop(&mut self) {
        // SAFETY: This test owns the successful CreateFileW handle exactly once.
        unsafe { close_handle(self.0) };
    }
}

fn input_mode(input: &ConsoleInput) -> u32 {
    let mut mode = 0;
    // SAFETY: The handle remains open and mode is a live writable u32.
    let result = unsafe { get_console_mode(input.0, &mut mode) };
    assert_ne!(result, 0, "{}", io::Error::last_os_error());
    mode
}

fn console_round_trip() {
    assert_eq!(std::mem::size_of::<KeyEvent>(), 16);
    assert_eq!(std::mem::size_of::<InputRecord>(), 20);
    let name: Vec<_> = "CONIN$".encode_utf16().chain([0]).collect();
    // SAFETY: name is NUL-terminated; no security attributes or template are used.
    let handle = unsafe {
        create_file(
            name.as_ptr(),
            0xc000_0000, // GENERIC_READ | GENERIC_WRITE
            3,           // FILE_SHARE_READ | FILE_SHARE_WRITE
            std::ptr::null(),
            3, // OPEN_EXISTING
            0,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(
        handle,
        -1_isize as *mut c_void,
        "{}",
        io::Error::last_os_error()
    );
    let input = ConsoleInput(handle);
    let before_mode = input_mode(&input);
    // SAFETY: These APIs have no arguments or pointers and only read code pages.
    let before_code_pages = unsafe { (get_console_cp(), get_console_output_cp()) };
    let secret = "中文密码🔐";
    let records: Vec<_> = secret
        .encode_utf16()
        .chain([u16::from(b'\r')])
        .map(|unit| InputRecord {
            event_type: 1, // KEY_EVENT
            event: InputEvent {
                key: KeyEvent {
                    key_down: 1,
                    repeat_count: 1,
                    virtual_key: if unit == u16::from(b'\r') { 13 } else { 0 },
                    scan_code: 0,
                    unicode_char: unit,
                    control_state: 0,
                },
            },
        })
        .collect();
    let mut written = 0;
    // SAFETY: records contains correctly laid out INPUT_RECORDs, and written is
    // writable. The console belongs only to this subprocess, never its parent.
    let result = unsafe {
        write_console_input(
            input.0,
            records.as_ptr(),
            records.len() as u32,
            &mut written,
        )
    };
    assert_ne!(result, 0, "{}", io::Error::last_os_error());
    assert_eq!(written as usize, records.len());

    let prompt = render_auth_prompt("root 的密码：", false, Language::Chinese);
    let mut output = Vec::new();
    let answer = read_prompted_line(&prompt, &mut output, rpassword::read_password).unwrap();
    assert_eq!(answer, secret);
    assert_eq!(String::from_utf8(output).unwrap(), "[?] root 的密码：");
    assert!(!prompt.contains(secret));
    assert_eq!(input_mode(&input), before_mode);
    // SAFETY: As above, these calls only inspect the console code pages.
    assert_eq!(
        unsafe { (get_console_cp(), get_console_output_cp()) },
        before_code_pages
    );
}

#[test]
fn hidden_password_reader_round_trips_windows_console_utf16() {
    if std::env::var_os(CHILD_ENV).is_some() {
        console_round_trip();
        println!("{CHILD_SUCCESS}");
        return;
    }
    // CREATE_NEW_CONSOLE prevents test keystrokes and mode changes from affecting
    // any real user prompt or other tests. Captured streams do not replace CONIN$.
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::auth::windows::hidden_password_reader_round_trips_windows_console_utf16",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .creation_flags(0x0000_0010)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut timed_out = false;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            timed_out = true;
            child.kill().unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        !timed_out
            && output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains(CHILD_SUCCESS),
        "child console test failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
