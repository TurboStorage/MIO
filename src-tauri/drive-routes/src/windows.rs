//! Windows: opens the disk, finds the driver behind it and sends the requests built in `frames`.
use crate::frames::{self, Address, AtaRead, BadReply, Command, Reply, Wrapping};
use crate::pages::Listed;
use crate::bridge::{self, Bridge, Full, Layout, Version};
use crate::cable::{self, Cable, Rate};
use crate::stack::{DiskDriver, Filter, Filters};
use crate::{find_route, nvme_routes, trusted_without_route, Driver, Failure, Found, Refusal, Route, Transport};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const c_void, disposition: u32, flags: u32, template: *const c_void) -> isize;
    fn DeviceIoControl(handle: isize, code: u32, input: *const c_void, in_len: u32, output: *mut c_void, out_len: u32, returned: *mut u32, overlapped: *mut c_void) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn GetLastError() -> u32;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegGetValueW(root: isize, key: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, size: *mut u32) -> i32;
}
#[link(name = "version")]
extern "system" {
    fn GetFileVersionInfoSizeW(file: *const u16, nothing: *mut u32) -> u32;
    fn GetFileVersionInfoW(file: *const u16, nothing: u32, length: u32, data: *mut c_void) -> i32;
    fn VerQueryValueW(block: *const c_void, name: *const u16, value: *mut *const c_void, length: *mut u32) -> i32;
}
const LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
/// REG_SZ or REG_EXPAND_SZ, left as it is written.
const TEXT_VALUE: u32 = 0x1000_0000 | 6;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid(u32, u16, u16, [u8; 8]);
#[repr(C)]
struct PropertyKey(Guid, u32);

#[link(name = "cfgmgr32")]
extern "system" {
    fn CM_Get_Device_Interface_List_SizeW(length: *mut u32, class: *const Guid, device: *const u16, flags: u32) -> u32;
    fn CM_Get_Device_Interface_ListW(class: *const Guid, device: *const u16, buffer: *mut u16, length: u32, flags: u32) -> u32;
    fn CM_Get_Device_Interface_PropertyW(path: *const u16, key: *const PropertyKey, kind: *mut u32, buffer: *mut u8, size: *mut u32, flags: u32) -> u32;
    fn CM_Locate_DevNodeW(node: *mut u32, id: *const u16, flags: u32) -> u32;
    fn CM_Get_Parent(parent: *mut u32, node: u32, flags: u32) -> u32;
    fn CM_Get_Device_IDW(node: u32, buffer: *mut u16, length: u32, flags: u32) -> u32;
    fn CM_Get_DevNode_PropertyW(node: u32, key: *const PropertyKey, kind: *mut u32, buffer: *mut u8, size: *mut u32, flags: u32) -> u32;
}

const DISKS: Guid = Guid(0x53F5_6307, 0xB6BF, 0x11D0, [0x94, 0xF2, 0x00, 0xA0, 0xC9, 0x1E, 0xFB, 0x8B]);
const DEVICE: Guid = Guid(0xA45C_254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]);
const HUBS: Guid = Guid(0xF18A_0E88, 0xC30C, 0x11D0, [0x88, 0x15, 0x00, 0xA0, 0xC9, 0x06, 0xBE, 0xD8]);
const INSTANCE: PropertyKey = PropertyKey(Guid(0x78C3_4FC8, 0x104A, 0x4ACA, [0x9E, 0xA4, 0x52, 0x4D, 0x52, 0x99, 0x6E, 0x57]), 256);
/// GUID_DEVINTERFACE_VOLUME, and the drivers Windows stacked for a device, top first (DEVPKEY_Device_Stack).
const VOLUMES: Guid = Guid(0x53F5_630D, 0xB6BF, 0x11D0, [0x94, 0xF2, 0x00, 0xA0, 0xC9, 0x1E, 0xFB, 0x8B]);
const STACK: PropertyKey = PropertyKey(Guid(0x540B_947E, 0x8B40, 0x45BC, [0xA8, 0xA2, 0x6A, 0x0B, 0x89, 0x4C, 0xBD, 0xA2]), 14);
/// IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS.
const DISK_EXTENTS: u32 = 0x0056_0000;
const DESCRIPTION: PropertyKey = PropertyKey(DEVICE, 2);
const HARDWARE: PropertyKey = PropertyKey(DEVICE, 3);
const SERVICE: PropertyKey = PropertyKey(DEVICE, 6);
const ADDRESS: PropertyKey = PropertyKey(DEVICE, 30);
const ARRIVED: PropertyKey = PropertyKey(Guid(0x83DA_6326, 0x97A6, 0x4088, [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29]), 102);
const MAKER: PropertyKey = PropertyKey(Guid(0xA8B8_65DD, 0x2E3D, 0x4094, [0xAD, 0x97, 0xE5, 0x93, 0xA7, 0x0C, 0x75, 0xD6]), 9);
const VERSION: PropertyKey = PropertyKey(Guid(0xA8B8_65DD, 0x2E3D, 0x4094, [0xAD, 0x97, 0xE5, 0x93, 0xA7, 0x0C, 0x75, 0xD6]), 3);
const fn pci(id: u32) -> PropertyKey {
    PropertyKey(Guid(0x3AB2_2E31, 0x8264, 0x4B4E, [0x9A, 0xF5, 0xA8, 0xD2, 0xD8, 0xE3, 0x3E, 0x62]), id)
}

