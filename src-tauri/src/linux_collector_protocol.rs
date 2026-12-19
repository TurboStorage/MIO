//! Bounded, versioned messages between the Linux collector and desktop.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
pub use crate::capture_types::{CoverageEntry, CoverageState, EventCategory, EventSource, ProducerCoverage};

/// Version 3 adds typed event categories and producer source. Version 4 makes the byte count optional: `None` means
/// unknown (fanotify reports no byte counts). Version 5 adds the `block_hist` frame (per-second block latency and size
/// histograms, CAP-04-014). Upgrade the desktop and collector together.
pub const VERSION: u8 = 5;
const MAX_FRAME_BYTES: usize = 16 * 1024;
pub const MAX_PATH_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation { Read, Write, Create, Delete, Rename }

impl Operation {
    fn as_str(self) -> &'static str {
        match self { Self::Read => "read", Self::Write => "write", Self::Create => "create", Self::Delete => "delete", Self::Rename => "rename" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub pid: u32,
    pub time_ms: u64,
    pub operation: Operation,
    pub category: EventCategory,
    pub source: EventSource,
    /// Bytes moved. `None` is unknown and only valid for fanotify read/write events; every other source sends `Some`.
    pub bytes: Option<u32>,
    pub path: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope { version: u8, #[serde(flatten)] event: Event }

fn invalid(message: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }

/// The collector sends this only after its probes are attached and event delivery is active.
pub fn write_handshake(mut writer: impl Write) -> io::Result<()> { writer.write_all(b"MIO5") }

/// Sent instead of the handshake when the probes could not be attached: this magic, then one status frame
/// (`state` = `failed`, `detail` = why). The collector then closes the connection.
const FAILURE_MAGIC: &[u8; 4] = b"MIX4";

pub fn write_attach_failure(mut writer: impl Write, detail: &str, counters: &Status) -> io::Result<()> {
    writer.write_all(FAILURE_MAGIC)?;
    let mut status = counters.clone();
    status.state = "failed".into();
    status.detail = Some(detail.chars().take(512).collect());
    write_status(writer, &status)
}

pub fn read_handshake(mut reader: impl Read) -> io::Result<()> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    if &magic == FAILURE_MAGIC {
        let detail = match read_message_body(&mut reader, None) {
            Ok(Message::Status(s)) => s.detail.unwrap_or_default(),
            _ => String::new(),
        };
        return Err(io::Error::new(io::ErrorKind::ConnectionRefused, format!("collector could not attach probes: {detail}")));
    }
    if is_older_magic(&magic) { return Err(invalid("the collector uses an older protocol: upgrade MapIO and the collector together")); }
    if &magic != b"MIO5" { return Err(invalid("unsupported collector handshake")); }
    Ok(())
}

/// Collector state and loss counters. `state` is `attached` (tracing), `stopped` (tracing is off and stays off while the
/// receiving desktop is paused: the acknowledgement the quiet gate waits for, carrying the `nonce` of the pause request it
/// answers), `resumed_by_other` (sent to a desktop that was acknowledged as paused, when another desktop made the
/// collector start tracing again) or `failed`.
/// Loss: `dropped_events` counts events a connected desktop never got, one per event and per desktop (its queue was full
/// because it reads too slowly, or its connection failed with events still queued), and `lost_events` the events the
/// tracer lost before the collector read them (the kernel ring buffer was full; bpftrace's "Lost N events"). `filtered` counts samples that were deliberately not reported
/// (sockets, pipes, ttys, vanished files, pseudo files): not a loss. `dropped_clients` counts desktops removed for being
/// dead or too slow.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub state: String,
    pub sent: u64,
    pub filtered: u64,
    pub lost_events: u64,
    pub dropped_clients: u64,
    pub dropped_events: u64,
    pub detail: Option<String>,
    pub nonce: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message { Handshake, Event(Event), Status(Status), BlockHist(crate::blk_trace::Frame) }

/// Control the desktop may send. `R` (one byte) asks for tracing: a new connection wants nothing until it sends it, so a
/// desktop that only means to pause never starts the tracer. `P` plus an 8-byte big-endian nonce pauses tracing for this
/// connection (a benchmark starts); the `stopped` status that answers it carries the same nonce.
pub const CMD_PAUSE: u8 = b'P';
pub const CMD_RESUME: u8 = b'R';

pub fn write_pause(mut writer: impl Write, nonce: u64) -> io::Result<()> {
    let mut frame = [0u8; 9];
    frame[0] = CMD_PAUSE;
    frame[1..].copy_from_slice(&nonce.to_be_bytes());
    writer.write_all(&frame)
}

pub fn write_resume(mut writer: impl Write) -> io::Result<()> { writer.write_all(&[CMD_RESUME]) }

#[derive(Serialize, Deserialize)]
struct StatusEnvelope { version: u8, kind: String, #[serde(flatten)] status: Status }

pub fn write_status(mut writer: impl Write, status: &Status) -> io::Result<()> {
    let payload = serde_json::to_vec(&StatusEnvelope { version: VERSION, kind: "status".into(), status: status.clone() }).map_err(|_| invalid("cannot encode status"))?;
    if payload.len() > MAX_FRAME_BYTES { return Err(invalid("status too large")); }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    writer.write_all(&frame)
}

/// Read the next thing on the stream: a handshake magic (it can appear again after the desktop paused and resumed
/// tracing), an event frame, or a status frame.
pub fn read_message(mut reader: impl Read) -> io::Result<Message> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    if &header == b"MIO5" { return Ok(Message::Handshake); }
    if is_older_magic(&header) { return Err(invalid("the collector uses an older protocol: upgrade MapIO and the collector together")); }
    read_message_body(&mut reader, Some(header))
}

/// Handshake magics of protocol versions this build no longer speaks (MIO1..MIO4).
fn is_older_magic(magic: &[u8; 4]) -> bool { matches!(magic, b"MIO1" | b"MIO2" | b"MIO3" | b"MIO4") }

fn read_message_body(mut reader: impl Read, header: Option<[u8; 4]>) -> io::Result<Message> {
    let header = match header { Some(h) => h, None => { let mut h = [0u8; 4]; reader.read_exact(&mut h)?; h } };
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES { return Err(invalid("invalid frame length")); }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    let value: serde_json::Value = serde_json::from_slice(&payload).map_err(|_| invalid("invalid message"))?;
    if value.get("kind").and_then(|k| k.as_str()) == Some("block_hist") {
        let envelope: BlockHistEnvelope = serde_json::from_value(value).map_err(|_| invalid("invalid block histogram"))?;
        if envelope.version != VERSION { return Err(invalid("unsupported protocol version")); }
        return Ok(Message::BlockHist(block_hist_from_wire(envelope)?));
    }
    if value.get("kind").and_then(|k| k.as_str()) == Some("status") {
        // serde does not enforce `deny_unknown_fields` through `flatten`, so the key set is checked here.
        const KEYS: [&str; 9] = ["version", "kind", "state", "sent", "filtered", "lost_events", "dropped_clients", "dropped_events", "detail"];
        if let Some(map) = value.as_object() {
            if map.keys().any(|k| k != "nonce" && !KEYS.contains(&k.as_str())) { return Err(invalid("invalid status")); }
        }
        let envelope: StatusEnvelope = serde_json::from_value(value).map_err(|_| invalid("invalid status"))?;
        if envelope.version != VERSION { return Err(invalid("unsupported protocol version")); }
        return Ok(Message::Status(envelope.status));
    }
    let envelope: Envelope = serde_json::from_value(value).map_err(|_| invalid("invalid event"))?;
    if envelope.version != VERSION { return Err(invalid("unsupported protocol version")); }
    validate(&envelope.event)?;
    Ok(Message::Event(envelope.event))
}

fn validate(event: &Event) -> io::Result<()> {
    if event.pid == 0 { return Err(invalid("invalid pid")); }
    if event.category.operation_name() != event.operation.as_str() { return Err(invalid("event category does not match operation")); }
    match (event.source, event.bytes) {
        // fanotify reports no byte counts: its bytes are unknown (`None`), never a measured zero or a made-up count.
        (EventSource::Fanotify, None) if matches!(event.category, EventCategory::ScalarRead | EventCategory::ScalarWrite) => {}
        (EventSource::Fanotify, None) => return Err(invalid("fanotify reports scalar reads and writes only")),
        (EventSource::Fanotify, Some(_)) => return Err(invalid("fanotify reports no byte counts")),
        (_, None) => return Err(invalid("event byte count is missing")),
        (_, Some(bytes)) => {
            if event.category.carries_bytes() != (bytes > 0) { return Err(invalid("event byte count does not match category")); }
        }
    }
    if let Some(path) = &event.path {
        if !path.starts_with('/') || path.len() > MAX_PATH_BYTES || path.contains('\0') {
            return Err(invalid("invalid path"));
        }
    }
    Ok(())
}

/// One `block_hist` frame: a second's block-trace counts for up to `blk_trace::DEVICES_PER_FRAME` disks. Lengths are fixed
/// by the bucket counts, so a frame with the wrong shape is refused whole.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockHistEnvelope {
    version: u8,
    kind: String,
    sec: u64,
    lost: u64,
    unmatched: u64,
    devices: Vec<crate::blk_trace::DevHist>,
}

fn block_hist_from_wire(e: BlockHistEnvelope) -> io::Result<crate::blk_trace::Frame> {
    use crate::disk_buckets::{LAT_BUCKETS, SIZE_BUCKETS};
    if e.kind != "block_hist" { return Err(invalid("invalid block histogram")); }
    if e.devices.len() > crate::blk_trace::DEVICES_PER_FRAME { return Err(invalid("too many devices in a block histogram")); }
    for d in &e.devices {
        if d.lat_r.len() != LAT_BUCKETS || d.lat_w.len() != LAT_BUCKETS || d.sizes.len() != SIZE_BUCKETS {
            return Err(invalid("block histogram has the wrong bucket count"));
        }
    }
    Ok(crate::blk_trace::Frame { sec: e.sec, lost: e.lost, unmatched: e.unmatched, devices: e.devices })
}

/// Writes one `block_hist` frame (the caller splits a second with `blk_trace::split_frame` first).
pub fn write_block_hist(mut writer: impl Write, frame: &crate::blk_trace::Frame) -> io::Result<()> {
    let envelope = BlockHistEnvelope { version: VERSION, kind: "block_hist".into(), sec: frame.sec, lost: frame.lost, unmatched: frame.unmatched, devices: frame.devices.clone() };
    let payload = serde_json::to_vec(&envelope).map_err(|_| invalid("cannot encode block histogram"))?;
    if payload.len() > MAX_FRAME_BYTES { return Err(invalid("block histogram too large")); }
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    writer.write_all(&out)
}

pub fn write_event(mut writer: impl Write, event: &Event) -> io::Result<()> {
    validate(event)?;
    let payload = serde_json::to_vec(&Envelope { version: VERSION, event: event.clone() }).map_err(|_| invalid("cannot encode event"))?;
    if payload.len() > MAX_FRAME_BYTES { return Err(invalid("event too large")); }
    // one write: a frame split in two is two syscalls on an unbuffered socket
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    writer.write_all(&frame)
}

pub fn read_event(mut reader: impl Read) -> io::Result<Event> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES { return Err(invalid("invalid frame length")); }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    let envelope: Envelope = serde_json::from_slice(&payload).map_err(|_| invalid("invalid event"))?;
    if envelope.version != VERSION { return Err(invalid("unsupported protocol version")); }
    validate(&envelope.event)?;
    Ok(envelope.event)
}

