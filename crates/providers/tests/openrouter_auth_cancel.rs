//! T5: the UI can cancel a pending sign-in.
use providers::openrouter_auth::{start, AuthError};
use std::net::{Ipv4Addr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn cancel_handle_ends_wait_and_closes_port() {
    let s = start().unwrap();
    let port = s.port;
    let cancel = s.cancel_handle();
    let h = thread::spawn(move || s.wait_for_callback(Duration::from_secs(30)));
    thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    cancel.cancel();
    assert_eq!(h.join().unwrap().err(), Some(AuthError::Cancelled));
    assert!(t.elapsed() < Duration::from_secs(1));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
}
