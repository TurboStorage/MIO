//! Explicitly opened local discovery. Peers exchange signed readiness messages only.
//! A peer cannot supply a path, a profile or a command.
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519},
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::Mutex,
    time::{Duration, Instant},
};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 67, 19);
const PORT: u16 = 43867;
const HELLO: u8 = 1;
const INVITE: u8 = 2;
const READY: u8 = 3;
const GO: u8 = 4;
const ACK: u8 = 5;
const COMMIT: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct RunIdentity {
    pub host: u64,
    pub member: u64,
    pub launch_ms: u64,
}
type Key = [u8; 32];

struct Peer {
    addr: SocketAddr,
    seen: Instant,
    ack: bool,
}
struct Room {
    socket: UdpSocket,
    key: Ed25519KeyPair,
    id: Key,
    host: bool,
    peers: BTreeMap<Key, Peer>,
    chosen: Option<Key>,
    last: Option<Instant>,
    opened: Instant,
    due: Option<Instant>,
    committed: bool,
    plan: Key,
}
#[derive(Serialize)]
pub struct View {
    code: String,
    peers: Vec<String>,
    chosen: Option<String>,
    missing: usize,
    remaining_ms: Option<u64>,
}
fn code(k: &Key) -> String {
    k[..6].iter().map(|b| format!("{b:02X}")).collect()
}
impl Room {
    fn open(host: bool, plan: Key) -> Result<Self, String> {
        let seed = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| "Cannot create pairing key")?;
        let key =
            Ed25519KeyPair::from_pkcs8(seed.as_ref()).map_err(|_| "Cannot load pairing key")?;
        let id = key
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| "Invalid code")?;
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, if host { PORT } else { 0 }))
            .map_err(|e| format!("Cannot open discovery socket: {e}"))?;
        socket.set_nonblocking(true).map_err(|e| e.to_string())?;
        socket.set_multicast_ttl_v4(1).map_err(|e| e.to_string())?;
        if host {
            socket
                .join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)
                .map_err(|e| format!("Local discovery unavailable: {e}"))?;
        }
        Ok(Self {
            socket,
            key,
            id,
            host,
            peers: BTreeMap::new(),
            chosen: None,
            last: None,
            opened: Instant::now(),
            due: None,
            committed: false,
            plan,
        })
    }
    fn send(&self, kind: u8, peer: &Key, addr: SocketAddr, delay: u32) -> Result<(), String> {
        let mut packet = Vec::with_capacity(169);
        packet.extend_from_slice(b"MIO1");
        packet.push(kind);
        packet.extend(self.id);
        packet.extend(peer);
        packet.extend(self.plan);
        packet.extend(delay.to_be_bytes());
        let signature = self.key.sign(&packet);
        packet.extend_from_slice(signature.as_ref());
        self.socket
            .send_to(&packet, addr)
            .map_err(|e| format!("Discovery failed: {e}"))?;
        Ok(())
    }
    fn accept(&mut self, packet: &[u8], addr: SocketAddr, now: Instant) -> Result<(), String> {
        if packet.len() != 169 || &packet[..4] != b"MIO1" || packet[69..101] != self.plan {
            return Ok(());
        }
        let kind = packet[4];
        let sender: Key = packet[5..37].try_into().unwrap();
        if sender == self.id
            || !(packet[37..69] == self.id || (kind == HELLO && packet[37..69] == [0; 32]))
        {
            return Ok(());
        }
        if UnparsedPublicKey::new(&ED25519, sender)
            .verify(&packet[..105], &packet[105..])
            .is_err()
        {
            return Ok(());
        }
        if self.host && kind == HELLO && self.due.is_none() {
            return self.send(INVITE, &sender, addr, 0);
        }
        if (self.host && kind == READY || !self.host && kind == INVITE) && self.due.is_none() {
            if self.peers.len() < 16 || self.peers.contains_key(&sender) {
                self.peers.insert(
                    sender,
                    Peer {
                        addr,
                        seen: now,
                        ack: false,
                    },
                );
            }
        } else if self.host && kind == ACK && self.due.is_some() {
            if let Some(p) = self.peers.get_mut(&sender) {
                if p.addr == addr {
                    p.ack = true
                }
            }
        } else if !self.host
            && matches!(kind, GO | COMMIT)
            && self.chosen == Some(sender)
            && self.peers.get(&sender).is_some_and(|p| p.addr == addr)
        {
            let ms = u32::from_be_bytes(packet[101..105].try_into().unwrap());
            if kind == COMMIT {
                if let Some(due) = self.due {
                    // Commit may shorten a stale countdown, never extend one.
                    if ms <= 5000 && now < due {
                        self.committed = true;
                        self.due = Some(due.min(now + Duration::from_millis(ms.into())));
                    }
                }
            } else if (500..=5000).contains(&ms) {
                let due = now + Duration::from_millis(ms.into());
                self.due = Some(self.due.map_or(due, |d| d.min(due)));
                self.send(ACK, &sender, addr, 0)?;
            }
        }
        Ok(())
    }
    fn poll(&mut self, action: &str, selection: &str) -> Result<View, String> {
        let now = Instant::now();
        if self.opened.elapsed() > Duration::from_secs(300) {
            return Err("Session expired. Open a new group.".into());
        }
        let mut buffer = [0u8; 256];
        for _ in 0..32 {
            match self.socket.recv_from(&mut buffer) {
                Ok((n, addr)) => self.accept(&buffer[..n], addr, Instant::now())?,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.to_string()),
            }
        }
        if self.due.is_none() {
            self.peers
                .retain(|_, p| p.seen.elapsed() < Duration::from_secs(4));
        }
        if action == "join" && !self.host && self.chosen.is_none() {
            let mut keys = self.peers.keys().filter(|k| code(k) == selection);
            let key = *keys.next().ok_or("Host disappeared. Search again.")?;
            if keys.next().is_some() {
                return Err("Duplicate host code".into());
            }
            self.chosen = Some(key);
            self.last = None;
        }
        if action == "release" && self.host && self.due.is_none() {
            let roster = self.peers.keys().map(code).collect::<Vec<_>>();
            if roster.is_empty() || roster.join(",") != selection {
                return Err("The ready list changed. Review it again.".into());
            }
            self.due = Some(Instant::now() + Duration::from_secs(5));
            self.last = None;
        }
        if self.last.is_none_or(|last| {
            last.elapsed() >= Duration::from_millis(if self.due.is_some() { 150 } else { 700 })
        }) {
            if self.host {
                if let Some(due) = self.due {
                    if !self.committed
                        && self.peers.values().all(|p| p.ack)
                        && due.saturating_duration_since(Instant::now())
                            >= Duration::from_millis(500)
                    {
                        self.committed = true;
                    }
                    for (key, p) in &self.peers {
                        if self.committed {
                            self.send(
                                COMMIT,
                                key,
                                p.addr,
                                due.saturating_duration_since(Instant::now()).as_millis() as u32,
                            )?;
                        } else if !p.ack {
                            self.send(
                                GO,
                                key,
                                p.addr,
                                due.saturating_duration_since(Instant::now()).as_millis() as u32,
                            )?;
                        }
                    }
                }
            } else if self.due.is_none() {
                self.send(HELLO, &[0; 32], (GROUP, PORT).into(), 0)?;
                if let Some(key) = self.chosen {
                    let p = self
                        .peers
                        .get(&key)
                        .ok_or("Host lost. Review and reconnect.")?;
                    self.send(READY, &key, p.addr, 0)?;
                }
            }
            self.last = Some(now);
        }
        let missing = if self.host {
            self.peers.values().filter(|p| !p.ack).count()
        } else {
            0
        };
        let remaining_ms = if let Some(due) = self.due {
            let poll_now = Instant::now();
            if due.saturating_duration_since(poll_now).as_millis() == 0 && !self.committed {
                return Err("Group confirmation was incomplete. No local run started. Check the other devices.".into());
            }
            if poll_now.saturating_duration_since(due) > Duration::from_millis(150) {
                return Err("Late start. Run skipped.".into());
            }
            Some(due.saturating_duration_since(poll_now).as_millis() as u64)
        } else {
            None
        };
        Ok(View {
            code: code(&self.id),
            peers: self.peers.keys().map(code).collect(),
            chosen: self.chosen.as_ref().map(code),
            missing,
            remaining_ms,
        })
    }

    #[cfg(test)]
    fn loopback(host: bool, plan: Key) -> Result<Self, String> {
        let mut room = Self::open(false, plan)?;
        room.host = host;
        Ok(room)
    }
}