const QUERY_PROPERTY: u32 = 0x002D_1400;
const DEVICE_NUMBER: u32 = 0x002D_1080;
const SCSI_ADDRESS: u32 = 0x0004_1018;
const SCSI_MINIPORT: u32 = 0x0004_D008;
const SCSI_PASS_THROUGH: u32 = 0x0004_D004;
const ATA_PASS_THROUGH: u32 = 0x0004_D02C;
const USB_DESCRIPTOR: u32 = 0x0022_0410;
/// IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, _EX_V2 and _SUPERSPEEDPLUS_INFORMATION, usbioctl.h.
const USB_CONNECTION: u32 = 0x0022_0448;
const USB_CONNECTION_V2: u32 = 0x0022_045C;
const USB_SUPERSPEED_PLUS: u32 = 0x0022_0484;
const READ_WRITE: u32 = 0xC000_0000;
const ACCESS_DENIED: u32 = 5;
const SEMAPHORE_TIMEOUT: u32 = 121;
const TIMEOUT: u32 = 1460;

struct Handle(isize);
impl Handle {
    fn open(path: &str, access: u32) -> Result<Self, u32> {
        let name = wide(path);
        // SAFETY: `name` ends in a zero and outlives the call. Opening shares the disk and changes nothing.
        let handle = unsafe { CreateFileW(name.as_ptr(), access, 3, std::ptr::null(), 3, 0, std::ptr::null()) };
        if handle == -1 {
            // SAFETY: reads this thread's last error.
            Err(unsafe { GetLastError() })
        } else {
            Ok(Self(handle))
        }
    }
    fn control(&self, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize, u32> {
        let mut returned = 0u32;
        // SAFETY: both buffers are valid for the lengths passed, and the call waits for the result.
        let ok = unsafe {
            DeviceIoControl(self.0, code, input.as_ptr().cast(), input.len() as u32, output.as_mut_ptr().cast(), output.len() as u32, &mut returned, std::ptr::null_mut())
        };
        // SAFETY: reads this thread's last error.
        if ok == 0 { Err(unsafe { GetLastError() }) } else { Ok(returned as usize) }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `open` and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text).encode_wide().chain([0]).collect()
}
fn u16s(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|unit| *unit != 0).collect();
    String::from_utf16_lossy(&units)
}
fn word(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).map_or(0, |part| u32::from_le_bytes([part[0], part[1], part[2], part[3]]))
}

fn listed(disk: &Handle) -> Option<Listed> {
    let mut out = vec![0u8; 4096];
    let got = disk.control(QUERY_PROPERTY, &[0u8; 12], &mut out).ok()?;
    let out = &out[..got];
    let text = |at: usize| match word(out, at) as usize {
        0 => String::new(),
        from => out.get(from..).map_or(String::new(), |rest| rest.iter().take_while(|byte| **byte != 0).map(|byte| char::from(*byte)).collect::<String>().trim().to_string()),
    };
    let (vendor, product) = (text(12), text(16));
    let model = [vendor, product].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    Some(Listed { model, serial: text(24), firmware: text(20), bus: word(out, 28) })
}

fn property(node: u32, key: &PropertyKey) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; 1024];
    let (mut kind, mut size) = (0u32, buffer.len() as u32);
    // SAFETY: the buffer is valid for `size` bytes and the key is a static.
    let status = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, buffer.as_mut_ptr(), &mut size, 0) };
    buffer.truncate(size as usize);
    (status == 0).then_some(buffer)
}
fn number(node: u32, id: u32) -> Option<u32> {
    property(node, &pci(id)).filter(|value| value.len() == 4).map(|value| word(&value, 0))
}

/// Two hexadecimal numbers after the given marks in a device's instance ID.
fn ids(instance: &str, first: &str, second: &str) -> Option<(u16, u16)> {
    let after = |mark: &str| u16::from_str_radix(instance.split_once(mark)?.1.get(..4)?, 16).ok();
    Some((after(first)?, after(second)?))
}

/// The paths of all present devices of one kind.
fn interfaces(kind: &Guid) -> Vec<String> {
    let mut length = 0u32;
    // SAFETY: plain out-parameter calls; the second fills the buffer sized by the first.
    let paths = unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut length, kind, std::ptr::null(), 0) != 0 || length == 0 {
            return Vec::new();
        }
        let mut buffer = vec![0u16; length as usize];
        if CM_Get_Device_Interface_ListW(kind, std::ptr::null(), buffer.as_mut_ptr(), length, 0) != 0 {
            return Vec::new();
        }
        buffer
    };
    paths.split(|unit| *unit == 0).filter(|path| !path.is_empty()).map(String::from_utf16_lossy).collect()
}

fn node_of(path: &str) -> Option<u32> {
    let name = wide(path);
    let mut buffer = vec![0u8; 1024];
    let (mut kind, mut size, mut node) = (0u32, buffer.len() as u32, 0u32);
    // SAFETY: valid buffer and size; the instance ID it returns ends in a zero.
    if unsafe { CM_Get_Device_Interface_PropertyW(name.as_ptr(), &INSTANCE, &mut kind, buffer.as_mut_ptr(), &mut size, 0) } != 0 {
        return None;
    }
    let instance = wide(&u16s(&buffer[..size as usize]));
    // SAFETY: `instance` ends in a zero.
    (unsafe { CM_Locate_DevNodeW(&mut node, instance.as_ptr(), 0) } == 0).then_some(node)
}

fn disk_node(disk: u32) -> Option<u32> {
    interfaces(&DISKS).iter().filter(|path| {
        let mut out = [0u8; 12];
        Handle::open(path, 0).is_ok_and(|handle| handle.control(DEVICE_NUMBER, &[], &mut out).is_ok()) && word(&out, 4) == disk
    }).find_map(|path| node_of(path))
}