/// Cross-user kill. A desktop opens its own connection for each request (it never sends pause or resume on it) and sends
/// `K`, the target pid (u32 big-endian), its start time (u64 big-endian, field 22 of its stat line), the name length (one byte)
/// and the name. The collector answers with one kill reply frame and the desktop closes the connection.
pub const CMD_KILL: u8 = b'K';
/// Longest process name a kill request carries (comm is 15 bytes; the limit leaves room and bounds the frame).
pub const MAX_KILL_NAME_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillRequest { pub pid: u32, pub start_time: u64, pub name: String }

pub fn write_kill_request(mut writer: impl Write, req: &KillRequest) -> io::Result<()> {
    let name = req.name.as_bytes();
    if name.len() > MAX_KILL_NAME_BYTES { return Err(invalid("process name too long")); }
    let mut frame = Vec::with_capacity(14 + name.len());
    frame.push(CMD_KILL);
    frame.extend_from_slice(&req.pid.to_be_bytes());
    frame.extend_from_slice(&req.start_time.to_be_bytes());
    frame.push(name.len() as u8);
    frame.extend_from_slice(name);
    writer.write_all(&frame)
}

/// Reads what follows the `K` byte of a kill request.
pub fn read_kill_request_body(mut reader: impl Read) -> io::Result<KillRequest> {
    let mut head = [0u8; 13];
    reader.read_exact(&mut head)?;
    let pid = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let start_time = u64::from_be_bytes([head[4], head[5], head[6], head[7], head[8], head[9], head[10], head[11]]);
    let len = head[12] as usize;
    if len > MAX_KILL_NAME_BYTES { return Err(invalid("process name too long")); }
    let mut name = vec![0u8; len];
    reader.read_exact(&mut name)?;
    let name = String::from_utf8(name).map_err(|_| invalid("process name is not UTF-8"))?;
    Ok(KillRequest { pid, start_time, name })
}

