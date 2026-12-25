//! NVMe purge (Sanitize / Format NVM) command builder.
//!
//! This module sends nothing itself. Sending goes through a caller-supplied
//! [`AdminSender`]. A [`PurgeAuthorization`] can only be obtained from
//! [`authorize`], which refuses unless every gate and every identity check passes.

/// SCSI SANITIZE (SBC-4) and REPORT SUPPORTED OPERATION CODES builders and parser. Builders only.
mod scsi;

/// Operator note for callers.
pub const NOTE: &str = "Purge is a device erase: it destroys the data on the target namespace or drive. \
The caller must take the hardware test gate (an explicit yes for each test run) and record before and after \
evidence. This module never decides a target: the caller supplies the device serial and model, the allowlist \
and the gates, and this module only checks them. \
A Sanitize success only means it started: callers poll Sanitize Status (log 81h) and never replay the command. \
On NVMe, AUSE is 0 deliberately: a failed sanitize leaves the controller in restricted mode. The authorized \
SCSI plan never sets AUSE, and EXIT FAILURE MODE is not an authorizable purge.";

const OPC_FORMAT_NVM: u8 = 0x80;
const OPC_SANITIZE: u8 = 0x84;

const SANACT_OVERWRITE: u32 = 3;
const SANACT_BLOCK: u32 = 2;
const SANACT_CRYPTO: u32 = 4;

const SES_USER_DATA: u32 = 1;
const SES_CRYPTO: u32 = 2;

const SANICAP_CRYPTO: u32 = 1 << 0;
const SANICAP_BLOCK: u32 = 1 << 1;
const SANICAP_OVERWRITE: u32 = 1 << 2;
const OACS_FORMAT: u16 = 1 << 1;
const FNA_ALL_NS: u8 = 1 << 0;
const FNA_SES_ALL_NS: u8 = 1 << 1;
const FNA_CRYPTO: u8 = 1 << 2;

const CONTROLLER_WIDE: &str = "controller-wide: the format would erase every namespace";

/// Which purge to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeMethod {
    SanitizeBlock,
    SanitizeCrypto,
    SanitizeOverwrite { passes: u8, pattern: u32 },
    FormatUserDataErase { lbaf: u8 },
    FormatCryptoErase { lbaf: u8 },
}

/// A fully encoded admin command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminCmd {
    pub opcode: u8,
    pub nsid: u32,
    pub cdw10: u32,
    pub cdw11: u32,
}

/// Controller capabilities used to decide whether a method is supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub sanicap: u32,
    /// FNA from Identify Controller. Bit 0: format applies to all namespaces.
    /// Bit 1: secure erase settings apply to all namespaces. Bit 2: crypto erase.
    pub fna: u8,
    pub oacs: u16,
    /// NN from Identify Controller: the number of namespaces.
    pub nn: u32,
}

/// The format the target namespace is in right now (from Identify Namespace).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentFormat {
    pub flbas_index: u8,
    /// Metadata size in bytes for the active format.
    pub ms: u16,
    pub pi_enabled: bool,
}

/// Caller-evaluated safety gates. Every field must be true.
/// The environment opt-in (`MAPIO_PURGE_ENABLE=1`) is read inside [`authorize`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gates {
    pub not_system_disk: bool,
    pub no_mounted_volumes: bool,
}

/// Proof that the caller holds the target device open exclusively.
///
/// Only [`exclusive_hold_token_for_caller_holding_the_device`] builds this type.
/// [`execute`] takes it by reference so the hold must outlive the send.
#[derive(Debug)]
#[cfg(test)]
pub struct ExclusiveHold {
    _private: (),
}

/// Build the exclusive-hold proof.
///
/// Only code that holds the exclusive open or lock on the target device may call
/// this. The module cannot verify the hold; the token is the caller's claim, and
/// holding it while the device is not exclusively open is a caller bug.
#[cfg(test)]
pub fn exclusive_hold_token_for_caller_holding_the_device() -> ExclusiveHold {
    ExclusiveHold { _private: () }
}

/// The word the user must type to confirm a purge target. Case-sensitive, no trimming.
pub const CONFIRM_WORD: &str = "ERASE";

/// The one confirmation every whole-drive write asks for (purge, raw benchmark writes, drive profile fill, sector-size
/// change): the text must be exactly [`CONFIRM_WORD`]. Case-sensitive, no trimming. The drive's identity is checked by
/// each caller's own serial and model gates, not by this word.
pub fn erase_confirmed(token: &str) -> bool {
    token == CONFIRM_WORD
}

/// Proof that [`authorize`] accepted a device, its confirmation word, a method and an NSID.
///
/// Only [`authorize`] builds this type. The fields are private, so no other
/// code in the crate can construct one. It is consumed by [`execute`].
#[derive(Debug)]
pub struct PurgeAuthorization {
    #[allow(dead_code)] // read only by execute, which no live path calls yet
    serial: String,
    method: PurgeMethod,
    nsid: u32,
}

/// Transport supplied by the caller. Tests use a fake.
#[cfg(test)]
pub trait AdminSender {
    /// Identify on the same handle the command is sent on. Before sending, refuse
    /// (send nothing) unless that handle's normalized serial equals `expect_serial`
    /// (the normalized authorized serial). Returns the completion dword and the
    /// serial seen on that handle.
    fn send_admin(&mut self, cmd: &AdminCmd, expect_serial: &str) -> Result<(u32, String), String>;
}

/// The one serial rule (`serial_guard::normalize_serial`).
fn normalize_serial(s: &str) -> String {
    crate::probe::serial_guard::normalize_serial(s)
}

fn sanitize_nsid(nsid: u32) -> Result<(), String> {
    if nsid != 0 {
        Err(format!("Sanitize must use NSID 0, got {nsid:#x}"))
    } else {
        Ok(())
    }
}

fn format_cmd(nsid: u32, lbaf: u8, ses: u32) -> Result<AdminCmd, String> {
    if nsid == 0 || nsid == 0xFFFF_FFFF {
        return Err(format!(
            "command 80h (secure erase) must target one namespace; NSID {nsid:#x} is not allowed"
        ));
    }
    if lbaf > 63 {
        return Err(format!("LBAF must be 0..=63, got {lbaf}"));
    }
    let lbaf = u32::from(lbaf);
    let lbaf_low = lbaf & 0xF; // CDW10 bits 3:0
    let lbafu = (lbaf >> 4) & 0x3; // CDW10 bits 13:12
    let cdw10 = lbaf_low | (ses << 9) | (lbafu << 12);
    Ok(AdminCmd {
        opcode: OPC_FORMAT_NVM,
        nsid,
        cdw10,
        cdw11: 0,
    })
}

/// Encode a method into an admin command. Private: only `authorize` and `execute` use it.
fn build(method: PurgeMethod, nsid: u32) -> Result<AdminCmd, String> {
    match method {
        PurgeMethod::SanitizeBlock => {
            sanitize_nsid(nsid)?;
            Ok(AdminCmd {
                opcode: OPC_SANITIZE,
                nsid: 0,
                cdw10: SANACT_BLOCK, // AUSE and NDAS stay 0
                cdw11: 0,
            })
        }
        PurgeMethod::SanitizeCrypto => {
            sanitize_nsid(nsid)?;
            Ok(AdminCmd {
                opcode: OPC_SANITIZE,
                nsid: 0,
                cdw10: SANACT_CRYPTO,
                cdw11: 0,
            })
        }
        PurgeMethod::SanitizeOverwrite { passes, pattern } => {
            sanitize_nsid(nsid)?;
            if !(1..=16).contains(&passes) {
                return Err(format!("overwrite passes must be 1..=16, got {passes}"));
            }
            // OWPASS 0 means 16 passes.
            let owpass = if passes == 16 { 0 } else { u32::from(passes) };
            Ok(AdminCmd {
                opcode: OPC_SANITIZE,
                nsid: 0,
                cdw10: SANACT_OVERWRITE | (owpass << 4),
                cdw11: pattern,
            })
        }
        PurgeMethod::FormatUserDataErase { lbaf } => format_cmd(nsid, lbaf, SES_USER_DATA),
        PurgeMethod::FormatCryptoErase { lbaf } => format_cmd(nsid, lbaf, SES_CRYPTO),
    }
}