/// The volumes that lie on a disk, wholly or in part. They are opened without any right to their contents.
fn volume_nodes(disk: u32) -> Vec<u32> {
    interfaces(&VOLUMES).iter().filter(|path| {
        // VOLUME_DISK_EXTENTS: a count, then for each piece the disk number and where it lies, 24 bytes.
        let mut out = vec![0u8; 8 + 24 * 32];
        let Ok(got) = Handle::open(path, 0).and_then(|volume| volume.control(DISK_EXTENTS, &[], &mut out)) else { return false };
        out[..got].get(8..).is_some_and(|pieces| pieces.chunks_exact(24).take(word(&out, 0) as usize).any(|piece| word(piece, 0) == disk))
    }).filter_map(|path| node_of(path)).collect()
}

fn stack_of(node: u32) -> Vec<String> {
    let units: Vec<u16> = property(node, &STACK).unwrap_or_default().chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    units.split(|unit| *unit == 0).filter(|part| !part.is_empty()).map(String::from_utf16_lossy).collect()
}

/// The name of the part of a file's version information that is numbers.
const ROOT: &str = r"\";
/// VS_FIXEDFILEINFO: a signature, then after four bytes the file's version in two halves.
fn fixed_version(info: &[u8]) -> Option<String> {
    (info.len() >= 16 && word(info, 0) == 0xFEEF_04BD).then(|| format!("{}.{}.{}.{}", word(info, 8) >> 16, word(info, 8) & 0xFFFF, word(info, 12) >> 16, word(info, 12) & 0xFFFF))
}

/// Windows tells a program whose manifest does not name Windows 10 that Windows' own files are version 6.2. Such a number
/// is not the driver's, so no version is kept.
fn real_version(maker: &str, version: String) -> String {
    if maker.starts_with("Microsoft") && version.starts_with("6.2.") { String::new() } else { version }
}

/// Name, maker and version of a driver, from its file. Looked up once for each.
fn filter(service: &str) -> Filter {
    static FILES: Mutex<Vec<Filter>> = Mutex::new(Vec::new());
    let files = || FILES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(known) = files().iter().find(|known| known.service == service) {
        return known.clone();
    }
    let (key, value) = (wide(&format!(r"SYSTEM\CurrentControlSet\Services\{service}")), wide("ImagePath"));
    let mut image = vec![0u8; 2048];
    let mut size = image.len() as u32;
    // SAFETY: both names end in a zero and the buffer is valid for `size` bytes.
    let status = unsafe { RegGetValueW(LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), TEXT_VALUE, std::ptr::null_mut(), image.as_mut_ptr().cast(), &mut size) };
    let image = if status == 0 { u16s(&image[..size as usize]) } else { String::new() };
    let file = wide(&crate::stack::driver_file(service, &image, &std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())));
    let mut found = Filter { service: service.into(), ..Default::default() };
    // SAFETY: the name ends in a zero, and the block is as long as Windows asked for.
    let block = unsafe {
        let length = GetFileVersionInfoSizeW(file.as_ptr(), std::ptr::null_mut());
        let mut block = vec![0u8; length as usize];
        (length > 0 && GetFileVersionInfoW(file.as_ptr(), 0, length, block.as_mut_ptr().cast()) != 0).then_some(block)
    };
    if let Some(block) = block {
        // Windows counts texts in characters and the list of languages in bytes.
        let ask = |name: &str, width: usize| -> Option<Vec<u8>> {
            let name = wide(name);
            let (mut at, mut length) = (std::ptr::null(), 0u32);
            // SAFETY: the block came from Windows and outlives the copy made here.
            let ok = unsafe { VerQueryValueW(block.as_ptr().cast(), name.as_ptr(), &mut at, &mut length) } != 0 && !at.is_null();
            let bytes = length as usize * width;
            let inside = at as usize >= block.as_ptr() as usize && (at as usize).saturating_add(bytes) <= block.as_ptr() as usize + block.len();
            // SAFETY: checked to lie inside the block.
            (ok && inside).then(|| unsafe { std::slice::from_raw_parts(at.cast::<u8>(), bytes) }.to_vec())
        };
        let language = ask(r"\VarFileInfo\Translation", 1).filter(|list| list.len() >= 4).map_or("040904b0".into(), |list| format!("{:04x}{:04x}", u16::from_le_bytes([list[0], list[1]]), u16::from_le_bytes([list[2], list[3]])));
        let text = |what: &str| ask(&format!(r"\StringFileInfo\{language}\{what}"), 2).map(|value| u16s(&value).trim().to_string()).unwrap_or_default();
        (found.description, found.maker, found.version) = (text("FileDescription"), text("CompanyName"), text("ProductVersion"));
        // The text can come from the language file next to the driver, which updates leave alone. The number is the driver's.
        if let Some(version) = ask(ROOT, 1).and_then(|info| fixed_version(&info)) {
            found.version = version;
        }
        found.version = real_version(&found.maker, std::mem::take(&mut found.version));
    }
    files().push(found.clone());
    found
}

/// The PCIe link of the drive: speed as a generation, and lanes; now and at most.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub speed: Option<u32>,
    pub width: Option<u32>,
    pub max_speed: Option<u32>,
    pub max_width: Option<u32>,
}

