# Platform features and limits

MapIO is a beta desktop application and command-line benchmark for Windows and Linux. Similar controls do not establish identical measurement behavior or performance across operating systems. Record the actual engine, version, target and settings with each result.

| Area | Windows | Linux |
| --- | --- | --- |
| Application | Desktop GUI and `mapio-bench` CLI | Desktop GUI and `mapio-bench` CLI |
| Native file benchmark | Overlapped I/O and I/O completion ports | io_uring where available, with a fallback I/O path |
| Live activity | ETW capture; system-wide tracing requires administrator rights | A separate collector provides activity when its kernel and permission requirements are met |
| Reference engines | Optional tools are identified by name and version | Optional tools are identified by name and version |
| [Coordinate multiple hosts](GROUP-RUNS.md) | ✓ Native file reads, local review and signed countdown | ✓ Native file reads, local review and signed countdown |
| Existing-file reads | Existing-file benchmark targets are read-only | Existing-file benchmark targets are read-only |
| Raw-drive workflows | Additional identity and in-use checks and explicit write confirmation | Additional identity and in-use checks and explicit write confirmation |

Availability depends on the OS, drivers, permissions, hardware and selected engine. Missing, unavailable or unverified measurements should not be read as zero. A shared workload description is not proof that Windows and Linux use the same kernel path or produce comparable results.

Raw-drive writes can destroy data. Do not run raw-drive workflows on a device with data you need. File benchmarks and drive profiles can also write substantial data. Review the target, write scope and confirmation before starting.

The [timing contract](TIMING-CONTRACT.md) describes native-engine measurement boundaries and proof gaps. The [benchmark catalog](STORAGE-BENCHMARK-CATALOG.md) explains comparison controls and why PTS-like profiles are not conformance claims. The [Linux packaging guide](../packaging/linux/README.md) describes collector access and permissions.