fn require_sanicap(caps: &Capabilities, bit: u32, name: &str) -> Result<(), String> {
    if caps.sanicap & bit != 0 {
        Ok(())
    } else {
        Err(format!("controller does not support Sanitize {name} (SANICAP)"))
    }
}

fn require_format(caps: &Capabilities) -> Result<(), String> {
    if caps.oacs & OACS_FORMAT != 0 {
        Ok(())
    } else {
        Err("controller does not support command 80h (secure erase) (OACS bit 1)".to_string())
    }
}

/// Check the method against controller capabilities. Private.
fn supported(method: PurgeMethod, caps: &Capabilities) -> Result<(), String> {
    match method {
        PurgeMethod::SanitizeCrypto => require_sanicap(caps, SANICAP_CRYPTO, "Crypto Erase"),
        PurgeMethod::SanitizeBlock => require_sanicap(caps, SANICAP_BLOCK, "Block Erase"),
        PurgeMethod::SanitizeOverwrite { .. } => {
            require_sanicap(caps, SANICAP_OVERWRITE, "Overwrite")
        }
        PurgeMethod::FormatUserDataErase { .. } => require_format(caps),
        PurgeMethod::FormatCryptoErase { .. } => {
            require_format(caps)?;
            if caps.fna & FNA_CRYPTO == 0 {
                Err("controller does not support cryptographic erase in command 80h (secure erase) (FNA bit 2)"
                    .to_string())
            } else {
                Ok(())
            }
        }
    }
}

/// Refuse methods that would erase every namespace on a multi-namespace controller.
/// Sanitize is always controller-wide. A Format is controller-wide when FNA bit 0 is
/// set, or when FNA bit 1 is set (both Format methods carry a non-zero SES, so the
/// spec's "SES != 0" condition always holds for them). Private.
fn scope(method: PurgeMethod, caps: &Capabilities) -> Result<(), String> {
    if caps.nn <= 1 {
        return Ok(());
    }
    match method {
        PurgeMethod::SanitizeBlock
        | PurgeMethod::SanitizeCrypto
        | PurgeMethod::SanitizeOverwrite { .. } => Err(format!("refused: {CONTROLLER_WIDE}")),
        PurgeMethod::FormatUserDataErase { .. } | PurgeMethod::FormatCryptoErase { .. } => {
            if caps.fna & FNA_ALL_NS != 0 || caps.fna & FNA_SES_ALL_NS != 0 {
                Err(format!("refused: {CONTROLLER_WIDE}"))
            } else {
                Ok(())
            }
        }
    }
}

/// Refuse a Format that would change the LBA format or protection. Private.
fn format_keeps_current(method: PurgeMethod, current: &CurrentFormat) -> Result<(), String> {
    let lbaf = match method {
        PurgeMethod::FormatUserDataErase { lbaf } | PurgeMethod::FormatCryptoErase { lbaf } => lbaf,
        _ => return Ok(()),
    };
    if lbaf == current.flbas_index && current.ms == 0 && !current.pi_enabled {
        Ok(())
    } else {
        Err(format!(
            "refused: Format would change the LBA format or protection \
             (target LBAF {lbaf}; current LBAF {}, metadata {} bytes, PI {})",
            current.flbas_index,
            current.ms,
            if current.pi_enabled { "on" } else { "off" }
        ))
    }
}

/// The only way to obtain a [`PurgeAuthorization`].
///
/// Reads `MAPIO_PURGE_ENABLE` and refuses unless it is exactly `1`, every gate is
/// true, the normalized device serial is non-empty, the confirmation is exactly
/// [`CONFIRM_WORD`] (`ERASE`, case-sensitive), the normalized device serial is in the allowlist with a model that matches
/// the device model (trimmed, ASCII case-insensitive), the method is supported by
/// `caps`, the method is allowed for the controller's namespace scope, a Format keeps
/// the current LBA format and protection, and the method encodes for `nsid`.
/// The allowlist is supplied by the caller as `(serial, model)` pairs; there is no default.
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub fn authorize(
    device_serial: &str,
    device_model: &str,
    confirm_token: &str,
    allowlist: &[(&str, &str)],
    caps: &Capabilities,
    current: &CurrentFormat,
    method: PurgeMethod,
    nsid: u32,
    gates: &Gates,
) -> Result<PurgeAuthorization, String> {
    let env_enabled = std::env::var("MAPIO_PURGE_ENABLE").as_deref() == Ok("1");
    authorize_inner(
        env_enabled,
        device_serial,
        device_model,
        confirm_token,
        allowlist,
        caps,
        current,
        method,
        nsid,
        gates,
    )
}

/// The checks behind [`authorize`], with the environment opt-in passed in so tests
/// do not depend on the process environment. Private.
/// The gate prefix shared by every purge path (NVMe and SCSI): the environment opt-in, the system-disk and mounted-
/// volume gates, a non-empty serial, the ERASE confirmation, a non-empty model, and the allowlist match on serial and
/// model. Returns the normalized serial. Private.
fn identity_gates(
    env_enabled: bool,
    device_serial: &str,
    device_model: &str,
    confirm_token: &str,
    allowlist: &[(&str, &str)],
    gates: &Gates,
) -> Result<String, String> {
    if !env_enabled {
        return Err("refused: MAPIO_PURGE_ENABLE is not set to 1".to_string());
    }
    if !gates.not_system_disk {
        return Err("refused: target is the system disk".to_string());
    }
    if !gates.no_mounted_volumes {
        return Err("refused: target has mounted volumes".to_string());
    }
    let device = normalize_serial(device_serial);
    if device.is_empty() {
        return Err("refused: device serial is empty".to_string());
    }
    // The confirmation is the word ERASE typed by the user. It does not name the drive: the drive is
    // identified by the serial and model checks here, the allowlist and the caller's identity gate.
    if confirm_token != CONFIRM_WORD {
        return Err(format!("refused: type {CONFIRM_WORD} exactly to confirm the purge"));
    }
    let model = device_model.trim();
    if model.is_empty() {
        return Err("refused: device model is empty".to_string());
    }
    if !allowlist.iter().any(|(s, _)| normalize_serial(s) == device) {
        return Err("refused: device serial is not in the allowlist".to_string());
    }
    if !allowlist
        .iter()
        .any(|(s, m)| normalize_serial(s) == device && m.trim().eq_ignore_ascii_case(model))
    {
        return Err("refused: device model does not match the allowlisted model for this serial"
            .to_string());
    }
    Ok(device)
}