fn device_id(node: u32) -> Option<Vec<u16>> {
    let mut buffer = vec![0u16; 512];
    // SAFETY: the buffer is valid for its length, and the ID that comes back ends in a zero.
    (unsafe { CM_Get_Device_IDW(node, buffer.as_mut_ptr(), buffer.len() as u32, 0) } == 0).then_some(buffer)
}

/// The hub a USB device is plugged into, and the number of the port there.
fn usb_port(node: u32) -> Option<(u32, Handle)> {
    let port = property(node, &ADDRESS).filter(|value| value.len() == 4).map(|value| word(&value, 0))?;
    let mut parent = 0u32;
    // SAFETY: plain out-parameter call.
    if unsafe { CM_Get_Parent(&mut parent, node, 0) } != 0 {
        return None;
    }
    let id = device_id(parent)?;
    let mut length = 0u32;
    // SAFETY: `id` ends in a zero; the second call fills the buffer sized by the first.
    let paths = unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut length, &HUBS, id.as_ptr(), 0) != 0 || length < 2 {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if CM_Get_Device_Interface_ListW(&HUBS, id.as_ptr(), buffer.as_mut_ptr(), length, 0) != 0 {
            return None;
        }
        buffer
    };
    let end = paths.iter().position(|unit| *unit == 0)?;
    Some((port, Handle::open(&String::from_utf16_lossy(&paths[..end]), 0x4000_0000).ok()?))
}

/// The speed and lanes a USB device runs at now, from the hub's own record of that port.
fn usb_rate(node: u32) -> Option<Rate> {
    let (port, hub) = usb_port(node)?;
    let ask = |code: u32, size: usize, protocols: u32| {
        let mut buffer = vec![0u8; size];
        buffer[..4].copy_from_slice(&port.to_le_bytes());
        if code != USB_CONNECTION {
            buffer[4..8].copy_from_slice(&(size as u32).to_le_bytes());
            buffer[8..12].copy_from_slice(&protocols.to_le_bytes());
        }
        let request = buffer.clone();
        hub.control(code, &request, &mut buffer).ok()?;
        Some(buffer)
    };
    // Bit 0: SuperSpeed or faster now. Bit 2: SuperSpeedPlus or faster now. The caller names the protocols it knows.
    let flags = word(&ask(USB_CONNECTION_V2, 16, 7)?, 12);
    if flags & 4 != 0 {
        return cable::superspeed_plus(&ask(USB_SUPERSPEED_PLUS, 24, 0)?);
    }
    if flags & 1 != 0 {
        return Some(Rate { lane_mbps: 5_000, lanes: 1 });
    }
    // USB_NODE_CONNECTION_INFORMATION_EX: the speed is the byte after the device descriptor and the configuration.
    let lane_mbps = match ask(USB_CONNECTION, 512, 0)?[23] {
        2 => 480,
        1 => 12,
        _ => return None,
    };
    Some(Rate { lane_mbps, lanes: 1 })
}

/// Whether a USB device has the descriptors of an ASMedia NVMe bridge. Its hub is asked for them, as Windows does itself.
/// None when they could not be read.
fn asmedia_descriptors(node: u32) -> Option<Layout> {
    let (port, hub) = usb_port(node)?;
    let ask = |kind: u8| {
        // USB_DESCRIPTOR_REQUEST: the port, then a standard Get Descriptor for up to 256 bytes.
        let mut buffer = vec![0u8; 12 + 256];
        buffer[..4].copy_from_slice(&port.to_le_bytes());
        (buffer[4], buffer[5], buffer[7], buffer[11]) = (0x80, 6, kind, 1);
        let request = buffer.clone();
        let got = hub.control(USB_DESCRIPTOR, &request, &mut buffer).ok()?;
        Some(buffer.get(12..got)?.to_vec())
    };
    let configuration = ask(2)?;
    if !bridge::asmedia_interfaces(&configuration) {
        return Some(Layout::Other);
    }
    Some(if bridge::asmedia_layout(&configuration, &ask(15)?) { Layout::Asmedia } else { Layout::Other })
}

fn driver(disk: u32) -> Result<(Driver, Option<Link>), Refusal> {
    driver_of_node(disk_node(disk))
}

/// Whether a walk up the device tree said what the disk hangs on. A USB device on the way has to be one whose numbers
/// were read; without one, the walk has to have got as far as a PCI device or the root of the tree.
fn attachment_read(saw_usb: bool, usb_named: bool, reached_pci: bool, reached_root: bool) -> bool {
    if saw_usb {
        usb_named
    } else {
        reached_pci || reached_root
    }
}

