// SPDX-License-Identifier: GPL-2.0-only
//! Hub IPC client: newline-delimited JSON-RPC 2.0 over AF_UNIX/SOCK_STREAM.
//!
//! Port of `tools/everlive/everlive_client.py` (`call`, `probe`,
//! `socket_path`, `paused_state`). Wire format is byte-identical to the
//! Python client so the Rust Hub can talk to both the C and the Rust
//! streamers during the transition:
//!
//!   request:  {"jsonrpc":"2.0","id":1,"method":M[, "params":P]}\n
//!   response: one JSON object terminated by '\n' (<= 65536 bytes)
//!
//! `params` is omitted entirely when None (the Python client only adds the
//! key when params is not None), which is why requests are built manually
//! here instead of via `ctl_proto::ctl_build_request` (that helper always
//! emits `"params":{}`).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// `MAX_FRAME` (everlive_client.py:44).
pub const MAX_FRAME: usize = 65536;

/// Resolve the control socket path, mirroring `socket_path()`:
/// `EVERLIVE_SOCKET` -> `EVERLIVE_CONTROL_SOCKET` -> runtime dir/everlive.sock.
/// The runtime-dir resolution (XDG_RUNTIME_DIR with 0700/uid checks,
/// /run/user/<euid>, /tmp/everlive-<euid>) is delegated to
/// `everlive_core::ipc`, which ports the C `resolve_socket_path()`.
pub fn socket_path() -> Option<String> {
    let mut buf = [0u8; everlive_core::ipc::IPC_PATH_MAX];
    // Core convention: 0 on success (path written NUL-terminated into buf),
    // negative errno on failure — NOT a length.
    let ret = everlive_core::ipc::ipc_resolve_socket_path(&mut buf, None);
    if ret < 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).ok().map(|s| s.to_string())
}

/// Resolve the per-card socket path (multi-card sessions), mirroring
/// `ipc_resolve_card_socket_path`.
pub fn card_socket_path(model_slug: &str, pci_bdf: Option<&str>) -> Option<String> {
    let mut buf = [0u8; everlive_core::ipc::IPC_PATH_MAX];
    // Core convention: 0 on success, negative errno on failure (see above).
    let ret = everlive_core::ipc::ipc_resolve_card_socket_path(model_slug, pci_bdf, &mut buf);
    if ret < 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).ok().map(|s| s.to_string())
}

/// Result of one `call()`: the parsed `result` object as raw JSON text.
/// Kept as raw text because status.get responses can exceed the core
/// parser's token budget; callers extract the fields they need with the
/// tolerant `json_find_value` helper.
pub struct CallResult {
    pub raw: String,
}

impl CallResult {
    pub fn get_string(&self, key: &str) -> Option<String> {
        let mut buf = [0u8; 4096];
        let n = everlive_core::json::json_get_string(&self.raw, key, &mut buf)?;
        let raw = std::str::from_utf8(&buf[..n]).ok()?;
        Some(json_unescape(raw))
    }
    pub fn get_long(&self, key: &str) -> Option<i64> {
        everlive_core::json::json_get_long(&self.raw, key)
    }
    pub fn get_double(&self, key: &str) -> Option<f64> {
        everlive_core::json::json_get_double(&self.raw, key)
    }
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        everlive_core::json::json_get_bool(&self.raw, key)
    }
    /// Raw JSON text of a nested object value, e.g. `get_raw("signal")`.
    pub fn get_raw(&self, key: &str) -> Option<String> {
        let mut buf = vec![0u8; self.raw.len() + 8];
        let n = everlive_core::json::json_get_raw(&self.raw, key, &mut buf)?;
        std::str::from_utf8(&buf[..n]).ok().map(|s| s.to_string())
    }
}

/// Escape a string for embedding as a JSON string body. Delegates to the
/// core escaper (same rules as the C/Python encoders).
fn escape_into(out: &mut String, s: &str) {
    let mut buf = vec![0u8; s.len() * 6 + 8];
    everlive_core::json::json_escape_into(&mut buf, s);
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    out.push_str(std::str::from_utf8(&buf[..n]).unwrap_or(""));
}

