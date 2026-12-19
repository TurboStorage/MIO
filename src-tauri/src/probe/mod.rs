//! Read-only drive probing: pure decoders and decision functions for NVMe log pages, Identify data, features,
//! controller families, USB bridges, Linux sysfs, encryption state, TRIM capability and target refusals.
//! Nothing in this module sends a command; callers in disk.rs, bench/profile_guard.rs and runner.rs do the I/O.
//! The one exception is `purge`, whose send path is gated on the serial allowlist (see purge.rs).

pub mod smart_log;
pub mod identify;
pub mod features;
pub mod controller_family;
pub mod usb_bridge;
pub mod linux_sysfs_nvme;
pub mod encryption_audit;
pub mod tcg_level0;
pub mod trim_caps;
pub mod serial_guard;
pub mod lock_blockers;
pub(crate) mod purge;
pub mod vuc;
pub mod phison_info;
