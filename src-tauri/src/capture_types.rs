//! Capture records shared between platform collectors and the activity engine.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use crate::model::Op;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventCategory {
    ScalarRead, ScalarWrite,
    VectoredRead, VectoredWrite,
    AsyncRead, AsyncWrite,
    MmapRead, MmapWrite,
    Create, Delete, Rename,
}

impl EventCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ScalarRead => "scalar_read", Self::ScalarWrite => "scalar_write",
            Self::VectoredRead => "vectored_read", Self::VectoredWrite => "vectored_write",
            Self::AsyncRead => "async_read", Self::AsyncWrite => "async_write",
            Self::MmapRead => "mmap_read", Self::MmapWrite => "mmap_write",
            Self::Create => "create", Self::Delete => "delete", Self::Rename => "rename",
        }
    }
    #[cfg(target_os = "linux")]
    pub fn operation_name(self) -> &'static str {
        match self {
            Self::ScalarRead | Self::VectoredRead | Self::AsyncRead | Self::MmapRead => "read",
            Self::ScalarWrite | Self::VectoredWrite | Self::AsyncWrite | Self::MmapWrite => "write",
            Self::Create => "create", Self::Delete => "delete", Self::Rename => "rename",
        }
    }
    #[cfg(target_os = "linux")]
    pub fn operation(self) -> Op {
        match self {
            Self::ScalarRead | Self::VectoredRead | Self::AsyncRead | Self::MmapRead => Op::Read,
            Self::ScalarWrite | Self::VectoredWrite | Self::AsyncWrite | Self::MmapWrite => Op::Write,
            Self::Create => Op::Create,
            Self::Delete => Op::Delete,
            Self::Rename => Op::Rename,
        }
    }
    #[cfg(target_os = "linux")]
    pub fn carries_bytes(self) -> bool { !matches!(self, Self::Create | Self::Delete | Self::Rename) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource { Bpftrace, LibbpfCore, Fanotify }

impl EventSource {
    pub fn as_str(self) -> &'static str {
        match self { Self::Bpftrace => "bpftrace", Self::LibbpfCore => "libbpf_core", Self::Fanotify => "fanotify" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageState { Supported, Unsupported }

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CoverageEntry { pub category: EventCategory, pub state: CoverageState }

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProducerCoverage { pub source: EventSource, pub events: Vec<CoverageEntry> }

impl ProducerCoverage {
    /// Current Linux producer: completed scalar read and write syscalls only.
    pub fn bpftrace_legacy() -> Self {
        use CoverageState::{Supported as Yes, Unsupported as No};
        use EventCategory::*;
        Self { source: EventSource::Bpftrace, events: vec![
            CoverageEntry { category: ScalarRead, state: Yes }, CoverageEntry { category: ScalarWrite, state: Yes },
            CoverageEntry { category: VectoredRead, state: No }, CoverageEntry { category: VectoredWrite, state: No },
            CoverageEntry { category: AsyncRead, state: No }, CoverageEntry { category: AsyncWrite, state: No },
            CoverageEntry { category: MmapRead, state: No }, CoverageEntry { category: MmapWrite, state: No },
            CoverageEntry { category: Create, state: No }, CoverageEntry { category: Delete, state: No },
            CoverageEntry { category: Rename, state: No },
        ] }
    }
    /// CO-RE eBPF producer coverage (scalar, vectored, io_uring, mmap page-cache, create/delete/rename).
    #[cfg(target_os = "linux")]
    pub fn libbpf_core() -> Self {
        use CoverageState::{Supported as Yes, Unsupported as No};
        use EventCategory::*;
        Self { source: EventSource::LibbpfCore, events: vec![
            CoverageEntry { category: ScalarRead, state: Yes }, CoverageEntry { category: ScalarWrite, state: Yes },
            CoverageEntry { category: VectoredRead, state: Yes }, CoverageEntry { category: VectoredWrite, state: Yes },
            CoverageEntry { category: AsyncRead, state: Yes }, CoverageEntry { category: AsyncWrite, state: Yes },
            CoverageEntry { category: MmapRead, state: Yes }, CoverageEntry { category: MmapWrite, state: No },
            CoverageEntry { category: Create, state: Yes }, CoverageEntry { category: Delete, state: Yes },
            CoverageEntry { category: Rename, state: Yes },
        ] }
    }
    /// fanotify producer coverage: file access and modification, reported as scalar reads and writes with no byte counts.
    /// readv and splice also raise the access event, so they show up here too; async and mmap I/O are not reported as
    /// their own categories, and create, delete and rename are not seen. The kernel merges queued events on one file,
    /// so the operation counts are lower bounds.
    #[cfg(target_os = "linux")]
    pub fn fanotify() -> Self {
        use CoverageState::{Supported as Yes, Unsupported as No};
        use EventCategory::*;
        Self { source: EventSource::Fanotify, events: vec![
            CoverageEntry { category: ScalarRead, state: Yes }, CoverageEntry { category: ScalarWrite, state: Yes },
            CoverageEntry { category: VectoredRead, state: No }, CoverageEntry { category: VectoredWrite, state: No },
            CoverageEntry { category: AsyncRead, state: No }, CoverageEntry { category: AsyncWrite, state: No },
            CoverageEntry { category: MmapRead, state: No }, CoverageEntry { category: MmapWrite, state: No },
            CoverageEntry { category: Create, state: No }, CoverageEntry { category: Delete, state: No },
            CoverageEntry { category: Rename, state: No },
        ] }
    }
    #[cfg(target_os = "linux")]
    pub fn state(&self, category: EventCategory) -> CoverageState {
        self.events.iter().find(|e| e.category == category).map(|e| e.state).unwrap_or(CoverageState::Unsupported)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventMetadata { pub category: EventCategory, pub source: EventSource }

pub struct RawEv {
    pub ts: u64,
    pub pid: u32,
    pub op: Op,
    /// `None` when the producer reports no byte count (fanotify): unknown, never counted as zero bytes.
    pub bytes: Option<u32>,
    pub path: Option<Arc<str>>,
    /// `None` for producers that cannot distinguish event category/source yet.
    pub metadata: Option<EventMetadata>,
}

#[derive(Default)]
pub struct Counters {
    pub events: AtomicU64,
    pub dropped: AtomicU64,
    pub unresolved: AtomicU64,
    /// Events the Linux collector reports it could not deliver or resolve (from its status frames).
    /// Ring overflow the collector reports for this connection: events the kernel (or bpftrace) dropped before they were read.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub collector_lost: AtomicU64,
    /// Events the collector dropped for this desktop alone because it read too slowly, this connection.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub collector_dropped: AtomicU64,
    /// Samples the collector deliberately did not report (sockets, pipes, vanished files): filtering, not loss.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub collector_filtered: AtomicU64,
    /// The collector's counters are lifetime totals; these are the totals when this connection's first status arrived.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub collector_base: [AtomicU64; 3],
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub collector_base_set: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
pub struct ProcInfo {
    pub name: Arc<str>,
    pub exe: Option<String>,
}

pub type ProcMap = Arc<Mutex<HashMap<u32, ProcInfo>>>;