/// The collector's answer. `Refused` says why nothing was signaled; `Failed` carries the errno of the call that failed
/// (ETIMEDOUT when the process was still alive after SIGKILL's wait).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillReply { Ended, Refused(String), Failed(i32) }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KillEnvelope { version: u8, kind: String, outcome: String, reason: Option<String>, errno: Option<i32> }

pub fn write_kill_reply(mut writer: impl Write, reply: &KillReply) -> io::Result<()> {
    let (outcome, reason, errno) = match reply {
        KillReply::Ended => ("ended", None, None),
        KillReply::Refused(r) => ("refused", Some(r.chars().take(256).collect::<String>()), None),
        KillReply::Failed(e) => ("failed", None, Some(*e)),
    };
    let payload = serde_json::to_vec(&KillEnvelope { version: VERSION, kind: "kill".into(), outcome: outcome.into(), reason, errno }).map_err(|_| invalid("cannot encode kill reply"))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    writer.write_all(&frame)
}

pub fn read_kill_reply(mut reader: impl Read) -> io::Result<KillReply> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES { return Err(invalid("invalid kill reply length")); }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    let env: KillEnvelope = serde_json::from_slice(&payload).map_err(|_| invalid("invalid kill reply"))?;
    if env.version != VERSION || env.kind != "kill" { return Err(invalid("unexpected kill reply")); }
    match (env.outcome.as_str(), env.reason, env.errno) {
        ("ended", None, None) => Ok(KillReply::Ended),
        ("refused", Some(r), None) => Ok(KillReply::Refused(r)),
        ("failed", None, Some(e)) => Ok(KillReply::Failed(e)),
        _ => Err(invalid("invalid kill reply outcome")),
    }
}