/// Unescape a JSON string body. The core `json_get_string` (like the C
/// library it ports) returns the raw bytes between the quotes without
/// resolving backslash escapes; the Python Hub's `json.loads` does
/// resolve them, so the Hub layer unescapes here to keep behavioral
/// parity for values containing quotes, backslashes or control chars.
pub fn json_unescape(escaped: &str) -> String {
    let bytes = escaped.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'"' => {
                    out.push(b'"');
                    i += 2;
                }
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                }
                b'/' => {
                    out.push(b'/');
                    i += 2;
                }
                b'b' => {
                    out.push(0x08);
                    i += 2;
                }
                b'f' => {
                    out.push(0x0c);
                    i += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                }
                b'u' if i + 5 < bytes.len() => {
                    let hex = |b: u8| -> Option<u32> {
                        match b {
                            b'0'..=b'9' => Some((b - b'0') as u32),
                            b'a'..=b'f' => Some((b - b'a' + 10) as u32),
                            b'A'..=b'F' => Some((b - b'A' + 10) as u32),
                            _ => None,
                        }
                    };
                    let digits = &bytes[i + 2..i + 6];
                    let mut cp: u32 = 0;
                    let mut ok = true;
                    for &d in digits {
                        match hex(d) {
                            Some(v) => cp = cp * 16 + v,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        out.push(b'\\');
                        i += 1;
                        continue;
                    }
                    i += 6;
                    // Combine UTF-16 surrogate pairs.
                    if (0xd800..0xdc00).contains(&cp)
                        && i + 5 < bytes.len()
                        && bytes[i] == b'\\'
                        && bytes[i + 1] == b'u'
                    {
                        let digits2 = &bytes[i + 2..i + 6];
                        let mut lo: u32 = 0;
                        let mut ok2 = true;
                        for &d in digits2 {
                            match hex(d) {
                                Some(v) => lo = lo * 16 + v,
                                None => {
                                    ok2 = false;
                                    break;
                                }
                            }
                        }
                        if ok2 && (0xdc00..0xe000).contains(&lo) {
                            cp = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
                            i += 6;
                        }
                    }
                    let mut buf = [0u8; 4];
                    let s = char::from_u32(cp)
                        .unwrap_or('\u{fffd}')
                        .encode_utf8(&mut buf);
                    out.extend_from_slice(s.as_bytes());
                }
                // Unknown escape: keep the backslash verbatim.
                _ => {
                    out.push(b'\\');
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Synchronously run one JSON-RPC method, mirroring `call()` exactly.
/// Returns the raw `result` object text, or None when nothing is listening
/// or the reply is unusable. Never panics.
pub fn call(
    method: &str,
    params: Option<&str>,
    path: Option<&str>,
    timeout: Duration,
) -> Option<CallResult> {
    let path = match path {
        Some(p) => p.to_string(),
        None => socket_path()?,
    };
    if !std::path::Path::new(&path).exists() {
        return None;
    }

    // Build the request exactly like json.dumps({"jsonrpc":"2.0","id":1,
    // "method":M[, "params":P]}): compact separators, params only when
    // present. `params` is passed in as raw JSON text by the caller.
    let mut req = String::with_capacity(256 + params.map_or(0, |p| p.len()));
    req.push_str("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"");
    escape_into(&mut req, method);
    req.push('"');
    if let Some(p) = params {
        req.push_str(",\"params\":");
        req.push_str(p);
    }
    req.push_str("}\n");

    let stream = UnixStream::connect(&path).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let mut stream = stream;
    stream.write_all(req.as_bytes()).ok()?;

    let deadline = Instant::now() + timeout;
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        if buf.len() > MAX_FRAME {
            return None;
        }
        if buf.contains(&b'\n') {
            break;
        }
        if Instant::now() >= deadline {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    }
    let nl = buf.iter().position(|&b| b == b'\n')?;
    let message = std::str::from_utf8(&buf[..nl]).ok()?;

    // Extract the "result" member; the Python client only accepts a dict.
    let mut raw = vec![0u8; message.len() + 8];
    let n = everlive_core::json::json_find_value(message, "result", &mut raw)?;
    let result = std::str::from_utf8(&raw[..n]).ok()?;
    if !result.trim_start().starts_with('{') {
        return None;
    }
    Some(CallResult {
        raw: result.to_string(),
    })
}

/// `probe()`: ask a running streamer who it is (the `hello` method).
pub fn probe(timeout: Duration, path: Option<&str>) -> Option<CallResult> {
    call("hello", None, path, timeout)
}

/// `status.get` convenience wrapper.
pub fn status_get(path: Option<&str>, timeout: Duration) -> Option<CallResult> {
    call("status.get", None, path, timeout)
}

/// `input.set` convenience wrapper (1-based HDMI port: 1 or 2).
#[allow(dead_code)]
pub fn input_set(port: i64, path: Option<&str>, timeout: Duration) -> Option<CallResult> {
    let params = format!("{{\"port\":{}}}", port);
    call("input.set", Some(&params), path, timeout)
}

/// `paused_state()`: describe an engine that handed the card to another
/// user via the `everlive.paused[.<card_id>]` marker file. Port of the
/// Python function including the /proc/<pid> ownership and comm checks.
pub struct PausedState {
    pub pid: i64,
    pub holder: String,
}

pub fn paused_state(card_id: Option<&str>) -> Option<PausedState> {
    let mut dir_buf = [0u8; everlive_core::ipc::IPC_PATH_MAX];
    // Core convention: 0 on success, negative errno on failure.
    let ret = everlive_core::ipc::ipc_runtime_dir(&mut dir_buf);
    if ret < 0 {
        return None;
    }
    let end = dir_buf
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(dir_buf.len());
    let dir = std::str::from_utf8(&dir_buf[..end]).ok()?;

    let name = match card_id {
        Some(id) => {
            if id.contains('/') || id == "." || id == ".." {
                return None;
            }
            format!("everlive.paused.{}", id)
        }
        None => "everlive.paused".to_string(),
    };
    let path = format!("{}/{}", dir, name);
    let content = std::fs::read_to_string(&path).ok()?;
    let mut pid: i64 = 0;
    let mut holder = String::new();
    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "pid" => pid = v.trim().parse().unwrap_or(0),
                "holder" => holder = v.trim().to_string(),
                _ => {}
            }
        }
    }
    if pid <= 1 {
        return None;
    }
    // The marker must belong to a live process of this user whose comm
    // matches one of the known engine names (stale markers are ignored).
    let euid = unsafe { libc::geteuid() };
    let proc_dir = format!("/proc/{}", pid);
    let meta = std::fs::metadata(&proc_dir).ok()?;
    use std::os::unix::fs::MetadataExt;
    if meta.uid() != euid {
        return None;
    }
    let comm = std::fs::read_to_string(format!("{}/comm", proc_dir)).ok()?;
    let comm = comm.trim();
    if !comm.starts_with("gc573_user_stre") && !comm.starts_with("opengc570d-user") {
        return None;
    }
    if holder.is_empty() {
        holder = "another user".to_string();
    }
    Some(PausedState { pid, holder })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Spawn a fake streamer on a temp socket that replies to one request
    /// with a canned newline-terminated JSON-RPC response. Each call uses
    /// a unique socket path so parallel tests cannot race on the file.
    fn fake_server(tag: &str, response: &'static str) -> (String, std::thread::JoinHandle<()>) {
        let dir =
            std::env::temp_dir().join(format!("everlive-hub-ipc-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let p = path.to_string_lossy().to_string();
        let handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let _ = s.write_all(response.as_bytes());
            }
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_dir_all(&dir);
        });
        (p, handle)
    }

    #[test]
    fn call_parses_result_object() {
        let (path, h) = fake_server(
            "parse",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"pid\":1234,\"headless\":false}}\n",
        );
        let r =
            call("status.get", None, Some(&path), Duration::from_secs(2)).expect("call succeeds");
        assert_eq!(r.get_long("pid"), Some(1234));
        assert_eq!(r.get_bool("headless"), Some(false));
        h.join().unwrap();
    }

    #[test]
    fn call_rejects_non_dict_result() {
        let (path, h) = fake_server("nonstr", "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":42}\n");
        assert!(call("status.get", None, Some(&path), Duration::from_secs(2)).is_none());
        h.join().unwrap();
    }

    #[test]
    fn call_none_when_no_listener() {
        let path =
            std::env::temp_dir().join(format!("everlive-hub-ipc-missing-{}", std::process::id()));
        assert!(call(
            "hello",
            None,
            Some(path.to_string_lossy().as_ref()),
            Duration::from_millis(200)
        )
        .is_none());
    }

    #[test]
    fn call_sends_python_wire_format() {
        // The fake server echoes the request back inside "result" so the
        // test can assert the exact bytes the client sent.
        let dir =
            std::env::temp_dir().join(format!("everlive-hub-ipc-wire-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wire.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let p = path.to_string_lossy().to_string();
        let handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = &buf[..n];
                // Echo the request line as a JSON string inside result.
                let mut escaped = String::new();
                for &b in req {
                    match b {
                        b'"' => escaped.push_str("\\\""),
                        b'\\' => escaped.push_str("\\\\"),
                        b'\n' => escaped.push_str("\\n"),
                        _ => escaped.push(b as char),
                    }
                }
                let resp = format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"echo\":\"{}\"}}}}\n",
                    escaped
                );
                let _ = s.write_all(resp.as_bytes());
            }
            let _ = std::fs::remove_file(&path);
        });
        let r = call(
            "led.set",
            Some("{\"mode\":4}"),
            Some(&p),
            Duration::from_secs(2),
        )
        .expect("call succeeds");
        let echo = r.get_string("echo").expect("echo field");
        // params present -> included; method name exact; newline terminated.
        // get_string unescapes, so the echo is the literal request line.
        assert!(echo.contains("\"method\":\"led.set\""), "got: {}", echo);
        assert!(echo.contains("\"params\":{\"mode\":4}"), "got: {}", echo);
        assert!(echo.ends_with('\n'), "got: {:?}", echo);
        handle.join().unwrap();
    }

    #[test]
    fn call_omits_params_when_none() {
        let dir =
            std::env::temp_dir().join(format!("everlive-hub-ipc-noparams-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("np.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let p = path.to_string_lossy().to_string();
        let handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = &buf[..n];
                let mut escaped = String::new();
                for &b in req {
                    match b {
                        b'"' => escaped.push_str("\\\""),
                        b'\\' => escaped.push_str("\\\\"),
                        b'\n' => escaped.push_str("\\n"),
                        _ => escaped.push(b as char),
                    }
                }
                let resp = format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"echo\":\"{}\"}}}}\n",
                    escaped
                );
                let _ = s.write_all(resp.as_bytes());
            }
            let _ = std::fs::remove_file(&path);
        });
        let r = call("hello", None, Some(&p), Duration::from_secs(2)).expect("call succeeds");
        let echo = r.get_string("echo").expect("echo field");
        assert!(!echo.contains("\"params\""), "got: {}", echo);
        handle.join().unwrap();
    }

    #[test]
    fn input_set_sends_port_param() {
        let dir =
            std::env::temp_dir().join(format!("everlive-hub-ipc-inputset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("input.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let p = path.to_string_lossy().to_string();
        let handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = &buf[..n];
                let mut escaped = String::new();
                for &b in req {
                    match b {
                        b'"' => escaped.push_str("\\\""),
                        b'\\' => escaped.push_str("\\\\"),
                        b'\n' => escaped.push_str("\\n"),
                        _ => escaped.push(b as char),
                    }
                }
                let resp = format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"echo\":\"{}\"}}}}\n",
                    escaped
                );
                let _ = s.write_all(resp.as_bytes());
            }
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_dir_all(&dir);
        });
        let r = input_set(2, Some(&p), Duration::from_secs(2)).expect("input_set succeeds");
        let echo = r.get_string("echo").expect("echo field");
        assert!(echo.contains("\"method\":\"input.set\""), "got: {}", echo);
        assert!(echo.contains("\"params\":{\"port\":2}"), "got: {}", echo);
        handle.join().unwrap();
    }

    #[test]
    fn paused_state_rejects_path_traversal() {
        assert!(paused_state(Some("../etc")).is_none());
        assert!(paused_state(Some("a/b")).is_none());
    }

    #[test]
    fn unescape_resolves_json_escapes() {
        assert_eq!(json_unescape("plain"), "plain");
        assert_eq!(json_unescape("a\\\"b"), "a\"b");
        assert_eq!(json_unescape("a\\\\b"), "a\\b");
        assert_eq!(json_unescape("line\\nbreak"), "line\nbreak");
        assert_eq!(json_unescape("tab\\there"), "tab\there");
        assert_eq!(json_unescape("\\u0041BC"), "ABC");
        // Surrogate pair: U+1F600 grinning face.
        assert_eq!(json_unescape("\\ud83d\\ude00"), "\u{1F600}");
        // Unknown escape keeps the backslash.
        assert_eq!(json_unescape("a\\qb"), "a\\qb");
        // UTF-8 passes through untouched.
        assert_eq!(json_unescape("GC573 • 4K"), "GC573 • 4K");
    }
}

