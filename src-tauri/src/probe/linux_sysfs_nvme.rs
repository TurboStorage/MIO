//! Read-only snapshot of a Linux NVMe controller and namespace from sysfs.
//!
//! Every reader takes a `root` path so tests can point it at a fake tree.
//! Nothing here writes. An attribute that cannot be read is `Attr::Unknown`
//! carrying the reason; it is never reported as 0.

use std::fs;
use std::io;
use std::path::Path;

/// One sysfs attribute: its value, or why it could not be read.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Attr<T> {
    Value(T),
    Unknown(String),
}

/// Controller attributes from `<root>/class/nvme/<ctrl>/`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NvmeCtrlSysfs {
    pub name: String,
    pub transport: Attr<String>,
    pub state: Attr<String>,
    pub cntlid: Attr<u32>,
    pub queue_count: Attr<u32>,
    pub sqsize: Attr<u32>,
    pub model: Attr<String>,
    pub serial: Attr<String>,
    pub firmware_rev: Attr<String>,
    pub hmb: Attr<u32>,
}

/// Namespace block-queue attributes from `<root>/block/<ns>/queue/`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BlockQueueSysfs {
    pub discard_granularity: Attr<u64>,
    pub discard_max_bytes: Attr<u64>,
    pub logical_block_size: Attr<u64>,
    pub rotational: Attr<u32>,
}

fn io_reason(e: &io::Error, path: &Path) -> String {
    let p = path.display();
    match e.kind() {
        io::ErrorKind::NotFound => format!("missing file: {}", p),
        io::ErrorKind::PermissionDenied => format!("permission denied: {}", p),
        _ => format!("io error: {}: {}", p, e),
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| io_reason(&e, path))
}

/// Decimal, or hexadecimal with a 0x / 0X prefix.
fn parse_u64(s: &str) -> Result<u64, String> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).map_err(|_| format!("not a hex number: {:?}", s)),
        None => s.parse::<u64>().map_err(|_| format!("not a number: {:?}", s)),
    }
}

fn read_str(path: &Path) -> Attr<String> {
    match read_text(path) {
        Err(r) => Attr::Unknown(r),
        Ok(s) if s.is_empty() => Attr::Unknown(format!("parse error: empty file: {}", path.display())),
        Ok(s) => Attr::Value(s),
    }
}

fn read_u64(path: &Path) -> Attr<u64> {
    match read_text(path) {
        Err(r) => Attr::Unknown(r),
        Ok(s) => match parse_u64(&s) {
            Ok(v) => Attr::Value(v),
            Err(d) => Attr::Unknown(format!("parse error: {}: {}", path.display(), d)),
        },
    }
}

fn read_u32(path: &Path) -> Attr<u32> {
    match read_u64(path) {
        Attr::Value(v) => match u32::try_from(v) {
            Ok(x) => Attr::Value(x),
            Err(_) => Attr::Unknown(format!(
                "parse error: {}: {} does not fit in u32",
                path.display(),
                v
            )),
        },
        Attr::Unknown(r) => Attr::Unknown(r),
    }
}

/// Read the controller `ctrl` (for example "nvme0") under `root`.
pub fn read_ctrl(root: &Path, ctrl: &str) -> NvmeCtrlSysfs {
    let base = root.join("class").join("nvme").join(ctrl);
    let f = |name: &str| base.join(name);
    NvmeCtrlSysfs {
        name: ctrl.to_string(),
        transport: read_str(&f("transport")),
        state: read_str(&f("state")),
        cntlid: read_u32(&f("cntlid")),
        queue_count: read_u32(&f("queue_count")),
        sqsize: read_u32(&f("sqsize")),
        model: read_str(&f("model")),
        serial: read_str(&f("serial")),
        firmware_rev: read_str(&f("firmware_rev")),
        hmb: read_u32(&f("hmb")),
    }
}

/// Read the block queue of namespace `ns` (for example "nvme0n1") under `root`.
pub fn read_queue(root: &Path, ns: &str) -> BlockQueueSysfs {
    let base = root.join("block").join(ns).join("queue");
    let f = |name: &str| base.join(name);
    BlockQueueSysfs {
        discard_granularity: read_u64(&f("discard_granularity")),
        discard_max_bytes: read_u64(&f("discard_max_bytes")),
        logical_block_size: read_u64(&f("logical_block_size")),
        rotational: read_u32(&f("rotational")),
    }
}

