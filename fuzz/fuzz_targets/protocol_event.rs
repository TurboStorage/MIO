#![no_main]
//! Feeds arbitrary bytes to the collector wire decoders (linux_collector_protocol.rs): they must never panic, and an
//! event they accept must be valid and re-encode to an equal event.
//! Linux, nightly:  cargo +nightly fuzz run protocol_event   (from this repo's root)
use libfuzzer_sys::fuzz_target;
use mapio_lib::linux_collector_protocol::{read_event, read_handshake, read_message, write_event, Message, MAX_PATH_BYTES};

fuzz_target!(|data: &[u8]| {
    let _ = read_handshake(&mut &data[..]);
    let _ = read_message(&mut &data[..]);
    if let Ok(e) = read_event(&mut &data[..]) {
        assert!(e.pid != 0, "an accepted event has a pid");
        if let Some(p) = &e.path {
            assert!(p.starts_with('/') && p.len() <= MAX_PATH_BYTES && !p.contains('\0'), "an accepted path is absolute, bounded and NUL-free");
        }
        let mut again = Vec::new();
        write_event(&mut again, &e).expect("an accepted event must re-encode");
        assert_eq!(read_event(&mut again.as_slice()).expect("a re-encoded event must decode"), e);
    }
    if let Ok(Message::Event(e)) = read_message(&mut &data[..]) {
        let mut again = Vec::new();
        write_event(&mut again, &e).expect("an accepted message event must re-encode");
    }
});