/// The drivers above a disk's device node. `None`, and a walk that ends before it says how the disk is attached, are a
/// refusal: a disk is not taken to be off USB because nothing was found.
fn driver_of_node(node: Option<u32>) -> Result<(Driver, Option<Link>), Refusal> {
    let mut found = Driver::default();
    let mut link = None;
    let Some(mut node) = node else { return Err(Refusal::UnknownAttachment) };
    let Some(disk_id) = device_id(node) else { return Err(Refusal::UnknownAttachment) };
    let (mut saw_usb, mut reached_root) = (false, false);
    found.disk_plugged = plugged(&instance_of(&disk_id), node);
    let text = |node: u32, key: &PropertyKey| property(node, key).map(|value| u16s(&value)).unwrap_or_default();
    found.disk = DiskDriver { service: text(node, &SERVICE), version: text(node, &VERSION), maker: text(node, &MAKER) };
    for _ in 0..24 {
        let mut parent = 0u32;
        // SAFETY: plain out-parameter call.
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != 0 {
            break;
        }
        node = parent;
        let Some(buffer) = device_id(node) else { break };
        let instance = instance_of(&buffer);
        saw_usb |= instance.starts_with("USB\\");
        reached_root |= instance.starts_with("HTREE\\");
        if found.service.is_empty() {
            found.service = text(node, &SERVICE);
            found.description = text(node, &DESCRIPTION);
            found.version = text(node, &VERSION);
            found.maker = text(node, &MAKER);
        }
        if found.usb.is_none() && instance.starts_with("USB\\") {
            found.usb = ids(&instance, "VID_", "PID_");
            let hardware = property(node, &HARDWARE).map(|value| u16s(&value)).unwrap_or_default();
            found.usb_revision = hardware.split_once("&REV_").and_then(|(_, rest)| u16::from_str_radix(rest.get(..4)?, 16).ok());
            found.plugged = plugged(&instance, node);
            if found.usb.is_some() && !bridge::listed(&found) {
                found.asmedia_layout = bridge::asmedia_once(&found, || bridge::within_slow(move || asmedia_descriptors(node)));
            }
        }
        if instance.starts_with("PCI\\") {
            if found.pci.is_some() {
                // Above the drive's own controller only a cable is of interest.
                found.thunderbolt |= ids(&instance, "VEN_", "DEV_").is_some_and(crate::thunderbolt_bridge);
                continue;
            }
            found.pci = ids(&instance, "VEN_", "DEV_");
            // SUBSYS_ is the device ID and then the vendor ID, eight digits in one.
            found.board = instance.split_once("SUBSYS_").and_then(|(_, rest)| u32::from_str_radix(rest.get(..8)?, 16).ok()).filter(|both| *both != 0).map(|both| (both as u16, (both >> 16) as u16));
            // Class 01h subclass 04h is a RAID controller; VMD shows itself as one.
            found.hides_drive = found.usb.is_some() || (number(node, 3), number(node, 4)) == (Some(1), Some(4));
            let some = |id| number(node, id).filter(|value| *value > 0);
            let read = Link { speed: some(9), width: some(10), max_speed: some(11), max_width: some(12) };
            link = (!found.hides_drive && read.speed.is_some() && read.width.is_some()).then_some(read);
            if found.usb.is_some() {
                break;
            }
        }
    }
    if !attachment_read(saw_usb, found.usb.is_some(), found.pci.is_some(), reached_root) {
        return Err(Refusal::UnknownAttachment);
    }
    Ok((found, link))
}

fn instance_of(id: &[u16]) -> String {
    let end = id.iter().position(|unit| *unit == 0).unwrap_or(0);
    String::from_utf16_lossy(&id[..end]).to_ascii_uppercase()
}

fn plugged(instance: &str, node: u32) -> String {
    format!("{instance} {:02X?}", property(node, &ARRIVED).unwrap_or_default())
}
/// Whether the device a `plugged` text names is present, and was not pulled out since.
fn still_present(identity: &str) -> bool {
    let Some(instance) = identity.split(' ').next() else { return false };
    let (id, mut node) = (instance.encode_utf16().chain([0]).collect::<Vec<_>>(), 0u32);
    // SAFETY: the ID ends in a zero, and only a device that is present is found.
    let present = unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), 0) } == 0;
    present && plugged(instance, node) == identity
}

/// Whether the disk and its USB adapter are still the ones that were looked at, and were not pulled out since. While the adapter is there, its disk
/// number belongs to nobody else. Always true for a drive without one.
pub fn still_plugged(driver: &Driver) -> bool {
    if !driver.disk_plugged.is_empty() && !still_present(&driver.disk_plugged) {
        return false;
    }
    driver.usb.is_none() || still_present(&driver.plugged)
}

struct Send<'a> {
    number: u32,
    disk: &'a Handle,
    driver: &'a Driver,
    bridge: &'a Bridge,
}

fn failure(error: u32) -> Failure {
    if error == ACCESS_DENIED { Failure::Denied } else { Failure::Refused }
}
fn answer(result: Result<Reply, BadReply>) -> Result<Reply, Failure> {
    result.map_err(|bad| match bad {
        BadReply::Drive { kind, code } => Failure::Drive { kind, code },
        BadReply::Driver(_) | BadReply::Malformed => Failure::Refused,
    })
}