#[allow(clippy::too_many_arguments)]
fn authorize_inner(
    env_enabled: bool,
    device_serial: &str,
    device_model: &str,
    confirm_token: &str,
    allowlist: &[(&str, &str)],
    caps: &Capabilities,
    current: &CurrentFormat,
    method: PurgeMethod,
    nsid: u32,
    gates: &Gates,
) -> Result<PurgeAuthorization, String> {
    let device = identity_gates(env_enabled, device_serial, device_model, confirm_token, allowlist, gates)?;
    supported(method, caps)?;
    scope(method, caps)?;
    format_keeps_current(method, current)?;
    build(method, nsid)?;
    Ok(PurgeAuthorization {
        serial: device,
        method,
        nsid,
    })
}

/// A SCSI SANITIZE the purge model can authorize. EXIT FAILURE MODE is recovery, not erase, so it has no variant.
/// TEST and INVERT are not offered: the OVERWRITE pattern is the caller's bytes.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScsiSanitizeMethod {
    Block,
    Crypto,
    Overwrite { count: u8, pattern: Vec<u8> },
}

impl ScsiSanitizeMethod {
    /// The SANITIZE action (and so the service action the RSOC answer must be for).
    #[cfg_attr(not(test), allow(dead_code))]
    fn action(&self) -> scsi::Action {
        match self {
            ScsiSanitizeMethod::Block => scsi::Action::BlockErase,
            ScsiSanitizeMethod::Crypto => scsi::Action::CryptoErase,
            ScsiSanitizeMethod::Overwrite { .. } => scsi::Action::Overwrite,
        }
    }
}

/// The identity a SCSI purge is authorized against. Its only constructor is [`ScsiIdentity::from_query`], which runs
/// the serial guard decision and takes the bus type and model from the same device descriptor. Fields are private.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScsiIdentity {
    serial: String,
    model: String,
    bus_type: u32,
}

#[cfg_attr(not(test), allow(dead_code))]
impl ScsiIdentity {
    /// Build the identity for disk `disk_number` from the StorageDeviceProperty answer (`descriptor`, of which `got`
    /// bytes were returned by the IOCTL) and the serial the Identify read returned on the same handle
    /// (`identify_serial`).
    ///
    /// Refuses unless all of these hold: the descriptor parses within its Size; its serial equals the Identify serial
    /// after normalization; its bus type is the bus the disk list gives for `disk_number`; and the serial guard
    /// decision passes (a duplicate serial or unique id, a pool member, a clustered disk, a page-file disk, a system
    /// disk, or a generic serial).
    pub fn from_query(
        descriptor: &[u8],
        got: usize,
        disk_number: u32,
        identify_serial: &str,
        all: &[crate::probe::serial_guard::DiskId],
        is_system: bool,
    ) -> Result<Self, String> {
        let d = scsi::parse_device_descriptor(descriptor, got)?;
        let identify = normalize_serial(identify_serial);
        if identify.is_empty() || normalize_serial(&d.serial) != identify {
            return Err(format!(
                "refused: the device descriptor serial {:?} does not match the Identify serial {:?}; the two answers may come from different devices",
                d.serial, identify_serial
            ));
        }
        let listed = all
            .iter()
            .find(|x| x.disk_number == disk_number)
            .ok_or_else(|| format!("refused: disk {disk_number} is not in the disk list"))?;
        let descriptor_bus = scsi::bus_type_name(d.bus_type);
        if listed.bus != descriptor_bus {
            return Err(format!(
                "refused: the device descriptor bus is {descriptor_bus} but the disk list says {} for disk {disk_number}",
                listed.bus
            ));
        }
        crate::probe::serial_guard::purge_target_decision(disk_number, identify_serial, all, is_system)?;
        Ok(ScsiIdentity {
            serial: identify,
            model: d.product_id,
            bus_type: d.bus_type,
        })
    }
}

/// The CDB and parameter list of an authorized SCSI SANITIZE, bound to the serial, bus type and method it was
/// authorized for. Fields are private and only [`authorize_scsi`] builds one. Nothing in this crate sends it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScsiSanitizePlan {
    cdb: [u8; 10],
    param_list: Vec<u8>,
    serial: String,
    bus_type: u32,
    method: ScsiSanitizeMethod,
}

#[cfg_attr(not(test), allow(dead_code))]
impl ScsiSanitizePlan {
    pub fn cdb(&self) -> &[u8; 10] {
        &self.cdb
    }