/// Cell can look for hosts without opening a control session or arming a run.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn cell_find(plan: String) -> Result<Vec<String>, String> {
    use sha2::{Digest, Sha256};
    static FINDING: Mutex<()> = Mutex::new(());
    if plan.is_empty() || plan.len() > 65536 {
        return Err("Choose a file read profile first".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = FINDING
            .try_lock()
            .map_err(|_| "Already looking for hosts".to_string())?;
        let mut room = Room::open(false, Sha256::digest(plan.as_bytes()).into())?;
        for _ in 0..24 {
            room.poll("poll", "")?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(room.poll("poll", "")?.peers)
    })
    .await
    .map_err(|e| e.to_string())?
}

static ACTIVE: Mutex<Option<Room>> = Mutex::new(None);

#[cfg_attr(feature = "gui", tauri::command)]
pub fn cell_action(
    action: String,
    selection: String,
    plan: String,
) -> Result<Option<View>, String> {
    use sha2::{Digest, Sha256};
    let mut active = ACTIVE.lock().map_err(|_| "Session unavailable")?;
    if action == "close" {
        *active = None;
        return Ok(None);
    }
    if plan.is_empty() || plan.len() > 65536 {
        return Err("Invalid group profile".into());
    }
    let digest: Key = Sha256::digest(plan.as_bytes()).into();
    if action == "host" || action == "find" {
        *active = Some(Room::open(action == "host", digest)?);
    }
    let r = active.as_mut().ok_or("Open a group first")?;
    if r.plan != digest {
        *active = None;
        return Err("Local profile changed. Review again.".into());
    }
    let view = r.poll(&action, &selection);
    if view.is_err() || view.as_ref().is_ok_and(|v| v.remaining_ms == Some(0)) {
        *active = None;
    }
    view.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    static ACTIVE_TEST_GUARD: Mutex<()> = Mutex::new(());
    fn peer_addr(r: &Room) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, r.socket.local_addr().unwrap().port()))
    }
    fn make_peer(addr: SocketAddr) -> Peer {
        Peer {
            addr,
            seen: Instant::now(),
            ack: false,
        }
    }
    #[test]
    fn no_start_from_an_unpaired_host_wrong_plan_or_tampered_message() {
        let mut client = Room::open(false, [1; 32]).unwrap();
        let other = Room::open(false, [1; 32]).unwrap();
        let local: SocketAddr = (
            Ipv4Addr::LOCALHOST,
            client.socket.local_addr().unwrap().port(),
        )
            .into();
        let receive = |k: Key, kind| {
            other.send(kind, &k, local, 5000).unwrap();
            let mut bytes = [0u8; 256];
            let (n, from) = client.socket.recv_from(&mut bytes).unwrap();
            (bytes[..n].to_vec(), from)
        };
        let (mut invite, from) = receive(client.id, INVITE);
        let (go, _) = receive(client.id, GO);
        let (foreign, _) = receive([0; 32], GO);
        let now = Instant::now();
        client.accept(&invite, from, now).unwrap();
        assert_eq!(client.peers.len(), 1);
        client.accept(&go, from, now).unwrap();
        assert!(client.due.is_none());
        client.chosen = Some(other.id);
        client.accept(&foreign, from, now).unwrap();
        assert!(client.due.is_none());
        invite[4] = GO;
        client.accept(&invite, from, now).unwrap();
        assert!(client.due.is_none());
        client.plan = [2; 32];
        client.accept(&go, from, now).unwrap();
        assert!(client.due.is_none());
        client.plan = [1; 32];
        client.accept(&go, from, now).unwrap();
        let due = client.due.unwrap();
        client
            .accept(&go, from, now + Duration::from_millis(300))
            .unwrap();
        assert_eq!(client.due, Some(due));
    }

    #[test]
    fn deadline_without_host_commit_never_releases_a_guest() {
        let mut guest = Room::open(false, [7; 32]).unwrap();
        guest.due = Some(Instant::now());
        assert!(guest.poll("poll", "").err().unwrap().contains("incomplete"));
    }

    #[test]
    fn local_pair_requires_signed_commit_and_metadata_round_trips() {
        let mut host = Room::open(false, [9; 32]).unwrap();
        let mut guest = Room::open(false, [9; 32]).unwrap();
        host.host = true; // Isolated loopback only. No multicast announcement.
        let addr = |r: &Room| {
            SocketAddr::from((Ipv4Addr::LOCALHOST, r.socket.local_addr().unwrap().port()))
        };
        let peer = |addr| Peer {
            addr,
            seen: Instant::now(),
            ack: false,
        };
        guest.chosen = Some(host.id);
        guest.peers.insert(host.id, peer(addr(&host)));
        host.peers.insert(guest.id, peer(addr(&guest)));
        assert!(host.poll("release", "not the roster").is_err());
        host.poll("release", &code(&guest.id)).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !guest.committed && Instant::now() < until {
            host.poll("poll", "").unwrap();
            if guest.due.is_none() {
                guest.last = Some(Instant::now());
            }
            guest.poll("poll", "").unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(host.committed && guest.committed);
        assert!(host.peers[&guest.id].ack);
        let identity = RunIdentity {
            host: 1,
            member: 2,
            launch_ms: 1000,
        };
        let run = crate::bench::BenchRun {
            cell: Some(identity),
            ..Default::default()
        };
        let saved = serde_json::to_string(&run).unwrap();
        let restored: crate::bench::BenchRun = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.cell, Some(identity));
        let old: crate::bench::BenchRun = serde_json::from_str("{}").unwrap();
        assert_eq!(old.cell, None);
    }

    #[test]
    fn stale_or_changed_session_cannot_start() {
        let mut room = Room::open(false, [1; 32]).unwrap();
        room.host = true;
        assert!(room.poll("release", "").is_err());
        room.opened = Instant::now() - Duration::from_secs(301);
        assert!(room.poll("poll", "").is_err());
    }

    // Start the two roles on the same isolated LAN. This exercises the desktop
    // command itself without submitting I/O, opening a file or accepting paths.
    #[test]
    #[ignore = "requires a second local guest and explicit host or join role"]
    fn paired_discovery() {
        let role = std::env::var("MAPIO_CELL_TEST_ROLE").unwrap();
        assert!(role == "host" || role == "find");
        let mut action = role.clone();
        let mut selection = String::new();
        let start = Instant::now();
        #[cfg(feature = "gui")]
        let discovered = if role == "find" {
            let peers = tauri::async_runtime::block_on(cell_find("synthetic matching plan".into()))
                .unwrap();
            assert_eq!(peers.len(), 1);
            println!("Cell found one host before local review");
            peers
        } else {
            Vec::new()
        };
        let mut triggered = false;
        let mut ack = false;
        while start.elapsed() < Duration::from_secs(45) {
            let view = cell_action(
                action.clone(),
                selection.clone(),
                "synthetic matching plan".into(),
            )
            .unwrap()
            .unwrap();
            action = "poll".into();
            if !triggered && view.peers.len() == 1 {
                action = if role == "host" { "release" } else { "join" }.into();
                #[cfg(feature = "gui")]
                if role == "find" {
                    assert_eq!(discovered, view.peers);
                }
                selection = view.peers[0].clone();
                println!("Matched one peer on {role}");
                triggered = true;
            }
            if let Some(ms) = view.remaining_ms {
                if view.missing == 0 {
                    ack = true;
                }
                if ms == 0 {
                    assert!(triggered && ack);
                    println!(
                        "READY {role} {}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_millis()
                    );
                    assert!(cell_action(
                        "poll".into(),
                        String::new(),
                        "synthetic matching plan".into()
                    )
                    .is_err());
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        panic!("No matching peer or countdown");
    }

    #[test]
    fn mismatched_profile_packets_and_plan_change_are_refused() {
        let mut host = Room::loopback(true, [11; 32]).unwrap();
        let mut guest = Room::loopback(false, [22; 32]).unwrap();
        let host_addr = peer_addr(&host);
        let guest_addr = peer_addr(&guest);
        guest.send(HELLO, &[0; 32], host_addr, 0).unwrap();
        let mut buf = [0u8; 256];
        let (n, from) = host.socket.recv_from(&mut buf).unwrap();
        host.accept(&buf[..n], from, Instant::now()).unwrap();
        assert_eq!(host.peers.len(), 0);
        host.send(INVITE, &guest.id, guest_addr, 0).unwrap();
        let (n2, from2) = guest.socket.recv_from(&mut buf).unwrap();
        guest.accept(&buf[..n2], from2, Instant::now()).unwrap();
        assert!(guest.peers.is_empty());

        let _guard = ACTIVE_TEST_GUARD.lock().unwrap();
        let _ = cell_action("close".into(), String::new(), String::new());
        cell_action("find".into(), String::new(), "plan-a".into()).unwrap();
        let err = cell_action("poll".into(), String::new(), "plan-b".into())
            .err()
            .unwrap();
        assert!(err.contains("Local profile changed"));
        assert!(cell_action("poll".into(), String::new(), "plan-a".into()).is_err());
    }

    #[test]
    fn disconnect_before_ack_aborts_host_and_acknowledged_peers() {
        let mut host = Room::loopback(true, [31; 32]).unwrap();
        let peer_a = Room::loopback(false, [31; 32]).unwrap();
        let peer_b = Room::loopback(false, [31; 32]).unwrap();
        host.peers.insert(peer_a.id, make_peer(peer_addr(&peer_a)));
        host.peers.insert(peer_b.id, make_peer(peer_addr(&peer_b)));
        host.peers.get_mut(&peer_a.id).unwrap().ack = true;
        host.due = Some(Instant::now() - Duration::from_millis(1));
        let err = host.poll("poll", "").err().unwrap();
        assert!(err.contains("incomplete"));
        assert!(!host.committed);
    }

    #[test]
    fn disconnect_after_ack_and_lost_signed_commit_never_starts_guest() {
        let mut host = Room::loopback(true, [32; 32]).unwrap();
        let mut guest = Room::loopback(false, [32; 32]).unwrap();
        guest.chosen = Some(host.id);
        guest.peers.insert(host.id, make_peer(peer_addr(&host)));
        host.peers.insert(guest.id, make_peer(peer_addr(&guest)));

        host.poll("release", &code(&guest.id)).unwrap();
        host.poll("poll", "").unwrap();
        guest.last = Some(Instant::now());
        guest.poll("poll", "").unwrap();
        assert!(guest.due.is_some());
        assert!(!guest.committed);

        guest.due = Some(Instant::now() - Duration::from_millis(1));
        let err = guest.poll("poll", "").err().unwrap();
        assert!(err.contains("incomplete"));
        assert!(!guest.committed);
    }

    #[test]
    fn stale_session_and_lost_host_disconnect_fail_closed() {
        let mut room = Room::loopback(true, [41; 32]).unwrap();
        room.opened = Instant::now() - Duration::from_secs(301);
        assert!(room
            .poll("poll", "")
            .err()
            .unwrap()
            .contains("Session expired"));

        let mut guest = Room::loopback(false, [42; 32]).unwrap();
        let host = Room::loopback(true, [42; 32]).unwrap();
        guest.chosen = Some(host.id);
        guest.peers.insert(
            host.id,
            Peer {
                addr: peer_addr(&host),
                seen: Instant::now() - Duration::from_secs(5),
                ack: false,
            },
        );
        let err = guest.poll("poll", "").err().unwrap();
        assert!(err.contains("Host lost"));
    }

    #[test]
    fn changed_roster_before_release_is_refused() {
        let mut host = Room::loopback(true, [51; 32]).unwrap();
        let peer_a = Room::loopback(false, [51; 32]).unwrap();
        let peer_b = Room::loopback(false, [51; 32]).unwrap();
        host.peers.insert(peer_a.id, make_peer(peer_addr(&peer_a)));
        let roster_snapshot = code(&peer_a.id);
        host.peers.insert(peer_b.id, make_peer(peer_addr(&peer_b)));
        let err = host.poll("release", &roster_snapshot).err().unwrap();
        assert!(err.contains("ready list changed"));
        assert!(host.due.is_none());
    }

    #[test]
    fn late_packets_out_of_bounds_delay_and_post_deadline_poll_fail_closed() {
        let mut guest = Room::loopback(false, [61; 32]).unwrap();
        let host = Room::loopback(true, [61; 32]).unwrap();
        let host_addr = peer_addr(&host);
        let guest_addr = peer_addr(&guest);
        guest.chosen = Some(host.id);
        guest.peers.insert(host.id, make_peer(host_addr));

        let mut buf = [0u8; 256];
        for (kind, delay) in [(COMMIT, 1000), (GO, 499), (GO, 5001)] {
            host.send(kind, &guest.id, guest_addr, delay).unwrap();
            let (n, from) = guest.socket.recv_from(&mut buf).unwrap();
            guest.accept(&buf[..n], from, Instant::now()).unwrap();
            assert!(guest.due.is_none());
            assert!(!guest.committed);
        }

        guest.due = Some(Instant::now() - Duration::from_millis(160));
        guest.committed = true;
        let err = guest.poll("poll", "").err().unwrap();
        assert!(err.contains("Late start"));
    }

    #[test]
    fn duplicate_release_and_post_completion_duplicate_start_cannot_restart() {
        let mut host = Room::loopback(true, [71; 32]).unwrap();
        let guest = Room::loopback(false, [71; 32]).unwrap();
        host.peers.insert(guest.id, make_peer(peer_addr(&guest)));
        let roster = code(&guest.id);
        host.poll("release", &roster).unwrap();
        let first_due = host.due.unwrap();
        std::thread::sleep(Duration::from_millis(15));
        host.poll("release", &roster).unwrap();
        assert_eq!(host.due, Some(first_due));

        let _guard = ACTIVE_TEST_GUARD.lock().unwrap();
        let _ = cell_action("close".into(), String::new(), String::new());
        cell_action("find".into(), String::new(), "plan-dup".into()).unwrap();
        {
            let mut active = ACTIVE.lock().unwrap();
            let r = active.as_mut().unwrap();
            r.committed = true;
            r.due = Some(Instant::now() - Duration::from_millis(5));
        }
        let launched = cell_action("poll".into(), String::new(), "plan-dup".into())
            .unwrap()
            .unwrap();
        assert_eq!(launched.remaining_ms, Some(0));
        let dup_err = cell_action("poll".into(), String::new(), "plan-dup".into())
            .err()
            .unwrap();
        assert!(dup_err.contains("Open a group first"));
    }

    #[test]
    fn close_cancellation_clears_session_and_rejects_further_polls() {
        let _guard = ACTIVE_TEST_GUARD.lock().unwrap();
        let _ = cell_action("close".into(), String::new(), String::new());
        let view = cell_action("find".into(), String::new(), "plan-cancel".into())
            .unwrap()
            .unwrap();
        assert_eq!(view.code.len(), 12);
        assert!(cell_action("close".into(), String::new(), String::new())
            .unwrap()
            .is_none());
        let err = cell_action("poll".into(), String::new(), "plan-cancel".into())
            .err()
            .unwrap();
        assert!(err.contains("Open a group first"));
    }
}