impl Send<'_> {
    fn address(&self) -> Result<Address, Failure> {
        let mut out = [0u8; 8];
        self.disk.control(SCSI_ADDRESS, &[], &mut out).map_err(failure)?;
        Ok(Address { port: out[4], path: out[5], target: out[6], lun: out[7] })
    }
    fn miniport(&self, build: impl Fn(Address) -> Option<Vec<u8>>, parse: impl Fn(&[u8], usize) -> Result<Reply, BadReply>) -> Result<Reply, Failure> {
        let address = self.address()?;
        let request = build(address).ok_or(Failure::Refused)?;
        let port = Handle::open(&format!(r"\\.\Scsi{}:", address.port), READ_WRITE).map_err(failure)?;
        let mut out = request.clone();
        let returned = port.control(SCSI_MINIPORT, &request, &mut out).map_err(failure)?;
        answer(parse(&out, returned))
    }
    fn scsi(&self, commands: &[frames::Scsi]) -> Result<Vec<Vec<u8>>, Failure> {
        // One turn for all of them: a read can take several commands.
        let turn = bridge::turn(self.driver, &format!("disk {}", self.number))?;
        let disk = Handle::open(&format!(r"\\.\PhysicalDrive{}", self.number), READ_WRITE).map_err(failure)?;
        // Checked with the disk open: another adapter in its place never gets what was meant for this one.
        if !still_plugged(self.driver) {
            return Err(Failure::Refused);
        }
        let mut answers = Vec::new();
        for command in commands {
            let request = frames::scsi_request(command).ok_or(Failure::Refused)?;
            let mut out = request.clone();
            answers.push(turn.send(self.driver, || {
                let returned = disk.control(SCSI_PASS_THROUGH, &request, &mut out).map_err(|error| match error {
                    SEMAPHORE_TIMEOUT | TIMEOUT => bridge::after_failure(self.driver, Duration::ZERO, true, failure(error)),
                    other => failure(other),
                })?;
                frames::scsi_reply(&out, returned, command).map_err(|_| if frames::unknown_command(frames::scsi_sense(&out)) { Failure::UnknownCommand } else { Failure::Refused })
            })?);
        }
        Ok(answers)
    }
    fn full(&self, full: Full) -> Result<Reply, Failure> {
        let chip = bridge::chip(self.driver).ok_or(Failure::Refused)?;
        self.bridge.full(chip, full, &|commands| self.scsi(commands))
    }
    fn wrapped(&self, wrapping: Wrapping, command: Command) -> Result<Reply, Failure> {
        let commands = frames::scsi_commands(wrapping, command).ok_or(Failure::Refused)?;
        let data = self.scsi(&commands)?.pop().ok_or(Failure::Refused)?;
        bridge::whole(data, command.length())
    }
}

impl Transport for Send<'_> {
    fn send(&mut self, route: Route, command: Command) -> Result<Reply, Failure> {
        // A namespace's page and settings are a question for the disk, never for the adapter.
        let property = match route {
            Route::AdapterQuery if !matches!(command, Command::IdentifyNamespace { .. } | Command::Feature { id: 5, .. }) => 49,
            _ => 50,
        };
        match route {
            Route::AdapterQuery | Route::DeviceQuery => {
                let request = frames::query_request(property, command).ok_or(Failure::Refused)?;
                let mut out = request.clone();
                let returned = self.disk.control(QUERY_PROPERTY, &request, &mut out).map_err(failure)?;
                answer(frames::query_reply(&out, returned, command))
            }
            Route::IntelRst if self.driver.is("iaStor") => self.miniport(|address| frames::rst_request(address, command), |out, got| frames::rst_reply(out, got, command)),
            Route::IntelVroc | Route::NvmeMiniport => {
                let raid = route == Route::IntelVroc;
                self.miniport(|address| frames::miniport_request(raid, address, command), |out, got| frames::miniport_reply(raid, out, got, command))
            }
            Route::SamsungDriver => self.wrapped(Wrapping::Samsung, command),
            Route::RealtekUsb => self.wrapped(Wrapping::Realtek, command),
            Route::AsmediaUsb => self.wrapped(Wrapping::Asmedia, command),
            route if route.complete_bridge() => self.full(Full::Nvme(command)),
            _ => Err(Failure::Refused),
        }
    }
}

/// What was learned about a disk: the route, or why there is none. A refusal is asked again after a while.
type Known = HashMap<(u32, String), (Result<Route, Refusal>, Instant)>;
static KNOWN: OnceLock<Mutex<Known>> = OnceLock::new();
const ASK_AGAIN: Duration = Duration::from_secs(300);

fn known<T>(use_it: impl FnOnce(&mut Known) -> T) -> T {
    let mut known = KNOWN.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    use_it(&mut known)
}

/// The temperatures Windows reports for a disk. None for a value the drive does not report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Temperatures {
    pub current: Option<i32>,
    pub warning: Option<i32>,
    pub critical: Option<i32>,
    pub sensors: Vec<i32>,
}

/// StorageDeviceTemperatureProperty is 52. The first entry is the drive's own temperature, the others its sensors.
/// 8000h stands for a value that is not reported.
pub fn temperatures(descriptor: &[u8]) -> Option<Temperatures> {
    let value = |at: usize| descriptor.get(at..at + 2).map(|two| i32::from(i16::from_le_bytes([two[0], two[1]]))).filter(|c| (-60..=200).contains(c));
    let limit = |at: usize| value(at).filter(|c| *c > 0);
    let count = usize::from(*descriptor.get(12)?) | usize::from(*descriptor.get(13)?) << 8;
    let all: Vec<Option<i32>> = (0..count.min(16)).map(|index| value(26 + index * 16)).collect();
    let current = (*all.first()?)?;
    Some(Temperatures { current: Some(current), warning: limit(10).or_else(|| limit(28)), critical: limit(8), sensors: all.into_iter().skip(1).flatten().collect() })
}

/// One physical disk and the driver that serves it.
pub struct Drive {
    number: u32,
    handle: Handle,
    pub listed: Listed,
    pub driver: Driver,
    pub link: Option<Link>,
    found: Option<Result<Found, Refusal>>,
    bridge: Bridge,
}

impl Drive {
    pub fn open(number: u32) -> Result<Self, Refusal> {
        let handle = Handle::open(&format!(r"\\.\PhysicalDrive{number}"), 0).map_err(|_| Refusal::NoDisk)?;
        let listed = listed(&handle).ok_or(Refusal::NoDisk)?;
        let (driver, link) = driver(number)?;
        Ok(Self { number, handle, listed, driver, link, found: None, bridge: Bridge::default() })
    }