/// Last non-empty component of a sysfs path, splitting on `/` or `\`.
fn last_component(target: &str) -> &str {
    target.rsplit(['/', '\\']).find(|c| !c.is_empty()).unwrap_or("")
}

/// True for "nvme<digits>" only (a controller name).
fn is_nvme_ctrl(name: &str) -> bool {
    match name.strip_prefix("nvme") {
        Some(d) => !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

/// Controller for namespace block device `ns` (for example "nvme0n1"), resolved
/// from sysfs at `<root>/block/<ns>/device`.
///
/// On a real system that path is a symlink to the controller directory
/// (`.../nvmeN`); its last component is the controller. Where it is not a
/// symlink (tests on Windows) the file holds the target path as plain text.
/// That text fallback exists only so the logic can be tested without symlinks.
/// If the last component is not `nvme<digits>`, for example a multipath head
/// under `nvme-subsystem`, this returns Err naming that component.
pub fn ctrl_for_ns_sysfs(root: &Path, ns: &str) -> Result<String, String> {
    let p = root.join("block").join(ns).join("device");
    let target = match fs::read_link(&p) {
        Ok(t) => t.to_string_lossy().into_owned(),
        Err(_) => read_text(&p)?,
    };
    let comp = last_component(&target);
    if is_nvme_ctrl(comp) {
        Ok(comp.to_string())
    } else {
        Err(format!(
            "namespace {}: device target is not a controller: {:?} (from {})",
            ns,
            comp,
            p.display()
        ))
    }
}

/// Name-only guess; do not use to pick a device; use ctrl_for_ns_sysfs.
///
/// With NVMe native multipath the number in "nvme<N>n<M>" is the subsystem
/// instance, not the controller, so this guess can name the wrong device.
/// Returns Some only for the plain "nvme<N>n<M>" block form, and None for
/// "nvme<C>c<X>n<N>". The generic character device is "ng<X>n<N>" (for
/// example ng0n1), which is not handled here either and gives None.
pub fn ctrl_for_ns(ns: &str) -> Option<String> {
    let rest = ns.strip_prefix("nvme")?;
    let ctrl_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if ctrl_len == 0 {
        return None;
    }
    let (ctrl, tail) = rest.split_at(ctrl_len);
    let ok = match tail.strip_prefix('n') {
        Some(d) => !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    };
    if ok {
        Some(format!("nvme{}", ctrl))
    } else {
        None
    }
}

/// Discard is supported when both granularity and max bytes are readable and > 0.
pub fn discard_supported(q: &BlockQueueSysfs) -> Option<bool> {
    match (&q.discard_granularity, &q.discard_max_bytes) {
        (Attr::Value(g), Attr::Value(m)) => Some(*g > 0 && *m > 0),
        _ => None,
    }
}

/// Find the single controller under `<root>/class/nvme/` whose trimmed serial
/// equals `serial` (trimmed). Zero matches or two or more is an error; a
/// duplicate is never resolved by picking one.
pub fn find_ctrl_by_serial(root: &Path, serial: &str) -> Result<String, String> {
    let want = serial.trim();
    if want.is_empty() {
        return Err("empty serial".to_string());
    }
    let dir = root.join("class").join("nvme");
    let entries = fs::read_dir(&dir).map_err(|e| io_reason(&e, &dir))?;
    let mut hits: Vec<String> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let name = match entry.file_name().into_string() {
            Ok(n) => n,
            Err(_) => continue,
        };
        if let Ok(s) = read_text(&entry.path().join("serial")) {
            if s == want {
                hits.push(name);
            }
        }
    }
    match hits.len() {
        0 => Err(format!("no NVMe controller with serial {:?}", want)),
        1 => Ok(hits.remove(0)),
        _ => Err("duplicate serial".to_string()),
    }
}

/// Human PCIe link label from sysfs `current_link_speed` (e.g. "16.0 GT/s PCIe")
/// and `current_link_width` (e.g. "4"). Unknown parts show as "?".
pub fn link_label(speed: &str, width: &str) -> String {
    let token = speed.split_whitespace().next().unwrap_or("");
    let gen: Option<u32> = match token.parse::<f64>() {
        Ok(2.5) => Some(1),
        Ok(5.0) => Some(2),
        Ok(8.0) => Some(3),
        Ok(16.0) => Some(4),
        Ok(32.0) => Some(5),
        Ok(64.0) => Some(6),
        _ => None,
    };
    let w = match width.trim().parse::<u32>() {
        Ok(n) => n.to_string(),
        Err(_) => "?".to_string(),
    };
    match gen {
        Some(g) => format!("PCIe Gen{} x{}", g, w),
        None => format!("PCIe ? x{}", w),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    /// Fake sysfs root in a unique temp folder, removed on drop.
    struct Tree {
        root: PathBuf,
    }

    impl Tree {
        fn new(tag: &str) -> Tree {
            let n = SEQ.fetch_add(1, Ordering::SeqCst);
            let root = std::env::temp_dir().join(format!(
                "mapio_sysfs_{}_{}_{}",
                tag,
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Tree { root }
        }

        fn put(&self, rel: &str, content: &str) {
            let p = self.root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn unknown_contains(a: &Attr<impl std::fmt::Debug>, needle: &str) -> bool {
        match a {
            Attr::Unknown(r) => r.contains(needle),
            Attr::Value(_) => false,
        }
    }

    #[test]
    fn ctrl_reads_all_fields_trimmed_and_hex() {
        let t = Tree::new("ctrl_full");
        t.put("class/nvme/nvme0/transport", "pcie\n");
        t.put("class/nvme/nvme0/state", "  live  \n");
        t.put("class/nvme/nvme0/cntlid", "0x1f\n");
        t.put("class/nvme/nvme0/queue_count", "16\n");
        t.put("class/nvme/nvme0/sqsize", " 1023 ");
        t.put("class/nvme/nvme0/model", "Example SSD 1TB\n");
        t.put("class/nvme/nvme0/serial", "  S123ABC \n");
        t.put("class/nvme/nvme0/firmware_rev", "1.2.3\n");
        t.put("class/nvme/nvme0/hmb", "0\n");

        let c = read_ctrl(&t.root, "nvme0");
        assert_eq!(c.name, "nvme0");
        assert_eq!(c.transport, Attr::Value("pcie".to_string()));
        assert_eq!(c.state, Attr::Value("live".to_string()));
        assert_eq!(c.cntlid, Attr::Value(31));
        assert_eq!(c.queue_count, Attr::Value(16));
        assert_eq!(c.sqsize, Attr::Value(1023));
        assert_eq!(c.model, Attr::Value("Example SSD 1TB".to_string()));
        assert_eq!(c.serial, Attr::Value("S123ABC".to_string()));
        assert_eq!(c.firmware_rev, Attr::Value("1.2.3".to_string()));
        assert_eq!(c.hmb, Attr::Value(0));
    }

    #[test]
    fn ctrl_missing_files_are_unknown_with_reason() {
        let t = Tree::new("ctrl_missing");
        let c = read_ctrl(&t.root, "nvme9");
        assert!(unknown_contains(&c.transport, "missing file"));
        assert!(unknown_contains(&c.cntlid, "missing file"));
        assert!(unknown_contains(&c.hmb, "missing file"));
        assert!(unknown_contains(&c.serial, "missing file"));
    }

    #[test]
    fn ctrl_bad_number_is_parse_error_not_zero() {
        let t = Tree::new("ctrl_parse");
        t.put("class/nvme/nvme0/cntlid", "zz\n");
        t.put("class/nvme/nvme0/queue_count", "0x\n");
        t.put("class/nvme/nvme0/sqsize", "-4\n");
        t.put("class/nvme/nvme0/hmb", "");
        let c = read_ctrl(&t.root, "nvme0");
        assert!(unknown_contains(&c.cntlid, "parse error"));
        assert!(unknown_contains(&c.queue_count, "parse error"));
        assert!(unknown_contains(&c.sqsize, "parse error"));
        assert!(unknown_contains(&c.hmb, "parse error"));
    }

    #[test]
    fn ctrl_u32_overflow_is_unknown() {
        let t = Tree::new("ctrl_overflow");
        t.put("class/nvme/nvme0/cntlid", "4294967296\n");
        t.put("class/nvme/nvme0/sqsize", "0xFFFFFFFF\n");
        let c = read_ctrl(&t.root, "nvme0");
        assert!(unknown_contains(&c.cntlid, "does not fit"));
        assert_eq!(c.sqsize, Attr::Value(u32::MAX));
    }

    #[test]
    fn unreadable_path_gives_unknown_reason() {
        // A directory where a file is expected cannot be read as text.
        let t = Tree::new("ctrl_unreadable");
        fs::create_dir_all(t.root.join("class/nvme/nvme0/model")).unwrap();
        let c = read_ctrl(&t.root, "nvme0");
        assert!(matches!(c.model, Attr::Unknown(_)));
    }

    #[test]
    fn permission_denied_reason_is_named() {
        let e = io::Error::new(io::ErrorKind::PermissionDenied, "denied");
        let r = io_reason(&e, Path::new("/x/serial"));
        assert!(r.starts_with("permission denied"), "{}", r);
        let m = io_reason(&io::Error::new(io::ErrorKind::NotFound, "nf"), Path::new("/x/y"));
        assert!(m.starts_with("missing file"), "{}", m);
    }

    #[test]
    fn parse_u64_decimal_and_hex() {
        assert_eq!(parse_u64("42"), Ok(42));
        assert_eq!(parse_u64("0x1F"), Ok(31));
        assert_eq!(parse_u64("0X10"), Ok(16));
        assert!(parse_u64("0x").is_err());
        assert!(parse_u64("").is_err());
        assert!(parse_u64("12abc").is_err());
    }

    #[test]
    fn queue_reads_values_and_missing() {
        let t = Tree::new("queue");
        t.put("block/nvme0n1/queue/discard_granularity", "512\n");
        t.put("block/nvme0n1/queue/discard_max_bytes", "0x100000\n");
        t.put("block/nvme0n1/queue/logical_block_size", "4096\n");
        t.put("block/nvme0n1/queue/rotational", "0\n");
        let q = read_queue(&t.root, "nvme0n1");
        assert_eq!(q.discard_granularity, Attr::Value(512));
        assert_eq!(q.discard_max_bytes, Attr::Value(1 << 20));
        assert_eq!(q.logical_block_size, Attr::Value(4096));
        assert_eq!(q.rotational, Attr::Value(0));

        let none = read_queue(&t.root, "nvme7n1");
        assert!(unknown_contains(&none.discard_granularity, "missing file"));
        assert!(unknown_contains(&none.rotational, "missing file"));
    }

    #[test]
    fn discard_supported_cases() {
        let v = |g: u64, m: u64| BlockQueueSysfs {
            discard_granularity: Attr::Value(g),
            discard_max_bytes: Attr::Value(m),
            logical_block_size: Attr::Unknown("x".into()),
            rotational: Attr::Unknown("x".into()),
        };
        assert_eq!(discard_supported(&v(512, 1 << 20)), Some(true));
        assert_eq!(discard_supported(&v(0, 1 << 20)), Some(false));
        assert_eq!(discard_supported(&v(512, 0)), Some(false));
        let unk = BlockQueueSysfs {
            discard_granularity: Attr::Unknown("missing file: g".into()),
            discard_max_bytes: Attr::Value(4096),
            logical_block_size: Attr::Value(512),
            rotational: Attr::Value(0),
        };
        assert_eq!(discard_supported(&unk), None);
    }

    #[test]
    fn ctrl_for_ns_cases() {
        assert_eq!(ctrl_for_ns("nvme0n1").as_deref(), Some("nvme0"));
        assert_eq!(ctrl_for_ns("nvme1n2").as_deref(), Some("nvme1"));
        assert_eq!(ctrl_for_ns("nvme12n34").as_deref(), Some("nvme12"));
        // Generic character form and char device names are not the block form.
        assert_eq!(ctrl_for_ns("nvme0c1n1"), None);
        assert_eq!(ctrl_for_ns("ng0n1"), None);
        assert_eq!(ctrl_for_ns("sda"), None);
        assert_eq!(ctrl_for_ns("nvme0"), None);
        assert_eq!(ctrl_for_ns("nvmen1"), None);
        assert_eq!(ctrl_for_ns("nvme0n"), None);
        assert_eq!(ctrl_for_ns("nvme0x1"), None);
    }

    #[test]
    fn ctrl_for_ns_sysfs_text_fallback_uses_device_not_name() {
        // Name says nvme0, the device target says nvme3: the target wins.
        let t = Tree::new("ctrl_sysfs_file");
        t.put(
            "block/nvme0n1/device",
            "/sys/devices/pci0000:00/0000:00:01.0/nvme/nvme3\n",
        );
        assert_eq!(ctrl_for_ns_sysfs(&t.root, "nvme0n1"), Ok("nvme3".to_string()));
    }

    #[test]
    fn ctrl_for_ns_sysfs_multipath_head_is_refused() {
        let t = Tree::new("ctrl_sysfs_mpath");
        t.put(
            "block/nvme0n1/device",
            "/sys/devices/virtual/nvme-subsystem/nvme-subsys0\n",
        );
        let r = ctrl_for_ns_sysfs(&t.root, "nvme0n1");
        let e = r.expect_err("multipath head must not resolve to a controller");
        assert!(e.contains("nvme-subsys0"), "{}", e);
    }

    #[test]
    fn ctrl_for_ns_sysfs_missing_is_err_with_reason() {
        let t = Tree::new("ctrl_sysfs_missing");
        let e = ctrl_for_ns_sysfs(&t.root, "nvme5n1").unwrap_err();
        assert!(e.contains("missing file"), "{}", e);
    }

    #[cfg(unix)]
    #[test]
    fn ctrl_for_ns_sysfs_symlink_target() {
        let t = Tree::new("ctrl_sysfs_link");
        fs::create_dir_all(t.root.join("block/nvme1n1")).unwrap();
        std::os::unix::fs::symlink(
            "../../class/nvme/nvme2",
            t.root.join("block/nvme1n1/device"),
        )
        .unwrap();
        assert_eq!(ctrl_for_ns_sysfs(&t.root, "nvme1n1"), Ok("nvme2".to_string()));
    }

    #[test]
    fn find_ctrl_by_serial_one_match() {
        let t = Tree::new("serial_one");
        t.put("class/nvme/nvme0/serial", "AAA111\n");
        t.put("class/nvme/nvme1/serial", "BBB222\n");
        assert_eq!(find_ctrl_by_serial(&t.root, "BBB222"), Ok("nvme1".to_string()));
        assert_eq!(find_ctrl_by_serial(&t.root, "  AAA111 "), Ok("nvme0".to_string()));
    }

    #[test]
    fn find_ctrl_by_serial_zero_matches_is_err() {
        let t = Tree::new("serial_zero");
        t.put("class/nvme/nvme0/serial", "AAA111\n");
        assert!(find_ctrl_by_serial(&t.root, "AAA11").is_err());
        assert!(find_ctrl_by_serial(&t.root, "").is_err());
    }

    #[test]
    fn find_ctrl_by_serial_duplicate_is_refused() {
        let t = Tree::new("serial_dup");
        t.put("class/nvme/nvme0/serial", "SAME\n");
        t.put("class/nvme/nvme1/serial", "SAME\n");
        t.put("class/nvme/nvme2/serial", "OTHER\n");
        assert_eq!(
            find_ctrl_by_serial(&t.root, "SAME"),
            Err("duplicate serial".to_string())
        );
    }

    #[test]
    fn find_ctrl_by_serial_missing_class_dir_is_err() {
        let t = Tree::new("serial_nodir");
        let r = find_ctrl_by_serial(&t.root, "X");
        assert!(r.is_err());
    }

    #[test]
    fn link_label_cases() {
        assert_eq!(link_label("16.0 GT/s PCIe", "4"), "PCIe Gen4 x4");
        assert_eq!(link_label("2.5 GT/s PCIe", "1"), "PCIe Gen1 x1");
        assert_eq!(link_label("5.0 GT/s PCIe", "2"), "PCIe Gen2 x2");
        assert_eq!(link_label("8.0 GT/s PCIe", "4"), "PCIe Gen3 x4");
        assert_eq!(link_label("32.0 GT/s PCIe", "4\n"), "PCIe Gen5 x4");
        assert_eq!(link_label("64.0 GT/s PCIe", "8"), "PCIe Gen6 x8");
        assert_eq!(link_label("", "4"), "PCIe ? x4");
        assert_eq!(link_label("7.5 GT/s PCIe", "4"), "PCIe ? x4");
        assert_eq!(link_label("16.0 GT/s PCIe", ""), "PCIe Gen4 x?");
    }
}