#[cfg(test)]
mod socket_path_tests {
    use super::*;
    use std::sync::Mutex;

    /// Serializes the env-mutating tests below.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn restore_var(name: &str, orig: Option<String>) {
        match orig {
            Some(v) => std::env::set_var(name, v),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn socket_path_returns_resolved_path_not_empty() {
        let _g = ENV_LOCK.lock().unwrap();
        // Regression: the core resolvers return 0 on SUCCESS (C status
        // convention), not a length. The wrappers must read the buffer up
        // to the NUL — treating the return as a length made every path
        // come back as Some(""), which silently disabled --ipc-socket and
        // every socket-exists fallback.
        let orig = std::env::var("EVERLIVE_SOCKET").ok();
        std::env::set_var("EVERLIVE_SOCKET", "/tmp/everlive-hub-test-override.sock");
        let p = socket_path();
        restore_var("EVERLIVE_SOCKET", orig);
        assert_eq!(p.as_deref(), Some("/tmp/everlive-hub-test-override.sock"));
    }

    #[test]
    fn card_socket_path_expands_bdf_template() {
        let _g = ENV_LOCK.lock().unwrap();
        // Hermetic runtime dir: 0700 and owned by the euid, as
        // validate_private_dir requires.
        let dir =
            std::env::temp_dir().join(format!("everlive-hub-socktest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let orig = std::env::var("XDG_RUNTIME_DIR").ok();
        std::env::set_var("XDG_RUNTIME_DIR", &dir);
        let p = card_socket_path("gc573", Some("0000:0a:00.0"));
        restore_var("XDG_RUNTIME_DIR", orig);
        let expected = format!("{}/everlive-gc573-0a-00-0.sock", dir.display());
        assert_eq!(p.as_deref(), Some(expected.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
