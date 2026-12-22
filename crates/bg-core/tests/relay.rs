//! Alone in its own program: it uses up the open files the system allows one.
#![cfg(unix)]

use bandwidthgoblin_core::{limit::SpeedLimit, relay::Relay};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn the_relay_outlives_a_moment_without_free_files() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let relay = runtime.block_on(Relay::start(Arc::new(SpeedLimit::default()))).unwrap();
    let few = libc::rlimit { rlim_cur: 64, rlim_max: libc::RLIM_INFINITY };
    // SAFETY: plain calls with a live value; the limit is this test program's own.
    unsafe {
        let mut now = std::mem::zeroed::<libc::rlimit>();
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut now);
        libc::setrlimit(libc::RLIMIT_NOFILE, &libc::rlimit { rlim_max: now.rlim_max, ..few });
    }
    let mut files: Vec<_> = std::iter::from_fn(|| std::fs::File::open("/dev/null").ok()).collect();
    // One is free: this side of a connection takes it, and the relay has none for its own.
    files.pop();
    let first = TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop((files, first));

    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port)).expect("the relay stopped listening");
    client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    client.write_all(&[5, 1, 0]).unwrap();
    let mut answer = [0u8; 2];
    client.read_exact(&mut answer).expect("the relay stopped answering");
    assert_eq!(answer, [5, 0]);
}