    pub fn param_list(&self) -> &[u8] {
        &self.param_list
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    pub fn bus_type(&self) -> u32 {
        self.bus_type
    }

    pub fn method(&self) -> &ScsiSanitizeMethod {
        &self.method
    }
}

/// The transport a SCSI send would use. Test-only: no production sender exists in this crate.
#[cfg(test)]
pub trait ScsiSender {
    /// Send one SANITIZE. The sender may check `expect_serial` and `expect_bus` against the device it holds.
    fn send_sanitize(&mut self, cdb: &[u8; 10], param_list: &[u8], expect_serial: &str, expect_bus: u32) -> Result<(), String>;
}

/// Consume a plan and send it, after re-checking that `identity_now` (a fresh identity read) still matches the serial
/// and bus type the plan was authorized for. Refuses before sending on any difference. Test-only.
#[cfg(test)]
pub fn execute_scsi(plan: ScsiSanitizePlan, identity_now: &ScsiIdentity, sender: &mut dyn ScsiSender) -> Result<(), String> {
    if identity_now.serial != plan.serial || identity_now.bus_type != plan.bus_type {
        return Err("refused: device identity changed since authorization; nothing sent".to_string());
    }
    sender.send_sanitize(&plan.cdb, &plan.param_list, &plan.serial, plan.bus_type)
}

/// The SCSI support check on a decoded RSOC answer, for the action it must answer for. The answer must be for the
/// SANITIZE opcode and the action's service action. Then only SUPPORT 3 (standard) with MLU 1 (this logical unit
/// only), a 10-byte CDB, the SANITIZE opcode echoed and IMMED shown as used passes. Private.
#[cfg_attr(not(test), allow(dead_code))]
fn scsi_support(one: &scsi::OneCommand, action: scsi::Action) -> Result<(), String> {
    let want_sa = u16::from(action.service_action());
    if one.requested_opcode() != scsi::OPCODE_SANITIZE || one.requested_sa() != want_sa {
        return Err(format!(
            "refused: the RSOC answer is for opcode {:#x} service action {:#x}; this action needs opcode {:#x} service action {:#x}",
            one.requested_opcode(),
            one.requested_sa(),
            scsi::OPCODE_SANITIZE,
            want_sa
        ));
    }
    match one.support() {
        scsi::Support::Standard => {}
        scsi::Support::NotCurrentlyAvailable => {
            return Err("refused: RSOC SUPPORT 0, the action is not currently available".to_string());
        }
        scsi::Support::NotSupported => {
            return Err("refused: RSOC SUPPORT 1, the device does not support this action".to_string());
        }
        scsi::Support::Vendor => {
            return Err("refused: RSOC SUPPORT 5, the action is vendor-specific; only standard support is used".to_string());
        }
        scsi::Support::Reserved(v) => {
            return Err(format!("refused: RSOC SUPPORT {v} is unknown to this decoder"));
        }
    }
    match one.mlu() {
        1 => {}
        0 => return Err("refused: RSOC MLU 0 is not reported, so the scope is unknown".to_string()),
        other => {
            return Err(format!(
                "refused: RSOC MLU {other} means the action can affect other logical units; only MLU 1 is accepted"
            ));
        }
    }
    if one.cdb_size() != 10 {
        return Err(format!("refused: RSOC CDB size is {}; SANITIZE is 10 bytes", one.cdb_size()));
    }
    let opcode = one.usage().first().copied().unwrap_or(0);
    if opcode != scsi::OPCODE_SANITIZE {
        return Err(format!(
            "refused: RSOC usage data echoes opcode {opcode:#x}, expected {:#x}",
            scsi::OPCODE_SANITIZE
        ));
    }
    let byte1 = one.usage().get(1).copied().unwrap_or(0);
    if byte1 & scsi::BYTE1_IMMED == 0 {
        return Err("refused: RSOC usage data does not show IMMED (byte 1 bit 7) as used".to_string());
    }
    Ok(())
}

/// Authorize a SCSI SANITIZE and return its plan. Nothing is sent.
///
/// Order: the shared identity gates, then the bus (direct-attached only), then the RSOC answer for the method's action.
/// The identity is the only input that names the drive, and [`ScsiIdentity`] can only be built through the serial
/// guard, so a caller cannot supply a bus type or skip that decision.
#[allow(dead_code)] // no production caller yet; tests use authorize_scsi_inner so they never read the environment
pub fn authorize_scsi(
    identity: &ScsiIdentity,
    confirm_token: &str,
    allowlist: &[(&str, &str)],
    one_command: &scsi::OneCommand,
    method: &ScsiSanitizeMethod,
    gates: &Gates,
) -> Result<ScsiSanitizePlan, String> {
    let env_enabled = std::env::var("MAPIO_PURGE_ENABLE").as_deref() == Ok("1");
    authorize_scsi_inner(env_enabled, identity, confirm_token, allowlist, one_command, method, gates)
}

/// The checks behind [`authorize_scsi`], with the environment opt-in passed in. Private.
#[cfg_attr(not(test), allow(dead_code))]
fn authorize_scsi_inner(
    env_enabled: bool,
    identity: &ScsiIdentity,
    confirm_token: &str,
    allowlist: &[(&str, &str)],
    one_command: &scsi::OneCommand,
    method: &ScsiSanitizeMethod,
    gates: &Gates,
) -> Result<ScsiSanitizePlan, String> {
    identity_gates(env_enabled, &identity.serial, &identity.model, confirm_token, allowlist, gates)?;
    if !scsi::DIRECT_ATTACHED_BUS_TYPES.contains(&identity.bus_type) {
        return Err(match identity.bus_type {
            scsi::BUS_TYPE_NVME | scsi::BUS_TYPE_NVMEOF => format!(
                "refused: bus type {} is NVMe; StorNVMe translates SCSI SANITIZE into NVMe Sanitize, so the NVMe path owns it",
                identity.bus_type
            ),
            other => format!(
                "refused: bus type {other} is not direct-attached; SCSI SANITIZE is authorized only on SCSI (1), ATA (3), SAS (10) and SATA (11)"
            ),
        });
    }
    let action = method.action();
    scsi_support(one_command, action)?;
    let list = match method {
        ScsiSanitizeMethod::Block | ScsiSanitizeMethod::Crypto => Vec::new(),
        ScsiSanitizeMethod::Overwrite { count, pattern } => scsi::overwrite_list(*count, 0, false, pattern)?,
    };
    // IMMED is always set, so the command returns once started; progress polling is not built yet. AUSE is never
    // set, matching the NVMe path.
    let cdb = scsi::sanitize_cdb(action, true, false, list.len())?;
    Ok(ScsiSanitizePlan {
        cdb,
        param_list: list,
        serial: identity.serial.clone(),
        bus_type: identity.bus_type,
        method: method.clone(),
    })
}

/// Consume an authorization and send one purge command.
///
/// Refuses if `mounted_now` is true, before anything is sent. The sender identifies
/// on the same handle it sends on and refuses before sending if the serial differs
/// from the authorized one. If the serial reported with the completion differs, this
/// returns `Err("device changed during send")`; in that case the command was already
/// sent and the outcome must be treated as unknown until re-checked.
#[cfg(test)]
pub fn execute(
    auth: PurgeAuthorization,
    sender: &mut dyn AdminSender,
    hold: &ExclusiveHold,
    mounted_now: bool,
) -> Result<u32, String> {
    // The token is the caller's proof of the exclusive hold; holding the reference
    // for the duration of this call is what ties the hold to the send.
    let _ = hold;
    if mounted_now {
        return Err("refused: target has mounted volumes now; nothing sent".to_string());
    }
    let cmd = build(auth.method, auth.nsid)?;
    let (completion, seen) = sender.send_admin(&cmd, &auth.serial)?;
    if normalize_serial(&seen) != auth.serial {
        return Err("device changed during send".to_string());
    }
    Ok(completion)
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct PurgePreflightInput {
    pub device_serial: String,
    pub device_model: String,
    /// The confirmation word the user typed (must be exactly `ERASE`).
    pub confirm_token: String,
    pub method: String,
    pub nsid: u32,
    pub lbaf: Option<u8>,
    pub passes: Option<u8>,
    pub pattern: Option<u32>,
    pub sanicap: u32,
    pub fna: u8,
    pub oacs: u16,
    pub nn: u32,
    pub flbas_index: u8,
    pub ms: u16,
    pub pi_enabled: bool,
    pub not_system_disk: bool,
    pub no_mounted_volumes: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PurgePreflightResult {
    pub authorized: bool,
    pub reason: String,
    pub opcode: Option<u8>,
    pub nsid: Option<u32>,
    pub cdw10: Option<u32>,
    pub cdw11: Option<u32>,
    pub note: &'static str,
}

fn parse_method(req: &PurgePreflightInput) -> Result<PurgeMethod, String> {
    match req.method.as_str() {
        "sanitize_block" => Ok(PurgeMethod::SanitizeBlock),
        "sanitize_crypto" => Ok(PurgeMethod::SanitizeCrypto),
        "sanitize_overwrite" => Ok(PurgeMethod::SanitizeOverwrite {
            passes: req.passes.unwrap_or(1),
            pattern: req.pattern.unwrap_or(0),
        }),
        "format_user_data" => Ok(PurgeMethod::FormatUserDataErase {
            lbaf: req.lbaf.unwrap_or(req.flbas_index),
        }),
        "format_crypto" => Ok(PurgeMethod::FormatCryptoErase {
            lbaf: req.lbaf.unwrap_or(req.flbas_index),
        }),
        other => Err(format!("Unknown purge method: {other}")),
    }
}

/// Read-only preflight check: evaluates [`authorize`] against `MAPIO_PURGE_ENABLE=1`,
/// `MAPIO_PURGE_ALLOWLIST` (`SERIAL|MODEL;...`), safety gates, the ERASE confirmation, and controller
/// capabilities, and returns the encoded admin command without sending anything.
pub fn preflight_check(req: &PurgePreflightInput) -> PurgePreflightResult {
    let method = match parse_method(req) {
        Ok(m) => m,
        Err(reason) => {
            return PurgePreflightResult {
                authorized: false,
                reason,
                opcode: None,
                nsid: None,
                cdw10: None,
                cdw11: None,
                note: NOTE,
            };
        }
    };
    let raw_allow = std::env::var("MAPIO_PURGE_ALLOWLIST").unwrap_or_default();
    let owned_pairs: Vec<(String, String)> = raw_allow
        .split(';')
        .filter_map(|entry| {
            let (s, m) = entry.split_once('|')?;
            let s = s.trim();
            let m = m.trim();
            if s.is_empty() || m.is_empty() {
                None
            } else {
                Some((s.to_string(), m.to_string()))
            }
        })
        .collect();
    let allowlist: Vec<(&str, &str)> = owned_pairs
        .iter()
        .map(|(s, m)| (s.as_str(), m.as_str()))
        .collect();
    let caps = Capabilities {
        sanicap: req.sanicap,
        fna: req.fna,
        oacs: req.oacs,
        nn: req.nn,
    };
    let current = CurrentFormat {
        flbas_index: req.flbas_index,
        ms: req.ms,
        pi_enabled: req.pi_enabled,
    };
    let gates = Gates {
        not_system_disk: req.not_system_disk,
        no_mounted_volumes: req.no_mounted_volumes,
    };
    match authorize(
        &req.device_serial,
        &req.device_model,
        &req.confirm_token,
        &allowlist,
        &caps,
        &current,
        method,
        req.nsid,
        &gates,
    ) {
        Ok(auth) => match build(auth.method, auth.nsid) {
            Ok(cmd) => PurgePreflightResult {
                authorized: true,
                reason: "All purge gates passed (preflight dry-run only; no admin command sent).".to_string(),
                opcode: Some(cmd.opcode),
                nsid: Some(cmd.nsid),
                cdw10: Some(cmd.cdw10),
                cdw11: Some(cmd.cdw11),
                note: NOTE,
            },
            Err(reason) => PurgePreflightResult {
                authorized: false,
                reason,
                opcode: None,
                nsid: None,
                cdw10: None,
                cdw11: None,
                note: NOTE,
            },
        },
        Err(reason) => PurgePreflightResult {
            authorized: false,
            reason,
            opcode: None,
            nsid: None,
            cdw10: None,
            cdw11: None,
            note: NOTE,
        },
    }
}

/// NVMe submission entry (64 bytes, little-endian) for a command with no data: opcode at 0, NSID at 4, CDW10 at 40,
/// CDW11 at 44. This is the layout `IOCTL_STORAGE_PROTOCOL_COMMAND` carries after its header (see `purge::protocol_command_buffer`).
#[cfg(test)]
pub fn nvme_sqe(cmd: &AdminCmd) -> [u8; 64] {
    let mut e = [0u8; 64];
    e[0] = cmd.opcode;
    e[4..8].copy_from_slice(&cmd.nsid.to_le_bytes());
    e[40..44].copy_from_slice(&cmd.cdw10.to_le_bytes());
    e[44..48].copy_from_slice(&cmd.cdw11.to_le_bytes());
    e
}

/// `struct nvme_admin_cmd` (linux/nvme_ioctl.h) as the bytes `NVME_IOCTL_ADMIN_CMD` takes, host byte order, 72 bytes:
/// opcode 0, flags 1, rsvd1 2, nsid 4, cdw2 8, cdw3 12, metadata 16, addr 24, metadata_len 32, data_len 36,
/// cdw10 40, cdw11 44, cdw12..cdw15 48..64, timeout_ms 64, result 68. No data buffer: data_len and addr stay 0.
#[cfg(test)]
pub fn linux_admin_cmd_image(cmd: &AdminCmd, timeout_ms: u32) -> [u8; 72] {
    let mut b = [0u8; 72];
    b[0] = cmd.opcode;
    b[4..8].copy_from_slice(&cmd.nsid.to_ne_bytes());
    b[40..44].copy_from_slice(&cmd.cdw10.to_ne_bytes());
    b[44..48].copy_from_slice(&cmd.cdw11.to_ne_bytes());
    b[64..68].copy_from_slice(&timeout_ms.to_ne_bytes());
    b
}

/// Linux `EBUSY` (errno 16 on Linux and the Windows CRT): the kernel refused an exclusive open because the disk or a
/// partition is mounted, held by a dm, md or LVM device, or in use as swap. Returns the refusal naming the path, or
/// None for any other error (those keep their own message).
#[cfg(any(test, target_os = "linux"))]
pub fn open_busy_refusal(errno: Option<i32>, path: &str) -> Option<String> {
    const EBUSY: i32 = 16;
    (errno == Some(EBUSY)).then(|| {
        format!("Refused: {path} is in use (EBUSY on an exclusive open): it is mounted, held by a dm, md or LVM device, or swap. Nothing was sent or written.")
    })
}

/// `STORAGE_BUS_TYPE` value of `BusTypeSpaces` (winioctl.h: enum position 16 after BusTypeUnknown = 0). A disk on this bus
/// is a Storage Spaces pool member and is refused as a raw target.
#[cfg(test)]
pub const BUS_TYPE_SPACES: u32 = 16;

#[cfg(test)]
pub fn is_storage_spaces_bus(bus_type: u32) -> bool {
    bus_type == BUS_TYPE_SPACES
}

#[cfg(test)]
mod gate_builder_tests {
    use super::*;

    fn sanitize_block() -> AdminCmd {
        AdminCmd { opcode: OPC_SANITIZE, nsid: 0, cdw10: SANACT_BLOCK, cdw11: 0 }
    }

    #[test]
    fn the_sanitize_sqe_is_the_live_bytes_and_the_format_sqe_is_pinned() {
        // The live Windows Sanitize block (purge::sanitize_sqe) must equal the typed builder's output byte for byte.
        assert_eq!(nvme_sqe(&sanitize_block()), crate::purge::sanitize_sqe(crate::purge::SanitizeAction::Block));
        let fmt = AdminCmd { opcode: OPC_FORMAT_NVM, nsid: 1, cdw10: SES_USER_DATA << 9 | 1, cdw11: 0 };
        let e = nvme_sqe(&fmt);
        assert_eq!(e[0], 0x80);
        assert_eq!(u32::from_le_bytes(e[4..8].try_into().unwrap()), 1, "NSID");
        assert_eq!(u32::from_le_bytes(e[40..44].try_into().unwrap()), 0x201, "CDW10 = SES 1 at bits 11:9 with LBAF 1");
        assert!(e[8..40].iter().all(|b| *b == 0) && e[48..].iter().all(|b| *b == 0), "nothing outside opcode, NSID and CDW10/11 is set");
    }

    #[test]
    fn the_linux_admin_image_is_72_bytes_with_the_uapi_offsets() {
        let img = linux_admin_cmd_image(&sanitize_block(), 60_000);
        assert_eq!(img.len(), 72, "sizeof(struct nvme_admin_cmd)");
        assert_eq!(img[0], 0x84);
        assert_eq!(u32::from_ne_bytes(img[40..44].try_into().unwrap()), SANACT_BLOCK, "cdw10 at 40");
        assert_eq!(u32::from_ne_bytes(img[64..68].try_into().unwrap()), 60_000, "timeout_ms at 64");
        assert_eq!(&img[24..40], &[0u8; 16], "addr, metadata_len and data_len stay 0 for a no-data command");
        // _IOWR('N', 0x41, struct nvme_admin_cmd) with size 72: the number linux_smart.rs already asserts.
        assert_eq!((3u64 << 30) | (72u64 << 16) | ((b'N' as u64) << 8) | 0x41, 0xC048_4E41);
    }

    #[test]
    fn the_windows_protocol_buffer_matches_the_sdk_header_offsets() {
        // winioctl.h STORAGE_PROTOCOL_COMMAND: Version 0, Length 4, ProtocolType 8, Flags 12, CommandLength 24,
        // ErrorInfoLength 28, TimeOutValue 40, ErrorInfoOffset 44, CommandSpecific 56, Command 80 (size 84).
        let b = crate::purge::protocol_command_buffer(&crate::purge::sanitize_sqe(crate::purge::SanitizeAction::Block), 60);
        let u = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        assert_eq!((u(0), u(4), u(8), u(12)), (1, 84, 3, 0x8000_0000), "Version, Length = 84, ProtocolTypeNvme = 3, ADAPTER_REQUEST");
        assert_eq!((u(24), u(28), u(40), u(44)), (64, 64, 60, 144), "CommandLength 64, ErrorInfoLength 64, timeout, ErrorInfoOffset 144 (8-byte aligned)");
        assert_eq!(u(56), 1, "STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND");
        assert_eq!(&b[80..144], &crate::purge::sanitize_sqe(crate::purge::SanitizeAction::Block)[..], "the 64-byte submission entry sits at Command = 80");
    }

    #[cfg(windows)]
    #[test]
    fn the_protocol_command_header_size_and_offsets_come_from_the_windows_crate() {
        use windows::Win32::System::Ioctl::STORAGE_PROTOCOL_COMMAND as P;
        assert_eq!(std::mem::size_of::<P>(), 84, "sizeof(STORAGE_PROTOCOL_COMMAND)");
        assert_eq!(std::mem::offset_of!(P, Command), 80);
        assert_eq!(std::mem::offset_of!(P, CommandSpecific), 56);
        assert_eq!(std::mem::offset_of!(P, ErrorInfoOffset), 44);
        assert_eq!(std::mem::offset_of!(P, TimeOutValue), 40);
    }

    #[test]
    fn only_ebusy_is_the_in_use_refusal_and_it_names_the_path() {
        let m = open_busy_refusal(Some(16), "/dev/nvme1n1").expect("EBUSY");
        assert!(m.contains("/dev/nvme1n1") && m.contains("in use") && m.contains("Nothing was sent"));
        assert!(open_busy_refusal(Some(2), "/dev/nvme1n1").is_none(), "ENOENT keeps its own message");
        assert!(open_busy_refusal(None, "/dev/nvme1n1").is_none());
    }

    #[test]
    fn a_storage_spaces_bus_is_a_pool_member_and_nvme_is_not() {
        assert!(is_storage_spaces_bus(16), "BusTypeSpaces");
        assert!(!is_storage_spaces_bus(17), "BusTypeNvme");
        assert!(!is_storage_spaces_bus(14), "BusTypeVirtual");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALLOW: &[(&str, &str)] = &[("s4x1nx01.", "MODEL X")];

    struct FakeSender {
        serial: String,
        reply: Result<u32, String>,
        reported: Option<String>,
        sent: Vec<AdminCmd>,
    }

    impl FakeSender {
        fn new(serial: &str, reply: Result<u32, String>) -> Self {
            FakeSender {
                serial: serial.to_string(),
                reply,
                reported: None,
                sent: Vec::new(),
            }
        }
    }

    impl AdminSender for FakeSender {
        fn send_admin(
            &mut self,
            cmd: &AdminCmd,
            expect_serial: &str,
        ) -> Result<(u32, String), String> {
            if normalize_serial(&self.serial) != normalize_serial(expect_serial) {
                return Err("refused: serial mismatch before send; nothing sent".to_string());
            }
            self.sent.push(*cmd);
            let seen = self.reported.clone().unwrap_or_else(|| self.serial.clone());
            self.reply.clone().map(|dw| (dw, seen))
        }
    }

    fn all_gates() -> Gates {
        Gates {
            not_system_disk: true,
            no_mounted_volumes: true,
        }
    }

    fn all_caps() -> Capabilities {
        Capabilities {
            sanicap: 0b111,
            fna: 0b100,
            oacs: 0b10,
            nn: 1,
        }
    }

    fn multi_ns_caps(fna: u8) -> Capabilities {
        Capabilities {
            sanicap: 0b111,
            fna,
            oacs: 0b10,
            nn: 2,
        }
    }

    fn cur() -> CurrentFormat {
        CurrentFormat {
            flbas_index: 0,
            ms: 0,
            pi_enabled: false,
        }
    }

    fn expect_err<T>(r: Result<T, String>) -> String {
        match r {
            Ok(_) => panic!("expected a refusal"),
            Err(e) => e,
        }
    }

    /// Authorize the standard device (serial S4X1-NX01, model "Model X").
    fn try_auth(
        caps: &Capabilities,
        current: &CurrentFormat,
        method: PurgeMethod,
        nsid: u32,
        gates: &Gates,
    ) -> Result<PurgeAuthorization, String> {
        authorize_inner(
            true,
            "S4X1-NX01",
            "Model X",
            "ERASE",
            ALLOW,
            caps,
            current,
            method,
            nsid,
            gates,
        )
    }

    fn auth_for(method: PurgeMethod, nsid: u32) -> PurgeAuthorization {
        try_auth(&all_caps(), &cur(), method, nsid, &all_gates()).expect("authorize should accept this input")
    }

    #[test]
    fn encodes_sanitize_block() {
        let c = build(PurgeMethod::SanitizeBlock, 0).unwrap();
        assert_eq!(c, AdminCmd { opcode: 0x84, nsid: 0, cdw10: 0x2, cdw11: 0 });
    }

    #[test]
    fn encodes_sanitize_crypto() {
        let c = build(PurgeMethod::SanitizeCrypto, 0).unwrap();
        assert_eq!(c, AdminCmd { opcode: 0x84, nsid: 0, cdw10: 0x4, cdw11: 0 });
    }

    #[test]
    fn encodes_overwrite_with_pattern() {
        let c = build(PurgeMethod::SanitizeOverwrite { passes: 3, pattern: 0xDEAD_BEEF }, 0).unwrap();
        // SANACT 3 | OWPASS 3 << 4
        assert_eq!(c, AdminCmd { opcode: 0x84, nsid: 0, cdw10: 0x33, cdw11: 0xDEAD_BEEF });
    }

    #[test]
    fn overwrite_one_pass_encoding() {
        let c = build(PurgeMethod::SanitizeOverwrite { passes: 1, pattern: 0 }, 0).unwrap();
        assert_eq!(c.cdw10, 0x13);
    }

    #[test]
    fn overwrite_sixteen_passes_encodes_as_zero() {
        let c = build(PurgeMethod::SanitizeOverwrite { passes: 16, pattern: 0x55 }, 0).unwrap();
        assert_eq!(c, AdminCmd { opcode: 0x84, nsid: 0, cdw10: 0x3, cdw11: 0x55 });
    }

    #[test]
    fn overwrite_bad_passes_refused() {
        assert!(build(PurgeMethod::SanitizeOverwrite { passes: 0, pattern: 0 }, 0).is_err());
        assert!(build(PurgeMethod::SanitizeOverwrite { passes: 17, pattern: 0 }, 0).is_err());
    }

    #[test]
    fn sanitize_requires_nsid_zero() {
        assert!(build(PurgeMethod::SanitizeBlock, 1).is_err());
        assert!(build(PurgeMethod::SanitizeCrypto, 1).is_err());
        assert!(build(PurgeMethod::SanitizeOverwrite { passes: 1, pattern: 0 }, 1).is_err());
    }

    #[test]
    fn encodes_format_user_data_erase() {
        let c = build(PurgeMethod::FormatUserDataErase { lbaf: 5 }, 1).unwrap();
        // LBAF 5 | SES 1 << 9
        assert_eq!(c, AdminCmd { opcode: 0x80, nsid: 1, cdw10: 0x205, cdw11: 0 });
    }

    #[test]
    fn encodes_format_crypto_erase_with_lbafu_split() {
        let c = build(PurgeMethod::FormatCryptoErase { lbaf: 17 }, 1).unwrap();
        // lbaf 17 = 0b01_0001: low nibble 1, LBAFU 1 (bits 13:12 = 0x1000), SES 2 << 9 = 0x400
        assert_eq!(c, AdminCmd { opcode: 0x80, nsid: 1, cdw10: 0x1401, cdw11: 0 });
    }

    #[test]
    fn format_lbaf_63_max_and_64_refused() {
        let c = build(PurgeMethod::FormatUserDataErase { lbaf: 63 }, 1).unwrap();
        assert_eq!(c.cdw10, 0x3000 | 0xF | (1 << 9));
        assert!(build(PurgeMethod::FormatUserDataErase { lbaf: 64 }, 1).is_err());
        assert!(build(PurgeMethod::FormatCryptoErase { lbaf: 64 }, 1).is_err());
    }

    #[test]
    fn format_refuses_nsid_zero_and_all_ones() {
        assert!(build(PurgeMethod::FormatUserDataErase { lbaf: 0 }, 0).is_err());
        assert!(build(PurgeMethod::FormatCryptoErase { lbaf: 0 }, 0).is_err());
        assert!(build(PurgeMethod::FormatUserDataErase { lbaf: 0 }, 0xFFFF_FFFF).is_err());
        assert!(build(PurgeMethod::FormatCryptoErase { lbaf: 0 }, 0xFFFF_FFFF).is_err());
    }

    #[test]
    fn format_refused_when_nsid_is_all_ones_through_authorize() {
        let r = try_auth(
            &all_caps(),
            &cur(),
            PurgeMethod::FormatUserDataErase { lbaf: 0 },
            0xFFFF_FFFF,
            &all_gates(),
        );
        assert!(expect_err(r).contains("NSID"));
    }

    #[test]
    fn supported_checks_each_capability() {
        let no_block = Capabilities { sanicap: 0b101, fna: 0, oacs: 0, nn: 1 };
        assert!(supported(PurgeMethod::SanitizeBlock, &no_block).is_err());
        assert!(supported(PurgeMethod::SanitizeCrypto, &no_block).is_ok());
        assert!(supported(PurgeMethod::SanitizeOverwrite { passes: 1, pattern: 0 }, &no_block).is_ok());

        let no_format = Capabilities { sanicap: 0b111, fna: 0b100, oacs: 0, nn: 1 };
        assert!(supported(PurgeMethod::FormatUserDataErase { lbaf: 0 }, &no_format).is_err());

        let no_fna_crypto = Capabilities { sanicap: 0b111, fna: 0b011, oacs: 0b10, nn: 1 };
        assert!(supported(PurgeMethod::FormatCryptoErase { lbaf: 0 }, &no_fna_crypto).is_err());
        assert!(supported(PurgeMethod::FormatUserDataErase { lbaf: 0 }, &no_fna_crypto).is_ok());

        assert!(supported(PurgeMethod::SanitizeCrypto, &all_caps()).is_ok());
    }

    #[test]
    fn controller_wide_sanitize_refused_on_multi_namespace() {
        let caps = multi_ns_caps(0b100);
        for m in [
            PurgeMethod::SanitizeBlock,
            PurgeMethod::SanitizeCrypto,
            PurgeMethod::SanitizeOverwrite { passes: 1, pattern: 0 },
        ] {
            let e = expect_err(try_auth(&caps, &cur(), m, 0, &all_gates()));
            assert!(e.contains("controller-wide"), "{e}");
        }
    }

    #[test]
    fn controller_wide_format_refused_by_fna_bits_on_multi_namespace() {
        // FNA bit 0 set: every namespace would be formatted.
        let e = expect_err(try_auth(
            &multi_ns_caps(0b101),
            &cur(),
            PurgeMethod::FormatUserDataErase { lbaf: 0 },
            1,
            &all_gates(),
        ));
        assert!(e.contains("controller-wide"), "{e}");

        // FNA bit 1 set: secure erase settings apply to all namespaces (SES != 0 for Format).
        let e = expect_err(try_auth(
            &multi_ns_caps(0b110),
            &cur(),
            PurgeMethod::FormatCryptoErase { lbaf: 0 },
            1,
            &all_gates(),
        ));
        assert!(e.contains("controller-wide"), "{e}");
        let e = expect_err(try_auth(
            &multi_ns_caps(0b010),
            &cur(),
            PurgeMethod::FormatUserDataErase { lbaf: 0 },
            1,
            &all_gates(),
        ));
        assert!(e.contains("controller-wide"), "{e}");
    }

    #[test]
    fn single_format_allowed_on_multi_namespace_when_fna_clear() {
        // FNA bits 0 and 1 clear: the format touches only the named namespace.
        assert!(try_auth(
            &multi_ns_caps(0b100),
            &cur(),
            PurgeMethod::FormatUserDataErase { lbaf: 0 },
            1,
            &all_gates(),
        )
        .is_ok());
        assert!(try_auth(
            &multi_ns_caps(0b100),
            &cur(),
            PurgeMethod::FormatCryptoErase { lbaf: 0 },
            1,
            &all_gates(),
        )
        .is_ok());
    }

    #[test]
    fn single_namespace_controller_is_not_scope_limited() {
        // nn 1: FNA bits do not restrict anything.
        assert!(try_auth(
            &Capabilities { sanicap: 0b111, fna: 0b111, oacs: 0b10, nn: 1 },
            &cur(),
            PurgeMethod::FormatUserDataErase { lbaf: 0 },
            1,
            &all_gates(),
        )
        .is_ok());
        assert!(try_auth(
            &Capabilities { sanicap: 0b111, fna: 0b111, oacs: 0b10, nn: 1 },
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        )
        .is_ok());
    }

    #[test]
    fn format_refused_when_lbaf_or_protection_would_change() {
        // Target LBAF differs from the active one.
        let e = expect_err(try_auth(
            &all_caps(),
            &cur(),
            PurgeMethod::FormatUserDataErase { lbaf: 1 },
            1,
            &all_gates(),
        ));
        assert!(e.contains("LBA format"), "{e}");

        // Active format has metadata.
        let with_ms = CurrentFormat { flbas_index: 0, ms: 8, pi_enabled: false };
        let e = expect_err(try_auth(
            &all_caps(),
            &with_ms,
            PurgeMethod::FormatCryptoErase { lbaf: 0 },
            1,
            &all_gates(),
        ));
        assert!(e.contains("LBA format"), "{e}");

        // Protection information is enabled.
        let with_pi = CurrentFormat { flbas_index: 0, ms: 0, pi_enabled: true };
        let e = expect_err(try_auth(
            &all_caps(),
            &with_pi,
            PurgeMethod::FormatUserDataErase { lbaf: 0 },
            1,
            &all_gates(),
        ));
        assert!(e.contains("PI on"), "{e}");

        // Target matches the active, plain format.
        let active_17 = CurrentFormat { flbas_index: 17, ms: 0, pi_enabled: false };
        assert!(try_auth(
            &all_caps(),
            &active_17,
            PurgeMethod::FormatUserDataErase { lbaf: 17 },
            1,
            &all_gates(),
        )
        .is_ok());
    }

    #[test]
    fn format_protection_rule_does_not_apply_to_sanitize() {
        let with_pi = CurrentFormat { flbas_index: 3, ms: 8, pi_enabled: true };
        assert!(try_auth(&all_caps(), &with_pi, PurgeMethod::SanitizeBlock, 0, &all_gates()).is_ok());
    }

    #[test]
    fn authorize_accepts_good_input() {
        assert!(try_auth(&all_caps(), &cur(), PurgeMethod::SanitizeBlock, 0, &all_gates()).is_ok());
    }

    #[test]
    fn authorize_accepts_trimmed_and_case_changed_model() {
        let r = authorize_inner(
            true,
            "S4X1-NX01",
            "  model x ",
            "ERASE",
            ALLOW,
            &all_caps(),
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        );
        assert!(r.is_ok());
    }

    #[test]
    fn env_opt_in_false_refuses() {
        let r = authorize_inner(
            false,
            "S4X1-NX01",
            "Model X",
            "ERASE",
            ALLOW,
            &all_caps(),
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        );
        assert!(expect_err(r).contains("MAPIO_PURGE_ENABLE"));
    }

    #[test]
    fn each_gate_false_refuses() {
        let mut g = all_gates();
        g.not_system_disk = false;
        assert!(try_auth(&all_caps(), &cur(), PurgeMethod::SanitizeBlock, 0, &g).is_err());

        let mut g = all_gates();
        g.no_mounted_volumes = false;
        assert!(try_auth(&all_caps(), &cur(), PurgeMethod::SanitizeBlock, 0, &g).is_err());
    }

    #[test]
    fn erase_confirmed_accepts_only_the_exact_word() {
        assert!(erase_confirmed("ERASE"));
        for typed in ["", "erase", "Erase", "ERASE ", " ERASE", "S4X1NX01"] {
            assert!(!erase_confirmed(typed), "{typed:?} must not confirm");
        }
    }

    #[test]
    fn confirm_word_must_be_exactly_erase() {
        for typed in ["erase", "Erase", "ERASE ", " ERASE", "", "S4X1NX01"] {
            let r = authorize_inner(true, "S4X1NX01", "Model X", typed, ALLOW, &all_caps(), &cur(), PurgeMethod::SanitizeBlock, 0, &all_gates());
            assert!(expect_err(r).contains("type ERASE exactly"), "typed {typed:?} must be refused");
        }
        let ok = authorize_inner(true, "S4X1NX01", "Model X", "ERASE", ALLOW, &all_caps(), &cur(), PurgeMethod::SanitizeBlock, 0, &all_gates());
        assert!(ok.is_ok());
    }

    #[test]
    fn the_serial_is_not_typed_it_must_still_match_the_allowlist() {
        // The drive's serial is no longer the typed word: ERASE is accepted for a device the allowlist does not name.
        let r = authorize_inner(true, "OTHER-DRIVE", "Model X", "ERASE", ALLOW, &all_caps(), &cur(), PurgeMethod::SanitizeBlock, 0, &all_gates());
        assert!(expect_err(r).contains("allowlist"));
    }

    #[test]
    fn serial_not_in_allowlist_refused() {
        let r = authorize_inner(
            true,
            "S4X1NX01",
            "Model X",
            "ERASE",
            &[("ZZZ", "Model X")],
            &all_caps(),
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        );
        assert!(expect_err(r).contains("allowlist"));
    }

    #[test]
    fn model_mismatch_refused() {
        let r = authorize_inner(
            true,
            "S4X1NX01",
            "Other Model",
            "ERASE",
            ALLOW,
            &all_caps(),
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        );
        assert!(expect_err(r).contains("model"));
    }

    #[test]
    fn empty_model_refused() {
        let r = authorize_inner(
            true,
            "S4X1NX01",
            "   ",
            "ERASE",
            ALLOW,
            &all_caps(),
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        );
        assert!(expect_err(r).contains("model is empty"));
    }

    #[test]
    fn empty_serial_refused() {
        let r = authorize_inner(
            true,
            "  _-. ",
            "Model X",
            "ERASE",
            &[("", "Model X")],
            &all_caps(),
            &cur(),
            PurgeMethod::SanitizeBlock,
            0,
            &all_gates(),
        );
        assert!(expect_err(r).contains("empty"));
    }

    #[test]
    fn unsupported_caps_refused() {
        let no_caps = Capabilities { sanicap: 0, fna: 0, oacs: 0, nn: 1 };
        let r = try_auth(&no_caps, &cur(), PurgeMethod::SanitizeBlock, 0, &all_gates());
        assert!(r.is_err());
    }

    #[test]
    fn bad_passes_and_lbaf_and_nsid_refused_by_authorize() {
        let bad = |method, nsid| try_auth(&all_caps(), &cur(), method, nsid, &all_gates());
        assert!(bad(PurgeMethod::SanitizeOverwrite { passes: 0, pattern: 0 }, 0).is_err());
        assert!(bad(PurgeMethod::SanitizeOverwrite { passes: 17, pattern: 0 }, 0).is_err());
        assert!(bad(PurgeMethod::FormatUserDataErase { lbaf: 64 }, 1).is_err());
        assert!(bad(PurgeMethod::SanitizeBlock, 1).is_err());
    }

    #[test]
    fn execute_refuses_when_mounted_now_and_sends_nothing() {
        let auth = auth_for(PurgeMethod::SanitizeBlock, 0);
        let mut fake = FakeSender::new("S4X1NX01", Ok(0));
        let hold = exclusive_hold_token_for_caller_holding_the_device();
        let r = execute(auth, &mut fake, &hold, true);
        assert!(expect_err(r).contains("mounted"));
        assert!(fake.sent.is_empty());
    }

    #[test]
    fn execute_refuses_when_serial_changed_and_sends_nothing() {
        let auth = auth_for(PurgeMethod::SanitizeBlock, 0);
        let mut fake = FakeSender::new("OTHERDRIVE", Ok(0));
        let hold = exclusive_hold_token_for_caller_holding_the_device();
        let r = execute(auth, &mut fake, &hold, false);
        assert!(expect_err(r).contains("mismatch"));
        assert!(fake.sent.is_empty());
    }

    #[test]
    fn execute_sends_exactly_one_command_on_success() {
        let auth = auth_for(PurgeMethod::SanitizeCrypto, 0);
        let mut fake = FakeSender::new("s4x1-nx01.", Ok(0x1234));
        let hold = exclusive_hold_token_for_caller_holding_the_device();
        let r = execute(auth, &mut fake, &hold, false);
        assert_eq!(r.ok(), Some(0x1234));
        assert_eq!(fake.sent.len(), 1);
        assert_eq!(fake.sent[0], AdminCmd { opcode: 0x84, nsid: 0, cdw10: 0x4, cdw11: 0 });
    }

    #[test]
    fn execute_refuses_when_serial_changed_during_send() {
        let auth = auth_for(PurgeMethod::SanitizeCrypto, 0);
        let mut fake = FakeSender::new("S4X1NX01", Ok(0x1234));
        fake.reported = Some("OTHERDRIVE".to_string());
        let hold = exclusive_hold_token_for_caller_holding_the_device();
        let e = expect_err(execute(auth, &mut fake, &hold, false));
        assert_eq!(e, "device changed during send");
        assert_eq!(fake.sent.len(), 1);
    }

    #[test]
    fn execute_propagates_send_error() {
        let auth = auth_for(PurgeMethod::FormatUserDataErase { lbaf: 0 }, 1);
        let mut fake = FakeSender::new("S4X1NX01", Err("boom".to_string()));
        let hold = exclusive_hold_token_for_caller_holding_the_device();
        assert_eq!(
            execute(auth, &mut fake, &hold, false).err().as_deref(),
            Some("boom")
        );
        assert_eq!(fake.sent.len(), 1);
        assert_eq!(fake.sent[0].opcode, 0x80);
    }
}
