//! The two real drives the routes were checked on, with made-up serial numbers, and made-up answers for the drivers and
//! bridges that were not at hand.
use drive_routes::frames::{self, Address, AtaRead, BadReply, Wrapping};
use drive_routes::bridge::{self, Chip, Full};
use drive_routes::*;
use std::collections::HashMap;

macro_rules! page {
    ($name:literal) => {
        include_bytes!(concat!("../fixtures/", $name, ".bin")).to_vec()
    };
}

/// Answers from a table and remembers what was asked.
#[derive(Default)]
struct Fake {
    answers: HashMap<(Route, &'static str), Result<Vec<u8>, Failure>>,
    asked: Vec<Route>,
}
impl Fake {
    fn with(mut self, route: Route, what: &'static str, answer: Result<Vec<u8>, Failure>) -> Self {
        self.answers.insert((route, what), answer);
        self
    }
}
impl Transport for Fake {
    fn send(&mut self, route: Route, command: Command) -> Result<Reply, Failure> {
        self.asked.push(route);
        let what = match command {
            Command::IdentifyController => "controller",
            Command::IdentifyNamespace { .. } => "namespace",
            _ => "other",
        };
        self.answers.get(&(route, what)).cloned().unwrap_or(Err(Failure::Refused)).map(|data| Reply { data, dw0: 0 })
    }
}

fn samsung() -> Listed {
    Listed { model: "NVMe Samsung SSD 980 PRO 2TB".into(), serial: "0025_3800_1122_3344.".into(), firmware: "5B2QGXA7".into(), bus: 17 }
}
fn plextor() -> Listed {
    Listed { model: "PLEXTOR PX-1TM9PGN +".into(), serial: "0023_0300_1122_3344.".into(), firmware: "1.01".into(), bus: 17 }
}
fn driver(service: &str) -> Driver {
    Driver { service: service.into(), ..Default::default() }
}
fn find(listed: &Listed, driver: &Driver, fake: &mut Fake) -> Result<Found, Refusal> {
    find_route(&nvme_routes(driver), listed, driver, fake)
}

#[test]
fn a_namespace_page_is_never_taken_for_the_controller() {
    let wrong = page!("980pro-query-identify");
    assert!(!pages::is_controller(&wrong));
    assert!(pages::is_namespace(&wrong));
    for name in [page!("980pro-identify"), page!("m9p-identify")] {
        assert!(pages::is_controller(&name) && !pages::is_namespace(&name));
    }
    assert!(!pages::is_controller(&[0; 4096]) && !pages::is_controller(&[0xFF; 4096]) && !pages::is_controller(&[]));
}

#[test]
fn intel_rst_is_reached_through_its_own_pass_through() {
    let intel = driver("iaStorVD");
    let mut fake = Fake::default()
        .with(Route::DeviceQuery, "controller", Ok(page!("980pro-query-identify")))
        .with(Route::IntelRst, "controller", Ok(page!("980pro-identify")))
        .with(Route::IntelRst, "namespace", Ok(page!("980pro-namespace")));
    let found = find(&samsung(), &intel, &mut fake).unwrap();
    assert_eq!((found.route, found.tie), (Route::IntelRst, Tie::NamespaceId));
    assert_eq!((pages::model(&found.controller).as_str(), pages::serial(&found.controller).as_str()), ("Samsung SSD 980 PRO 2TB", "S0MADEUP000001A"));
    assert_eq!(fake.asked, [Route::AdapterQuery, Route::DeviceQuery, Route::IntelRst, Route::IntelRst]);
}

#[test]
fn another_drive_behind_the_same_port_is_refused() {
    let mut namespace = page!("980pro-namespace");
    namespace[127] ^= 1;
    let mut fake = Fake::default().with(Route::IntelRst, "controller", Ok(page!("980pro-identify"))).with(Route::IntelRst, "namespace", Ok(namespace));
    let refusal = find(&samsung(), &driver("iaStorVD"), &mut fake).unwrap_err();
    assert_eq!(refusal.to_string(), "Intel's RST driver did not return this drive's own page. A RAID volume has none.");
}

#[test]
fn without_administrator_the_reason_says_so_and_health_still_reads() {
    let mut fake = Fake::default().with(Route::DeviceQuery, "controller", Ok(page!("980pro-query-identify"))).with(Route::IntelRst, "controller", Err(Failure::Denied));
    let refusal = find(&samsung(), &driver("iaStorVD"), &mut fake).unwrap_err();
    assert_eq!(refusal.to_string(), "Intel's RST driver answers this only for an administrator.");
    assert!(trusted_without_route(Command::Log { id: 2, length: 512 }, &page!("980pro-health")));
    assert!(!trusted_without_route(Command::Log { id: 2, length: 512 }, &[0; 512]));
    assert!(!trusted_without_route(Command::Feature { id: 4, select: 0, length: 0 }, &[]));
}

#[test]
fn microsofts_driver_answers_the_first_question() {
    let mut fake = Fake::default().with(Route::AdapterQuery, "controller", Ok(page!("m9p-identify"))).with(Route::AdapterQuery, "namespace", Ok(page!("m9p-namespace")));
    let found = find(&plextor(), &driver("stornvme"), &mut fake).unwrap();
    assert_eq!((found.route, found.tie), (Route::AdapterQuery, Tie::NamespaceId));
    assert_eq!(pages::model(&found.controller), "PLEXTOR PX-1TM9PGN +");
    // The drive's own serial number ties it too, for drivers that list that one.
    let own = Listed { serial: "P00000000001".into(), ..plextor() };
    assert_eq!(pages::tie(&own, &found.controller, None, false), Some(Tie::Serial));
}

#[test]
fn a_private_request_goes_only_to_the_driver_it_belongs_to() {
    let routes = |service| nvme_routes(&driver(service));
    let common = [Route::AdapterQuery, Route::DeviceQuery];
    for service in ["stornvme", "nvmedisk", "rcbottom", "rcraid", "amdnvme", "storahci", ""] {
        assert_eq!(routes(service), common, "{service}");
    }
    for (service, route) in [("iaStorAC", Route::IntelRst), ("iaStorVD", Route::IntelRst), ("iaVROC", Route::IntelVroc), ("secnvme", Route::SamsungDriver), ("IaNVMe", Route::NvmeMiniport), ("nvme", Route::NvmeMiniport)] {
        assert_eq!(routes(service), [common[0], common[1], route], "{service}");
        assert_eq!(route.proven(), route == Route::IntelRst);
    }
    let usb = |ids| nvme_routes(&Driver { usb: Some(ids), ..driver("UASPStor") });
    assert_eq!((usb((0x0BDA, 0x9210)), usb((0x174C, 0x2362)), usb((0x152D, 0x0583))), (vec![Route::RealtekFull, Route::RealtekUsb], vec![Route::AsmediaUsb], vec![Route::JmicronUsb]));
    assert!(usb((0x0781, 0x5591)).is_empty(), "an unknown bridge is asked nothing");
}

#[test]
fn the_drivers_name_for_the_drive_loses_its_prefix() {
    assert_eq!(pages::plain_model("NVMe Samsung SSD 980 PRO 2TB", None), "Samsung SSD 980 PRO 2TB");
    assert_eq!(pages::plain_model("PLEXTOR PX-1TM9PGN +", None), "PLEXTOR PX-1TM9PGN +");
    assert_eq!(pages::plain_model("NVMe CL1-3D256-Q11", Some("NVMe CL1-3D256-Q11")), "NVMe CL1-3D256-Q11");
    assert_eq!(pages::plain_model("NVMe ", None), "NVMe");
}

#[test]
fn every_log_read_keeps_the_pending_event() {
    let log = Command::Log { id: 2, length: 512 };
    let entry = log.submission();
    assert_eq!(entry[40..44], [0x02, 0x80, 0x7F, 0x00]);
    let query = frames::query_request(49, log).unwrap();
    assert_eq!((query[44], query.len()), (1, 560));
    assert_eq!(frames::rst_request(Address::default(), log).unwrap()[0x20 + 41] & 0x80, 0x80);
    assert_eq!(frames::miniport_request(true, Address::default(), log).unwrap()[52 + 41] & 0x80, 0x80);
    for chip in [Chip::Realtek, Chip::Jmicron] {
        let sent = bridge::steps(chip, Full::Nvme(log)).unwrap()[0].out.clone().unwrap();
        assert_eq!(sent[if chip == Chip::Jmicron { 8 } else { 0 } + 41] & 0x80, 0x80, "{chip:?}");
    }
    // Bridges that cannot carry the bit take the health log and no other.
    for wrapping in [Wrapping::Realtek, Wrapping::Asmedia, Wrapping::Samsung] {
        assert!(frames::scsi_commands(wrapping, log).is_some());
        assert!(frames::scsi_commands(wrapping, Command::Log { id: 1, length: 64 }).is_none());
        assert!(frames::scsi_commands(wrapping, Command::Feature { id: 2, select: 0, length: 0 }).is_none());
    }
}

/// The completion the Intel driver returned for the temperature threshold: 355 K.
#[test]
fn the_intel_reply_carries_the_setting_and_the_drives_refusal() {
    let feature = Command::Feature { id: 4, select: 0, length: 0 };
    let address = Address { port: 0, path: 2, target: 0, lun: 0 };
    let mut reply = frames::rst_request(address, feature).unwrap();
    assert_eq!((reply.len(), &reply[4..12], reply[0x1D], reply[0x20], reply[0x48]), (0x10A4, &b"IntelNvm"[..], 2, 0x0A, 4));
    reply[20] = 1;
    reply[0x61..0x71].copy_from_slice(&[0x63, 1, 0, 0, 0, 0, 0, 0, 0x12, 0, 0, 0, 0x12, 0, 1, 0]);
    let length = reply.len();
    assert_eq!(frames::rst_reply(&reply, length, feature), Ok(Reply { data: vec![], dw0: 0x163 }));
    reply[0x6F] = 0x02 << 1 | 1;
    assert_eq!(frames::rst_reply(&reply, length, feature), Err(BadReply::Drive { kind: 0, code: 2 }));
    reply[20] = 4;
    assert_eq!(frames::rst_reply(&reply, length, feature), Err(BadReply::Driver(4)));
    assert_eq!(frames::rst_reply(&reply, 28, feature), Err(BadReply::Malformed));
}

#[test]
fn other_drivers_replies_are_read_from_their_places() {
    let command = Command::Log { id: 2, length: 512 };
    let address = Address { port: 1, path: 0, target: 3, lun: 0 };
    for raid in [false, true] {
        let mut reply = frames::miniport_request(raid, address, command).unwrap();
        assert_eq!(&reply[4..12], if raid { b"NvmeRAID" } else { b"NvmeMini" });
        assert_eq!(u32::from_le_bytes(reply[20..24].try_into().unwrap()), if raid { 0x8600_0300 } else { 0 });
        reply[152..664].copy_from_slice(&page!("m9p-health"));
        let length = reply.len();
        assert_eq!(frames::miniport_reply(raid, &reply, length, command).unwrap().data, page!("m9p-health"));
        reply[20..24].copy_from_slice(&0xE000_0001u32.to_le_bytes());
        assert_eq!(frames::miniport_reply(raid, &reply, length, command), Err(BadReply::Driver(0xE000_0001)));
    }
}

#[test]
fn usb_bridge_commands_match_the_known_ones() {
    let identify = |wrapping| frames::scsi_commands(wrapping, Command::IdentifyController).unwrap();
    assert_eq!(identify(Wrapping::Realtek)[0].cdb[..5], [0xE4, 0x00, 0x10, 0x06, 0x01]);
    assert_eq!(identify(Wrapping::Asmedia)[0].cdb[..4], [0xE6, 0x06, 0x00, 0x01]);
    let samsung = identify(Wrapping::Samsung);
    assert_eq!((&samsung[0].cdb[..10], &samsung[1].cdb[..10]), (&[0xB5, 0xFE, 0, 5, 0, 0, 0, 0, 0, 0x40][..], &[0xA2, 0xFE, 0, 5, 0, 0, 0, 0, 1, 0][..]));
    let request = frames::scsi_request(&identify(Wrapping::Realtek)[0]).unwrap();
    assert_eq!((request.len(), request[0], request[6], request[8], request[24], request[32], request[36]), (88 + 4096, 56, 16, 1, 88, 56, 0xE4));
    let mut refused = request;
    refused[2] = 2;
    assert_eq!(frames::scsi_reply(&refused, refused.len(), &identify(Wrapping::Realtek)[0]), Err(BadReply::Driver(2)));
}

#[test]
fn a_transfer_that_came_short_gives_only_what_came() {
    let identify = &frames::scsi_commands(Wrapping::Realtek, Command::IdentifyController).unwrap()[0];
    let answered = frames::scsi_request(identify).unwrap();
    let came = |buffer: &[u8], returned: usize| frames::scsi_reply(buffer, returned, identify).map(|data| data.len());
    assert_eq!(came(&answered, answered.len()), Ok(4096));
    // Nothing was written back: the buffer still holds the request, with the length that was asked for.
    assert_eq!(came(&answered, 88), Ok(0));
    assert_eq!(came(&answered, 88 + 512), Ok(512));
    let mut short = answered.clone();
    short[12..16].copy_from_slice(&100u32.to_le_bytes());
    assert_eq!(came(&short, short.len()), Ok(100));
    assert_eq!(came(&answered, 20), Err(BadReply::Malformed));
    let step = frames::Scsi { cdb: vec![0xE5; 16], out: Some(vec![0; 64]), length: 0 };
    let mut taken = frames::scsi_request(&step).unwrap();
    assert_eq!(frames::scsi_reply(&taken, 88, &step), Ok(Vec::new()));
    taken[12..16].copy_from_slice(&32u32.to_le_bytes());
    assert_eq!(frames::scsi_reply(&taken, 88, &step), Err(BadReply::Malformed), "data the adapter did not take");
}

#[test]
fn a_bridge_that_renames_the_drive_still_shows_the_drives_own_name() {
    let listed = Listed { model: "Realtek RTL9210B-CG".into(), serial: "012345678906".into(), firmware: "F002".into(), bus: 7 };
    let bridge = Driver { usb: Some((0x0BDA, 0x9210)), ..driver("UASPStor") };
    let mut fake = Fake::default().with(Route::RealtekUsb, "controller", Ok(page!("m9p-identify")));
    let found = find(&listed, &bridge, &mut fake).unwrap();
    assert_eq!((found.route, pages::serial(&found.controller).as_str()), (Route::RealtekUsb, "P00000000001"));
}

#[test]
fn an_older_realtek_bridge_falls_back_to_the_short_form() {
    let listed = Listed { model: "Realtek RTL9210B-CG".into(), serial: "012345678906".into(), firmware: "F002".into(), bus: 7 };
    let bridge = Driver { usb: Some((0x0BDA, 0x9210)), ..driver("UASPStor") };
    let mut fake = Fake::default().with(Route::RealtekFull, "controller", Err(Failure::Refused)).with(Route::RealtekUsb, "controller", Ok(page!("m9p-identify")));
    assert_eq!(find(&listed, &bridge, &mut fake).unwrap().route, Route::RealtekUsb);
    let mut fake = Fake::default().with(Route::RealtekFull, "controller", Ok(page!("m9p-identify")));
    assert_eq!(find(&listed, &bridge, &mut fake).unwrap().route, Route::RealtekFull);
    assert!(!fake.asked.contains(&Route::RealtekUsb));
}

#[test]
fn the_bridge_version_decides_about_complete_commands() {
    let ask = bridge::version_command();
    assert_eq!((ask.cdb.as_slice(), ask.length), (&[0xE2, 0, 0, 0, 0xA5, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0][..], 20));
    let realtek = |data: &[u8]| bridge::version(data);
    let answer = |major: u8, minor: u8, build: u8| realtek(&[major, 0, 0, 0, minor, 0, 0, 0, build, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(answer(1, 26, 200).unwrap().too_old() && !answer(1, 27, 0).unwrap().too_old() && !answer(9, 1, 0).unwrap().too_old());
    assert_eq!(answer(1, 33, 44).unwrap().to_string(), "1.33.44");
    assert_eq!((answer(0, 0, 0), realtek(&[0xFF; 20]), realtek(&[1, 0, 0])), (None, None, None));
}

#[test]
fn a_complete_command_goes_out_in_three_steps() {
    let [entry, data, done] = bridge::steps(Chip::Realtek, Full::Nvme(Command::Log { id: 1, length: 64 })).unwrap();
    assert_eq!(entry.cdb, [0xE5, 0x40, 0, 0xF7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let sent = entry.out.as_ref().unwrap();
    assert_eq!((sent.len(), sent[0], &sent[40..44]), (64, 0x02, &[0x01, 0x80, 0x0F, 0x00][..]), "the event is retained");
    assert_eq!((data.cdb.as_slice(), data.length), (&[0xE4, 0, 2, 0xF8, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], 512), "a whole sector");
    assert_eq!((done.cdb.as_slice(), done.length), (&[0xE4, 0x10, 0, 0xF9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], 16));
    let direction = |scsi: &frames::Scsi| frames::scsi_request(scsi).unwrap()[8];
    assert_eq!((direction(&entry), direction(&data), direction(&done)), (0, 1, 1));

    let [_, none, _] = bridge::steps(Chip::Realtek, Full::Nvme(Command::Feature { id: 2, select: 0, length: 0 })).unwrap();
    assert_eq!((none.cdb.as_slice(), none.length, direction(&none)), (&[0xE5, 0, 0, 0xF8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], 0, 2));
}

#[test]
fn only_named_reads_become_complete_commands() {
    let entry = |full| bridge::steps(Chip::Realtek, full).map(|steps| steps[0].out.clone().unwrap());
    let request = entry(Full::PhisonRequest).unwrap();
    assert_eq!((request[0], &request[52..56], &request[60..64]), (0xD0, &[0x6F, 0xFE, 0xEF, 0xFA][..], &[0, 0, 0x91, 0xD2][..]));
    let page = entry(Full::PhisonPage).unwrap();
    assert_eq!((page[0], page[41], page[48], &page[60..64]), (0xD2, 0x04, 0x80, &[0, 0, 0x72, 0x09][..]));
    let tcg = entry(Full::SecurityReceive { protocol: 1, spsp: 1, length: 2048 }).unwrap();
    assert_eq!((tcg[0], &tcg[40..48]), (0x82, &[0, 1, 0, 1, 0, 8, 0, 0][..]));
    let smi = entry(Full::SiliconMotionPage { page: 0x40, length: 2048 }).unwrap();
    assert_eq!((smi[0], &smi[40..42], smi[48], smi[52]), (0xC2, &[0, 2][..], 0x40, 1));
    for refused in [
        Full::SecurityReceive { protocol: 0xFE, spsp: 0xC0, length: 512 },
        Full::SiliconMotionPage { page: 0x59, length: 32768 },
        Full::SiliconMotionPage { page: 0x12, length: 4096 },
        Full::Nvme(Command::Log { id: 2, length: 8192 }),
        Full::Nvme(Command::IdentifyNamespace { nsid: 0 }),
    ] {
        assert_eq!(entry(refused), None, "{refused:?}");
    }
}

#[test]
fn the_completion_carries_the_setting_and_the_drives_refusal() {
    let feature = Full::Nvme(Command::Feature { id: 4, select: 0, length: 0 });
    let mut done = [0x63, 1, 0, 0, 0, 0, 0, 0, 0x12, 0, 0, 0, 0x12, 0, 1, 0];
    assert_eq!(bridge::reply(Chip::Realtek, feature, &[], &done), Ok(Reply { data: vec![], dw0: 0x163 }));
    done[14] = 0x02 << 1 | 1;
    assert_eq!(bridge::reply(Chip::Realtek, feature, &[], &done), Err(BadReply::Drive { kind: 0, code: 2 }));
    let log = Full::Nvme(Command::Log { id: 6, length: 564 });
    done[14] = 1;
    assert_eq!(bridge::reply(Chip::Realtek, log, &[7; 1024], &done).unwrap().data.len(), 564);
    assert_eq!((bridge::reply(Chip::Realtek, log, &[7; 512], &done), bridge::reply(Chip::Realtek, log, &[7; 1024], &done[..8])), (Err(BadReply::Malformed), Err(BadReply::Malformed)));
}

#[test]
fn a_jmicron_gets_a_packet_and_answers_with_its_own_page() {
    let [entry, data, done] = bridge::steps(Chip::Jmicron, Full::Nvme(Command::IdentifyController)).unwrap();
    assert_eq!((&entry.cdb[..6], &data.cdb[..6], &done.cdb[..6]), (&[0xA1, 0x80, 0, 0, 2, 0][..], &[0xA1, 0x82, 0, 0, 0x10, 0][..], &[0xA1, 0x8F, 0, 0, 2, 0][..]));
    let packet = entry.out.as_ref().unwrap();
    assert_eq!((packet.len(), &packet[..4], packet[8], packet[0x30]), (512, &b"NVME"[..], 6, 1));
    let feature = Full::Nvme(Command::Feature { id: 4, select: 0, length: 0 });
    let [_, none, _] = bridge::steps(Chip::Jmicron, feature).unwrap();
    assert_eq!((&none.cdb[..6], none.length), (&[0xA1, 0x81, 0, 0, 0, 0][..], 0));

    let mut page = vec![0u8; 512];
    page[..4].copy_from_slice(b"NVME");
    page[8..10].copy_from_slice(&[0x57, 1]);
    assert_eq!(bridge::reply(Chip::Jmicron, feature, &[], &page), Ok(Reply { data: vec![], dw0: 0x157 }));
    page[20..24].copy_from_slice(&(0x0002u32 << 17).to_le_bytes());
    assert_eq!(bridge::reply(Chip::Jmicron, feature, &[], &page), Err(BadReply::Drive { kind: 0, code: 2 }));
    page[0] = 0;
    assert_eq!(bridge::reply(Chip::Jmicron, feature, &[], &page), Err(BadReply::Malformed));
}

#[test]
fn a_jmicron_is_never_asked_for_a_long_log() {
    let log = |id, length| Full::Nvme(Command::Log { id, length });
    let errors = bridge::steps(Chip::Jmicron, log(1, 4032)).unwrap();
    assert_eq!((errors[1].length, &errors[0].out.as_ref().unwrap()[48..52]), (512, &[1, 0x80, 0x7F, 0][..]));
    assert!(bridge::steps(Chip::Jmicron, log(5, 4096)).is_none() && bridge::steps(Chip::Jmicron, log(0xC6, 1024)).is_none());
    let mut page = vec![0u8; 512];
    page[..4].copy_from_slice(b"NVME");
    let data = bridge::reply(Chip::Jmicron, log(1, 4032), &[9; 512], &page).unwrap().data;
    assert_eq!(data, [9; 512], "nothing is added for the entries that were not read");
    let data = bridge::reply(Chip::Jmicron, log(6, 564), &[9; 512], &page).unwrap().data;
    assert_eq!((data.len(), data[507], data[508]), (564, 9, 0), "only whole entries stay");
}

#[test]
fn a_chip_is_known_by_its_number_or_by_its_descriptors() {
    let chip = |usb, revision| bridge::chip(&Driver { usb: Some(usb), usb_revision: revision, ..driver("UASPStor") });
    for (usb, maker) in [((0x0781, 0x55A8), Chip::Asmedia), ((0x0781, 0x55AE), Chip::Asmedia), ((0x0BC2, 0xAA1A), Chip::Asmedia), ((0x174C, 0x2463), Chip::Asmedia), ((0x2EB9, 0x9211), Chip::Realtek), ((0x152D, 0x0581), Chip::Jmicron), ((0x21C4, 0xB06A), Chip::Jmicron)] {
        assert_eq!(chip(usb, None), Some(maker), "{usb:04X?}");
    }
    // The same number on a card reader, and on SATA adapters.
    assert_eq!((chip((0x04E8, 0x61FD), Some(0x0100)), chip((0x04E8, 0x61FD), Some(0x0005)), chip((0x04E8, 0x61FD), None)), (Some(Chip::Asmedia), None, None));
    assert_eq!((chip((0x152D, 0x0583), Some(0x0213)), chip((0x152D, 0x0583), Some(0x3202)), chip((0x152D, 0xA583), Some(0x6204)), chip((0x152D, 0x0562), None)), (Some(Chip::Jmicron), None, None, None));
    assert_eq!((chip((0x152D, 0x0583), Some(0x0205)), chip((0x0BDA, 0x9221), None), chip((0x174C, 0x2365), None), chip((0x152D, 0x0586), None)), (None, None, None, None));
    assert_eq!(chip((0x4791, 0x2065), None), None);
    assert_eq!(bridge::chip(&Driver { usb: Some((0x4791, 0x2065)), asmedia_layout: true, ..driver("UASPStor") }), Some(Chip::Asmedia));

    let (configuration, capabilities) = (page!("asm2364-configuration"), page!("asm2364-capabilities"));
    assert!(bridge::asmedia_layout(&configuration, &capabilities));
    for at in [10, 40, 120] {
        let mut other = configuration.clone();
        other[at] ^= 1;
        assert!(!bridge::asmedia_layout(&other, &capabilities), "byte {at}");
    }
    assert!(!bridge::asmedia_layout(&configuration, &[]) && !bridge::asmedia_layout(&[], &capabilities) && !bridge::asmedia_layout(&configuration[..100], &capabilities));
}

#[test]
fn an_asmedia_gets_single_commands_only() {
    let sandisk = Driver { usb: Some((0x0781, 0x55A8)), ..driver("UASPStor") };
    let mut fake = Fake::default().with(Route::AsmediaUsb, "controller", Ok(page!("rtl9210-identify")));
    assert_eq!(find(&Listed::default(), &sandisk, &mut fake).unwrap().route, Route::AsmediaUsb);
    assert!(fake.asked.iter().all(|route| *route == Route::AsmediaUsb) && !Route::AsmediaUsb.complete_bridge());
    assert_eq!(frames::scsi_commands(Wrapping::Asmedia, Command::IdentifyController).unwrap().len(), 1);
    assert!(bridge::steps(Chip::Asmedia, Full::Nvme(Command::IdentifyController)).is_none());
    assert_eq!((Route::AsmediaUsb.proven_through(&sandisk), Route::RealtekFull.proven_through(&sandisk)), (cfg!(windows), false));
}

#[test]
fn a_silent_adapter_ends_the_search_at_once() {
    let bridge = Driver { usb: Some((0x0BDA, 0x9210)), ..driver("UASPStor") };
    let mut fake = Fake::default().with(Route::RealtekFull, "controller", Err(Failure::Silent)).with(Route::RealtekUsb, "controller", Ok(page!("rtl9210-identify")));
    let refusal = find(&Listed::default(), &bridge, &mut fake).unwrap_err();
    assert_eq!((refusal.to_string().as_str(), fake.asked.as_slice()), ("The USB adapter was slow or did not answer, so MapIO asks it again later. Opening the drive's details asks at once.", &[Route::RealtekFull][..]));
}

#[test]
fn silence_during_the_namespace_page_ends_the_search_too() {
    let bridge = Driver { usb: Some((0x0BDA, 0x9210)), ..driver("UASPStor") };
    let mut fake = Fake::default().with(Route::RealtekFull, "controller", Ok(page!("rtl9210-identify"))).with(Route::RealtekFull, "namespace", Err(Failure::Silent));
    assert_eq!(find(&Listed::default(), &bridge, &mut fake).unwrap_err(), Refusal::AdapterSilent);
}

#[test]
fn only_an_unknown_operation_code_counts_as_an_unknown_command() {
    let fixed = |key: u8, code: u8| { let mut sense = [0u8; 18]; (sense[0], sense[2], sense[12]) = (0x70, key, code); sense };
    assert!(frames::unknown_command(&fixed(5, 0x20)) && frames::unknown_command(&[0x72, 5, 0x20, 0, 0, 0, 0, 0]));
    // Unit attention after plugging in, not ready, invalid field, and an ATA answer with its registers.
    for sense in [&fixed(6, 0x29)[..], &fixed(2, 0x04), &fixed(5, 0x24), &[0x72, 1, 0, 0x1D, 0, 0, 0, 14], &[], &[0x70, 0, 5]] {
        assert!(!frames::unknown_command(sense), "{sense:02X?}");
    }
    let mut answer = vec![0u8; 88 + 512];
    (answer[2], answer[56], answer[58], answer[68]) = (2, 0x70, 5, 0x20);
    assert!(frames::unknown_command(frames::scsi_sense(&answer)));
    answer[2] = 0;
    assert!(frames::scsi_sense(&answer).is_empty());
}

#[test]
fn a_cable_is_known_by_the_chips_on_the_way() {
    assert!(thunderbolt_bridge((0x8086, 0x15EF)) && thunderbolt_bridge((0x8086, 0x1136)));
    assert!(!thunderbolt_bridge((0x8086, 0xA340)) && !thunderbolt_bridge((0x1022, 0x43F5)) && !thunderbolt_bridge((0x15B7, 0x15EF)));
}

fn ata_sector() -> Vec<u8> {
    let mut sector = vec![0u8; 512];
    let mut put = |word: usize, text: &str, words: usize| {
        for (index, pair) in format!("{text:<width$}", width = words * 2).as_bytes().chunks(2).enumerate() {
            (sector[(word + index) * 2], sector[(word + index) * 2 + 1]) = (pair[1], pair[0]);
        }
    };
    put(10, "MADEUP0001", 10);
    put(23, "FW01", 4);
    put(27, "Example SATA SSD", 20);
    sector[434] = 1;
    sector[510] = 0xA5;
    sector[511] = 0u8.wrapping_sub(sector.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
    sector
}

#[test]
fn sata_reads_are_built_and_decoded() {
    let request = frames::ata_request(AtaRead::SmartData);
    assert_eq!((request[0], request[2], request[8..12].to_vec(), request[24], &request[40..47]), (48, 3, vec![0, 2, 0, 0], 48, &[0xD0, 1, 0, 0x4F, 0xC2, 0xA0, 0xB0][..]));
    let cdb = frames::sat_command(AtaRead::Identify).cdb;
    assert_eq!((cdb[0], cdb[1], cdb[2], cdb[6], cdb[14]), (0x85, 0x08, 0x0E, 1, 0xEC));
    let sector = ata_sector();
    let identity = ata::identity(&sector).unwrap();
    assert_eq!((identity.model.as_str(), identity.serial.as_str(), identity.firmware.as_str(), identity.rotation), ("Example SATA SSD", "MADEUP0001", "FW01", 1));
    let mut torn = sector;
    torn[60] ^= 1;
    assert_eq!(ata::identity(&torn), None);
    let mut smart = vec![0u8; 512];
    smart[2..14].copy_from_slice(&[9, 0x32, 0, 99, 99, 0x10, 0x27, 0, 0, 7, 0, 0]);
    smart[14..26].copy_from_slice(&[194, 0x22, 0, 64, 45, 36, 0, 20, 0, 55, 0, 0]);
    smart[511] = 0u8.wrapping_sub(smart.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
    let attributes = ata::attributes(&smart).unwrap();
    assert_eq!((ata::temperature(&attributes), ata::hours(&attributes)), (Some(36), Some(10_000)));
    assert_eq!(ata::attributes(&[0; 512]), None);
}

#[cfg(windows)]
#[test]
fn a_limit_that_is_not_reported_is_not_a_temperature() {
    let samsung = drive_routes::temperatures(&page!("980pro-temperature")).unwrap();
    assert_eq!((samsung.current, samsung.warning, samsung.critical, samsung.sensors), (Some(45), Some(82), None, vec![]));
    let plextor = drive_routes::temperatures(&page!("m9p-temperature")).unwrap();
    assert_eq!((plextor.current, plextor.warning, plextor.critical, plextor.sensors), (Some(40), Some(83), Some(85), vec![40]));
}

/// The second disk of a drive that is split in two: the same controller, its own identifier and size. The drive is invented.
#[test]
fn the_second_part_of_a_split_drive_is_told_from_the_first() {
    let mut controller = page!("invented-no-sanitize-identify").to_vec();
    controller[516] = 4;
    let first = page!("invented-no-sanitize-namespace").to_vec();
    let mut second = first.clone();
    second[0..8].copy_from_slice(&250_000_000u64.to_le_bytes());
    second[120..128].copy_from_slice(&[0x02, 0x00, 0x00, 0x55, 0x66, 0x77, 0x88, 0x99]);
    let mut send = Parts { controller, parts: vec![first, second], asked: Vec::new() };
    let disk = |serial: &str| Listed { model: "Example NVMe SSD without Sanitize".into(), serial: serial.into(), firmware: "TEST0001".into(), bus: 17 };
    let own = driver("stornvme");
    let find = |serial: &str, send: &mut Parts| find_route(&nvme_routes(&own), &disk(serial), &own, send).unwrap();
    assert_eq!(find("0200_0011_2233_4455.", &mut send).nsid, Some(1));
    assert_eq!(find("0200_0055_6677_8899.", &mut send).nsid, Some(2));
    // The controller's own number is the same for both parts, so it does not say which one this is.
    assert_eq!(find("INVENTED000000000001", &mut send).nsid, None);
    // One namespace at most: no second question.
    send.controller[516] = 1;
    send.asked.clear();
    assert_eq!(find("INVENTED000000000001", &mut send).nsid, Some(1));
    assert_eq!(send.asked, [1]);
}

struct Parts {
    controller: Vec<u8>,
    parts: Vec<Vec<u8>>,
    asked: Vec<u32>,
}
impl Transport for Parts {
    fn send(&mut self, _: Route, command: Command) -> Result<Reply, Failure> {
        let data = match command {
            Command::IdentifyController => self.controller.clone(),
            Command::IdentifyNamespace { nsid } => {
                self.asked.push(nsid);
                self.parts.get(nsid as usize - 1).cloned().unwrap_or_else(|| vec![0; 4096])
            }
            _ => return Err(Failure::Refused),
        };
        Ok(Reply { data, dw0: 0 })
    }
}
