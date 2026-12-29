// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_handoff.c — cross-user card handoff protocol tests.

use everlive_core::handoff::*;
use std::io::Write;
use std::os::unix::net::UnixListener;

#[test]
fn test_connect_nonexistent() {
    // Connecting to a card with no holder returns ENOENT.
    let result = handoff_connect("nonexistent-card-xyz");
    assert!(result.is_err());
    assert_eq!(result.unwrap_err(), -libc::ENOENT);
}

#[test]
fn test_connect_invalid_card_id() {
    assert!(handoff_connect("").is_err());
    let long_id = "x".repeat(HANDOFF_CARD_ID_MAX + 1);
    assert!(handoff_connect(&long_id).is_err());
}

#[test]
fn test_holder_serve_and_connect() {
    let card_id = format!("test-rust-{}", std::process::id());
    let mut holder = HandoffHolder::new(&card_id, HandoffRole::Engine).unwrap();
    assert_eq!(holder.card_id(), &card_id);

    holder.serve().unwrap();

    // Give the holder thread a moment to start.
    std::thread::sleep(std::time::Duration::from_millis(50));

    // Connect as a requester.
    let (mut stream, peer) = handoff_connect(&card_id).unwrap();
    assert_eq!(peer.uid, unsafe { libc::geteuid() });

    // Send a "take" request from a thread: the holder answers OK, and
    // RELEASED only once the holder calls release() (C semantics — the
    // requester must not be told the card is free before teardown).
    let (tx, rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        let r = handoff_request(&mut stream, false, 2000);
        let _ = tx.send(r);
    });
    for _ in 0..200 {
        if holder.pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(holder.pending());
    let info = holder.pending_peer().unwrap();
    assert_eq!(info.uid, unsafe { libc::geteuid() });
    // Engine role yields to "take"; release() sends RELEASED and returns
    // the lease stream (kept open like C's returned fd).
    let _lease = holder.release().unwrap();
    let result = rx.recv().unwrap();
    t.join().unwrap();
    assert_eq!(result.unwrap(), HANDOFF_RELEASED);

    holder.stop();
}

#[test]
fn test_holder_resume_refused_for_engine() {
    let card_id = format!("test-rust-resume-{}", std::process::id());
    let mut holder = HandoffHolder::new(&card_id, HandoffRole::Engine).unwrap();
    holder.serve().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(50));

    let (mut stream, _peer) = handoff_connect(&card_id).unwrap();

    // Engine role refuses "resume" with EBUSY.
    let result = handoff_request(&mut stream, true, 2000);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err(), -libc::EBUSY);

    holder.stop();
}

#[test]
fn test_holder_keeper_yields_to_resume() {
    let card_id = format!("test-rust-keeper-{}", std::process::id());
    let mut holder = HandoffHolder::new(&card_id, HandoffRole::Keeper).unwrap();
    holder.serve().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(50));

    let (mut stream, _peer) = handoff_connect(&card_id).unwrap();

    // Keeper role yields to both take and resume; RELEASED comes from
    // release(), not from the accept path (C semantics).
    let (tx, rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        let r = handoff_request(&mut stream, true, 2000);
        let _ = tx.send(r);
    });
    for _ in 0..200 {
        if holder.pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(holder.pending());
    let _lease = holder.release().unwrap();
    let result = rx.recv().unwrap();
    t.join().unwrap();
    assert_eq!(result.unwrap(), HANDOFF_RELEASED);

    holder.stop();
}

#[test]
fn test_state_path() {
    let mut buf = [0u8; 512];
    // This may fail if no runtime dir is available; that's OK for the test.
    let ret = handoff_state_path(&mut buf);
    if ret == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap();
        let path = std::str::from_utf8(&buf[..end]).unwrap();
        assert!(path.contains("everlive.paused"));
    }
}

#[test]
fn test_handoff_peer_default() {
    let peer = HandoffPeer::default();
    assert_eq!(peer.uid, 0);
    assert_eq!(peer.pid, 0);
    assert!(peer.name.is_empty());
}

#[test]
fn test_wire_format_denied() {
    // Test that a malformed request gets DENIED.
    use std::os::linux::net::SocketAddrExt;
    let card_id = format!("test-rust-wire-{}", std::process::id());
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(
        format!("everlive-handoff-{}", card_id).as_bytes(),
    )
    .unwrap();
    let listener = UnixListener::bind_addr(&addr).unwrap();

    let handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            use std::io::Read;
            let mut buf = [0u8; 256];
            let _ = stream.read(&mut buf);
            // Respond DENIED to anything (simulating auth failure).
            let _ = stream.write_all(b"DENIED\n");
        }
    });

    std::thread::sleep(std::time::Duration::from_millis(20));

    let (mut stream, _) = handoff_connect(&card_id).unwrap();
    let result = handoff_request(&mut stream, false, 1000);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err(), -libc::EACCES);

    handle.join().unwrap();
}