    /// The filter drivers on the disk and on its volumes, from the stack Windows built for each. The drive is asked nothing.
    pub fn filters(&self) -> Option<Filters> {
        let node = disk_node(self.number)?;
        let once = |services: Vec<String>| {
            let mut found: Vec<Filter> = Vec::new();
            for service in services {
                if !found.iter().any(|known| known.service.eq_ignore_ascii_case(&service)) {
                    found.push(filter(&service));
                }
            }
            found
        };
        let stack = stack_of(node);
        if stack.is_empty() {
            return None;
        }
        let volumes = volume_nodes(self.number).into_iter().flat_map(|volume| crate::stack::filters_in(&stack_of(volume), &["volume", "volmgr"])).collect();
        Some(Filters { disk: once(crate::stack::filters_in(&stack, &[&self.driver.disk.service, &self.driver.service])), volumes: once(volumes) })
    }

    /// The cable to an external drive. The drive itself is asked nothing.
    pub fn cable(&self) -> Option<Cable> {
        if self.driver.usb.is_none() && !self.driver.thunderbolt {
            return None;
        }
        let mut node = disk_node(self.number)?;
        let mut chips = Vec::new();
        for _ in 0..24 {
            let mut parent = 0u32;
            // SAFETY: plain out-parameter call.
            if unsafe { CM_Get_Parent(&mut parent, node, 0) } != 0 {
                break;
            }
            node = parent;
            let Some(buffer) = device_id(node) else { break };
            let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
            let instance = String::from_utf16_lossy(&buffer[..end]).to_ascii_uppercase();
            // One function of a device with several hangs on the device, and only that hangs on the hub.
            if self.driver.usb.is_some() && !instance.contains("&MI_") && ids(&instance, "VID_", "PID_") == self.driver.usb {
                return Some(Cable::Usb { rate: usb_rate(node) });
            }
            chips.extend(ids(&instance, "VEN_", "DEV_").map(cable::chip_generation));
        }
        // The first is the drive's own controller.
        let (device, port) = cable::ends(chips.get(1..).unwrap_or_default());
        self.driver.thunderbolt.then_some(Cable::Thunderbolt { device, port, rate: None, several: false })
    }

    /// Whether the disk's USB adapter is still the one this was opened on. A sender of its own asks after opening its handle.
    pub fn still_there(&self) -> bool {
        still_plugged(&self.driver)
    }

    /// The disk as it is plugged in now: for a USB adapter the key changes every time it arrives, so what one adapter
    /// could do says nothing about the next.
    fn key(&self) -> (u32, String) {
        (self.number, format!("{}|{}|{}", self.listed.model, self.listed.serial, self.driver.plugged))
    }

    /// The route to this drive and its own Identify Controller page. Tried once, then remembered for this drive.
    pub fn found(&mut self) -> Result<&Found, Refusal> {
        if self.found.is_none() {
            let key = self.key();
            let earlier = known(|known| known.get(&key).cloned());
            let mut send = Send { number: self.number, disk: &self.handle, driver: &self.driver, bridge: &self.bridge };
            let result = match earlier {
                Some((Err(refusal), when)) if when.elapsed() < ASK_AGAIN => Err(refusal),
                Some((Ok(route), _)) => find_route(&[route], &self.listed, &self.driver, &mut send).or_else(|_| find_route(&nvme_routes(&self.driver), &self.listed, &self.driver, &mut send)),
                _ => find_route(&nvme_routes(&self.driver), &self.listed, &self.driver, &mut send),
            };
            // A busy or silent adapter says nothing about the route: nothing is kept, and it is asked again the next time.
            if let Err(passing @ (Refusal::AdapterBusy | Refusal::AdapterSilent)) = &result {
                return Err(passing.clone());
            }
            known(|known| known.insert(key, (result.as_ref().map(|found| found.route).map_err(Clone::clone), Instant::now())));
            self.found = Some(result);
        }
        self.found.as_ref().map_or(Err(Refusal::NoDisk), |found| found.as_ref().map_err(Clone::clone))
    }

    /// Which namespace of the drive this disk is; 1 when nothing says otherwise.
    pub fn nsid(&mut self) -> u32 {
        self.found().ok().and_then(|found| found.nsid).unwrap_or(1)
    }

    /// One read over the drive's route. Where that route is closed to this user, the health log and the namespace page
    /// still come from Windows' own query, because those prove themselves.
    pub fn read(&mut self, command: Command) -> Result<(Route, Reply), Refusal> {
        let route = match self.found() {
            Ok(found) => found.route,
            Err(refusal) => {
                if self.listed.bus != 7 {
                    let mut send = Send { number: self.number, disk: &self.handle, driver: &self.driver, bridge: &self.bridge };
                    if let Ok(reply) = send.send(Route::DeviceQuery, command) {
                        if trusted_without_route(command, &reply.data) {
                            return Ok((Route::DeviceQuery, reply));
                        }
                    }
                }
                return Err(refusal);
            }
        };
        let mut send = Send { number: self.number, disk: &self.handle, driver: &self.driver, bridge: &self.bridge };
        send.send(route, command).map(|reply| (route, reply)).map_err(|failure| failure.refusal(&self.driver))
    }

    /// The firmware version of the USB bridge, where its maker has a read for it.
    pub fn bridge_version(&self) -> Option<Version> {
        let send = Send { number: self.number, disk: &self.handle, driver: &self.driver, bridge: &self.bridge };
        self.bridge.version(bridge::chip(&self.driver)?, &|commands| send.scsi(commands)).ok()
    }