/// Capability probe, sent before any kill request: `V` and this desktop's protocol version. An older collector takes both
/// bytes as unknown command bytes and does nothing with them (neither is a pause `P` or a resume `R`). The current
/// collector answers with PROBE_REPLY_MAGIC and its version, and a desktop sends `K` only after that reply.
pub const CMD_PROBE: u8 = b'V';
pub const PROBE_REPLY_MAGIC: &[u8; 4] = b"MIOC";

pub fn probe_bytes() -> [u8; 2] { [CMD_PROBE, VERSION] }

pub fn write_probe_reply(mut writer: impl Write) -> io::Result<()> {
    let mut frame = [0u8; 5];
    frame[..4].copy_from_slice(PROBE_REPLY_MAGIC);
    frame[4] = VERSION;
    writer.write_all(&frame)
}

/// The collector's protocol version from its probe reply.
pub fn read_probe_reply(mut reader: impl Read) -> io::Result<u8> {
    let mut frame = [0u8; 5];
    reader.read_exact(&mut frame)?;
    if &frame[..4] != PROBE_REPLY_MAGIC { return Err(invalid("not a collector probe reply")); }
    Ok(frame[4])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_round_trips_with_utf8_absolute_path() {
        let event = Event {
            pid: 42, time_ms: 123, operation: Operation::Read,
            category: EventCategory::VectoredRead, source: EventSource::LibbpfCore,
            bytes: Some(4096), path: Some("/home/user/data".into()),
        };
        let mut bytes = Vec::new();
        write_event(&mut bytes, &event).unwrap();
        assert_eq!(read_event(&mut bytes.as_slice()).unwrap(), event);
    }

    /// fanotify reports no byte counts. Its read and write events carry `bytes: None` (unknown) on the wire, never 0.
    #[test]
    fn fanotify_events_carry_unknown_bytes_and_round_trip() {
        let event = Event {
            pid: 42, time_ms: 1, operation: Operation::Write,
            category: EventCategory::ScalarWrite, source: EventSource::Fanotify,
            bytes: None, path: Some("/home/user/data".into()),
        };
        let mut wire = Vec::new();
        write_event(&mut wire, &event).unwrap();
        assert!(String::from_utf8_lossy(&wire).contains("\"bytes\":null"), "unknown bytes are null on the wire");
        assert_eq!(read_event(&mut wire.as_slice()).unwrap(), event);
    }

    #[test]
    fn fanotify_never_claims_a_byte_count_and_is_only_scalar_read_or_write() {
        let mut event = Event {
            pid: 42, time_ms: 1, operation: Operation::Read,
            category: EventCategory::ScalarRead, source: EventSource::Fanotify,
            bytes: Some(0), path: Some("/home/user/data".into()),
        };
        assert!(write_event(&mut Vec::new(), &event).is_err(), "a measured zero is not what fanotify reports");
        event.bytes = Some(512);
        assert!(write_event(&mut Vec::new(), &event).is_err(), "fanotify has no byte counts");
        event.bytes = None;
        event.category = EventCategory::VectoredRead;
        assert!(write_event(&mut Vec::new(), &event).is_err(), "fanotify sees scalar reads and writes only");
    }

    #[test]
    fn unknown_bytes_are_refused_for_every_other_source() {
        let event = Event {
            pid: 42, time_ms: 1, operation: Operation::Read,
            category: EventCategory::ScalarRead, source: EventSource::Bpftrace,
            bytes: None, path: Some("/home/user/data".into()),
        };
        assert!(write_event(&mut Vec::new(), &event).is_err(), "bpftrace always has a byte count");
        let metadata = Event {
            pid: 42, time_ms: 1, operation: Operation::Create,
            category: EventCategory::Create, source: EventSource::Bpftrace,
            bytes: Some(0), path: Some("/home/user/data".into()),
        };
        assert!(write_event(&mut Vec::new(), &metadata).is_ok(), "metadata events keep their zero count");
    }

    #[test]
    fn legacy_bpftrace_coverage_reports_only_observed_categories() {
        let report = ProducerCoverage::bpftrace_legacy();
        assert_eq!(report.source, EventSource::Bpftrace);
        assert_eq!(report.state(EventCategory::ScalarRead), CoverageState::Supported);
        assert_eq!(report.state(EventCategory::ScalarWrite), CoverageState::Supported);
        for category in [
            EventCategory::VectoredRead, EventCategory::VectoredWrite,
            EventCategory::AsyncRead, EventCategory::AsyncWrite,
            EventCategory::MmapRead, EventCategory::MmapWrite,
            EventCategory::Create, EventCategory::Delete, EventCategory::Rename,
        ] {
            assert_eq!(report.state(category), CoverageState::Unsupported, "{category:?}");
        }
    }

    #[test]
    fn event_category_must_match_operation_and_byte_semantics() {
        let mut event = Event {
            pid: 42, time_ms: 123, operation: Operation::Read,
            category: EventCategory::ScalarRead, source: EventSource::Bpftrace,
            bytes: Some(4096), path: Some("/home/user/data".into()),
        };
        assert!(write_event(&mut Vec::new(), &event).is_ok());
        event.category = EventCategory::Create;
        assert!(write_event(&mut Vec::new(), &event).is_err(), "create cannot carry read byte semantics");
        event.operation = Operation::Create;
        assert!(write_event(&mut Vec::new(), &event).is_err(), "metadata operations carry zero bytes");
        event.bytes = Some(0);
        assert!(write_event(&mut Vec::new(), &event).is_ok());
    }

    #[test]
    fn block_hist_frames_round_trip_and_refuse_the_wrong_bucket_count() {
        use crate::blk_trace::{DevHist, Frame};
        let frame = Frame { sec: 9, lost: 2, unmatched: 1, devices: vec![DevHist { major: 259, minor: 0, lat_r: vec![1; 25], lat_w: vec![0; 25], sizes: vec![3; 16], matched: 4 }] };
        let mut wire = Vec::new();
        write_block_hist(&mut wire, &frame).unwrap();
        assert!(matches!(read_message(&mut wire.as_slice()).unwrap(), Message::BlockHist(f) if f == frame));
        let short = String::from_utf8(wire[4..].to_vec()).unwrap().replace("\"lat_r\":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1]", "\"lat_r\":[1,1]");
        let mut bad = (short.len() as u32).to_be_bytes().to_vec();
        bad.extend_from_slice(short.as_bytes());
        assert!(read_message(&mut bad.as_slice()).is_err());
    }

    #[test]
    fn handshake_requires_the_collector_protocol_magic() {
        let mut data = Vec::new();
        write_handshake(&mut data).unwrap();
        assert_eq!(&data, b"MIO5");
        assert!(read_handshake(&mut data.as_slice()).is_ok());
        assert!(read_handshake(&mut &b"MIO4"[..]).unwrap_err().to_string().contains("older protocol"), "v4 has no block histogram frame");
        let old = read_handshake(&mut &b"MIO1"[..]).unwrap_err();
        assert!(old.to_string().contains("upgrade MapIO and the collector together"), "{old}");
        assert!(read_handshake(&mut &b"MIO2"[..]).unwrap_err().to_string().contains("older protocol"));
        assert!(read_handshake(&mut &b"MIO3"[..]).unwrap_err().to_string().contains("older protocol"), "v3 has no null byte counts");
        assert!(read_handshake(&mut &b"MIO6"[..]).is_err());
        assert!(read_handshake(&mut &b"MI"[..]).is_err());
    }

    #[test]
    fn status_and_failure_frames_round_trip() {
        let status = Status { state: "stopped".into(), sent: 5, filtered: 2, lost_events: 9, dropped_clients: 1, dropped_events: 3, detail: None, nonce: Some(77) };
        let mut bytes = Vec::new();
        write_status(&mut bytes, &status).unwrap();
        assert_eq!(read_message(&mut bytes.as_slice()).unwrap(), Message::Status(status.clone()));
        // an event frame is not a status frame and a status frame is not an event
        assert!(read_event(&mut bytes.as_slice()).is_err());
        let mut wire = Vec::new();
        write_attach_failure(&mut wire, "bpftrace exited", &status).unwrap();
        let err = read_handshake(&mut wire.as_slice()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
        assert!(err.to_string().contains("bpftrace exited"), "{err}");
        let mut hs = Vec::new();
        write_handshake(&mut hs).unwrap();
        assert_eq!(read_message(&mut hs.as_slice()).unwrap(), Message::Handshake);
    }

    #[test]
    fn refuses_truncated_oversized_and_unrecognized_messages() {
        assert!(read_event(&mut &[0, 0, 0, 4, 1][..]).is_err());
        assert!(read_event(&mut &(u32::MAX.to_be_bytes())[..]).is_err());
        let payload = br#"{"version":9,"pid":1,"time_ms":1,"operation":"read","category":"scalar_read","source":"bpftrace","bytes":1,"path":null}"#;
        let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(payload);
        assert!(read_event(&mut bytes.as_slice()).is_err());
        let payload = br#"{"version":4,"pid":1,"time_ms":1,"operation":"read","category":"scalar_read","source":"bpftrace","bytes":1,"path":null,"unexpected":true}"#;
        let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(payload);
        assert!(read_event(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn rejects_invalid_event_values() {
        let mut event = Event { pid: 0, time_ms: 1, operation: Operation::Write, category: EventCategory::ScalarWrite, source: EventSource::Bpftrace, bytes: Some(1), path: None };
        assert!(write_event(&mut Vec::new(), &event).is_err());
        event.pid = 1;
        event.path = Some("relative/path".into());
        assert!(write_event(&mut Vec::new(), &event).is_err());
        event.path = Some(format!("/{}", "a".repeat(MAX_PATH_BYTES)));
        assert!(write_event(&mut Vec::new(), &event).is_err());
        event.path = Some("/bad\0path".into());
        assert!(write_event(&mut Vec::new(), &event).is_err());
    }

    #[test]
    fn status_frames_with_unknown_fields_or_an_old_version_are_refused() {
        // serde ignores deny_unknown_fields behind flatten, so read_message checks the key set itself.
        for body in [
            br#"{"version":2,"kind":"status","state":"x","sent":0,"filtered":0,"lost_events":0,"dropped_clients":0,"dropped_events":0,"detail":null,"nonce":null,"extra":1}"#.as_slice(),
            br#"{"version":1,"kind":"status","state":"x","sent":0,"filtered":0,"lost_events":0,"dropped_clients":0,"dropped_events":0,"detail":null,"nonce":null}"#.as_slice(),
        ] {
            let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
            bytes.extend_from_slice(body);
            assert!(read_message(&mut bytes.as_slice()).is_err());
        }
    }
}