    /// One read as a complete command through the USB bridge.
    pub fn full(&mut self, full: Full) -> Result<Reply, Refusal> {
        if !self.found()?.route.complete_bridge() {
            return Err(Failure::Refused.refusal(&self.driver));
        }
        let send = Send { number: self.number, disk: &self.handle, driver: &self.driver, bridge: &self.bridge };
        send.full(full).map_err(|failure| failure.refusal(&self.driver))
    }

    /// One ATA read for a SATA drive, through Windows' ATA pass-through and then through SCSI to ATA translation.
    pub fn ata(&mut self, read: AtaRead) -> Result<(Route, Vec<u8>), Refusal> {
        let good = |sector: &[u8]| match read {
            AtaRead::Identify => crate::ata::identity(sector).is_some(),
            AtaRead::SmartData => crate::ata::attributes(sector).is_some(),
        };
        let mut denied = false;
        match Handle::open(&format!(r"\\.\PhysicalDrive{}", self.number), READ_WRITE) {
            Err(error) => denied = error == ACCESS_DENIED,
            Ok(disk) => {
                let request = frames::ata_request(read);
                let mut out = request.clone();
                if self.driver.usb.is_none() && disk.control(ATA_PASS_THROUGH, &request, &mut out).is_ok() {
                    if let Some(sector) = frames::ata_reply(&out).ok().filter(|sector| good(sector)) {
                        return Ok((Route::AtaPassThrough, sector));
                    }
                }
                let send = Send { number: self.number, disk: &self.handle, driver: &self.driver, bridge: &self.bridge };
                if let Some(sector) = send.scsi(&[frames::sat_command(read)]).ok().and_then(|mut answers| answers.pop()).filter(|sector| good(sector)) {
                    return Ok((Route::ScsiToAta, sector));
                }
            }
        }
        let driver = self.driver.plain_name();
        if bridge::is_silent(&self.driver) {
            return Err(Refusal::AdapterSilent);
        }
        if bridge::is_busy(&self.driver) {
            return Err(Refusal::AdapterBusy);
        }
        Err(if denied { Refusal::NeedsAdministrator { driver } } else { Refusal::DriverRefuses { driver } })
    }

    /// Temperatures from Windows' own property, which needs no administrator and works for NVMe and most SATA drives.
    pub fn temperatures(&self) -> Option<Temperatures> {
        let mut query = [0u8; 12];
        query[0] = 52;
        let mut out = [0u8; 512];
        let got = self.handle.control(QUERY_PROPERTY, &query, &mut out).ok()?;
        temperatures(&out[..got])
    }
}

#[cfg(test)]
mod silence {
    use super::*;

    #[test]
    fn a_files_version_is_its_number() {
        let mut info = vec![0u8; 52];
        info[..4].copy_from_slice(&0xFEEF_04BDu32.to_le_bytes());
        info[8..12].copy_from_slice(&(10u32 << 16).to_le_bytes());
        info[12..16].copy_from_slice(&(26100u32 << 16 | 9974).to_le_bytes());
        assert_eq!(fixed_version(&info).as_deref(), Some("10.0.26100.9974"));
        assert_eq!((fixed_version(&info[..12]), fixed_version(&[0; 52])), (None, None));
    }

    #[test]
    fn the_version_windows_makes_up_for_old_programs_is_not_kept() {
        let kept = |maker: &str, version: &str| real_version(maker, version.to_string());
        assert_eq!(kept("Microsoft Corporation", "6.2.26100.1"), "");
        assert_eq!(kept("Microsoft Corporation", "10.0.26100.9974"), "10.0.26100.9974");
        // Another maker's own numbering is left as it is.
        assert_eq!(kept("Somebody", "6.2.0.1"), "6.2.0.1");
    }

    #[test]
    fn an_adapter_that_was_pulled_out_is_noticed() {
        assert!(still_plugged(&Driver::default()));
        assert!(!still_plugged(&Driver { usb: Some((0x0BDA, 0x9210)), plugged: r"USB\VID_0BDA&PID_9210\MADE-UP [01]".into(), ..Default::default() }));
        assert!(!still_plugged(&Driver { usb: Some((0x0BDA, 0x9210)), ..Default::default() }));
    }

    #[test]
    fn a_disk_without_a_device_node_is_not_taken_to_be_off_usb() {
        assert_eq!(driver_of_node(None).err(), Some(Refusal::UnknownAttachment));
        // A walk that got nowhere, and a USB device whose numbers were not read, say nothing either.
        assert!(!attachment_read(false, false, false, false));
        assert!(!attachment_read(true, false, true, true));
        assert!(attachment_read(true, true, false, false));
        assert!(attachment_read(false, false, true, false));
        assert!(attachment_read(false, false, false, true));
    }

    #[test]
    fn a_disk_that_left_is_noticed() {
        let gone = Driver { disk_plugged: r"SCSI\DISK&VEN_MADE&PROD_UP\0 [01]".into(), ..Default::default() };
        assert!(!still_plugged(&gone));
    }

    #[test]
    fn a_silent_adapter_is_sent_nothing() {
        let driver = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up silent adapter".into(), ..Default::default() };
        // There is no disk with this number, so opening it would be a refusal.
        let ask = |driver: &Driver| {
            let (disk, bridge) = (Handle(-1), Bridge::default());
            let result = Send { number: 999_999, disk: &disk, driver, bridge: &bridge }.scsi(&[bridge::version_command()]);
            std::mem::forget(disk);
            result
        };
        assert_eq!(ask(&driver), Err(Failure::Refused));
        bridge::after_failure(&driver, Duration::ZERO, true, Failure::Refused);
        assert_eq!(ask(&driver), Err(Failure::Silent));
    }
}
