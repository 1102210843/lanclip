use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

pub const SERVICE_TYPE: &str = "_lanclip._tcp.local.";
pub const BROADCAST_PORT: u16 = 45874;
const BROADCAST_VERSION: u8 = 1;
const BROADCAST_INTERVAL: Duration = Duration::from_secs(3);
const BROADCAST_TTL: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiscoverySource {
    Mdns,
    Broadcast,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredService {
    pub fullname: String,
    pub name: String,
    pub endpoints: Vec<String>,
    pub protocol: u16,
    pub source: DiscoverySource,
}

#[derive(Clone, Debug)]
pub enum DiscoveryEvent {
    Found(DiscoveredService),
    Lost {
        fullname: String,
        source: DiscoverySource,
    },
}

/// Advertises this device without its stable identity and browses for LanClip peers.
pub struct Discovery {
    daemon: ServiceDaemon,
    pub events: Receiver<DiscoveryEvent>,
    _thread: thread::JoinHandle<()>,
}

pub fn new_instance_name() -> String {
    format!("lanclip-{:08x}", rand::random::<u32>())
}

impl Discovery {
    pub fn start(device_name: &str, port: u16) -> Result<Self, String> {
        Self::start_with_instance(device_name, port, &new_instance_name())
    }

    pub fn start_with_instance(
        device_name: &str,
        port: u16,
        instance: &str,
    ) -> Result<Self, String> {
        if !valid_instance(instance) {
            return Err("无效的 mDNS 实例名".into());
        }
        let daemon = ServiceDaemon::new().map_err(|e| format!("无法启动 mDNS：{e}"))?;
        let browser = daemon
            .browse(SERVICE_TYPE)
            .map_err(|e| format!("无法浏览局域网设备：{e}"))?;
        let host = format!("{instance}.local.");
        let display = clean_display_name(device_name);
        let protocol = lanclip_core::PROTOCOL_VERSION.to_string();
        let properties = [("v", protocol.as_str()), ("name", display.as_str())];
        let addresses = crate::network::lan_interfaces()
            .into_iter()
            .map(|interface| interface.address)
            .collect::<Vec<_>>()
            .join(",");
        let mut info = ServiceInfo::new(
            SERVICE_TYPE,
            instance,
            &host,
            addresses.as_str(),
            port,
            &properties[..],
        )
        .map_err(|e| format!("无法创建 mDNS 服务：{e}"))?;
        if addresses.is_empty() {
            info = info.enable_addr_auto();
        }
        daemon
            .register(info)
            .map_err(|e| format!("无法注册 mDNS 服务：{e}"))?;
        let own_fullname = format!("{instance}.{SERVICE_TYPE}");
        let (tx, rx): (Sender<DiscoveryEvent>, Receiver<DiscoveryEvent>) = mpsc::channel();
        let worker = thread::spawn(move || {
            while let Ok(event) = browser.recv() {
                match event {
                    ServiceEvent::ServiceResolved(resolved) => {
                        if resolved.fullname == own_fullname {
                            continue;
                        }
                        let protocol = resolved
                            .txt_properties
                            .get_property_val_str("v")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        let name = resolved
                            .txt_properties
                            .get_property_val_str("name")
                            .unwrap_or("LanClip device")
                            .to_string();
                        let mut endpoints: Vec<String> = resolved
                            .addresses
                            .iter()
                            .map(|ip| SocketAddr::new(ip.to_ip_addr(), resolved.port).to_string())
                            .collect();
                        endpoints.sort();
                        endpoints.dedup();
                        if tx
                            .send(DiscoveryEvent::Found(DiscoveredService {
                                fullname: resolved.fullname.clone(),
                                name,
                                endpoints,
                                protocol,
                                source: DiscoverySource::Mdns,
                            }))
                            .is_err()
                        {
                            break;
                        }
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => {
                        if tx
                            .send(DiscoveryEvent::Lost {
                                fullname,
                                source: DiscoverySource::Mdns,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        });
        Ok(Self {
            daemon,
            events: rx,
            _thread: worker,
        })
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

fn valid_instance(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn clean_display_name(device_name: &str) -> String {
    let display: String = device_name
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    let trimmed = display.trim();
    if trimmed.is_empty() {
        "LanClip device".into()
    } else {
        trimmed.to_string()
    }
}

#[derive(Serialize, Deserialize)]
struct BroadcastAnnouncement {
    v: u8,
    instance: String,
    name: String,
    port: u16,
    protocol: u16,
}

/// UDP broadcast fallback for networks where multicast / mDNS is filtered.
/// A fixed LAN UDP port is used; one instance is expected per device.
pub struct BroadcastDiscovery {
    pub events: Receiver<DiscoveryEvent>,
    _thread: thread::JoinHandle<()>,
}

impl BroadcastDiscovery {
    pub fn start(device_name: &str, port: u16) -> Result<Self, String> {
        Self::start_with_instance(device_name, port, &new_instance_name())
    }

    pub fn start_with_instance(
        device_name: &str,
        port: u16,
        instance: &str,
    ) -> Result<Self, String> {
        if !valid_instance(instance) {
            return Err("无效的广播发现实例名".into());
        }
        let socket = UdpSocket::bind(("0.0.0.0", BROADCAST_PORT))
            .map_err(|e| format!("无法监听局域网广播发现端口：{e}"))?;
        socket
            .set_broadcast(true)
            .map_err(|e| format!("无法启用局域网广播：{e}"))?;
        let _ = socket.set_read_timeout(Some(Duration::from_millis(400)));
        let announcement = BroadcastAnnouncement {
            v: BROADCAST_VERSION,
            instance: instance.to_string(),
            name: clean_display_name(device_name),
            port,
            protocol: lanclip_core::PROTOCOL_VERSION,
        };
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || broadcast_loop(socket, announcement, tx));
        Ok(Self {
            events: rx,
            _thread: worker,
        })
    }
}

fn broadcast_loop(
    socket: UdpSocket,
    announcement: BroadcastAnnouncement,
    tx: Sender<DiscoveryEvent>,
) {
    let mut targets: HashSet<SocketAddrV4> = HashSet::new();
    targets.insert(SocketAddrV4::new(Ipv4Addr::BROADCAST, BROADCAST_PORT));
    for interface in crate::network::lan_interfaces() {
        if let Some(broadcast) = interface
            .broadcast
            .and_then(|value| value.parse::<Ipv4Addr>().ok())
        {
            targets.insert(SocketAddrV4::new(broadcast, BROADCAST_PORT));
        }
    }
    let packet = match serde_json::to_vec(&announcement) {
        Ok(value) if value.len() <= 1400 => value,
        _ => return,
    };
    let mut seen: HashMap<String, (DiscoveredService, Instant)> = HashMap::new();
    let mut last_announce = Instant::now() - BROADCAST_INTERVAL;
    let mut buffer = [0u8; 2048];
    loop {
        if last_announce.elapsed() >= BROADCAST_INTERVAL {
            for target in &targets {
                let _ = socket.send_to(&packet, target);
            }
            last_announce = Instant::now();
        }
        match socket.recv_from(&mut buffer) {
            Ok((length, source)) => {
                if let Some(service) =
                    decode_broadcast(&buffer[..length], &announcement.instance, source)
                {
                    let fullname = service.fullname.clone();
                    let changed = seen.get(&fullname).is_none_or(|(old, _)| {
                        old.endpoints != service.endpoints
                            || old.name != service.name
                            || old.protocol != service.protocol
                    });
                    if changed && tx.send(DiscoveryEvent::Found(service.clone())).is_err() {
                        return;
                    }
                    seen.insert(fullname, (service, Instant::now()));
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => {}
        }
        let expired: Vec<String> = seen
            .iter()
            .filter(|(_, (_, last))| last.elapsed() > BROADCAST_TTL)
            .map(|(name, _)| name.clone())
            .collect();
        for fullname in expired {
            seen.remove(&fullname);
            if tx
                .send(DiscoveryEvent::Lost {
                    fullname,
                    source: DiscoverySource::Broadcast,
                })
                .is_err()
            {
                return;
            }
        }
    }
}

fn decode_broadcast(
    packet: &[u8],
    self_instance: &str,
    source: SocketAddr,
) -> Option<DiscoveredService> {
    let announcement: BroadcastAnnouncement = serde_json::from_slice(packet).ok()?;
    if announcement.v != BROADCAST_VERSION
        || announcement.port == 0
        || announcement.instance == self_instance
        || !valid_instance(&announcement.instance)
    {
        return None;
    }
    Some(DiscoveredService {
        fullname: format!("{}.{}", announcement.instance, SERVICE_TYPE),
        name: clean_display_name(&announcement.name),
        endpoints: vec![SocketAddr::new(source.ip(), announcement.port).to_string()],
        protocol: announcement.protocol,
        source: DiscoverySource::Broadcast,
    })
}

/// Non-loopback interface addresses used for the manually entered IP:port fallback.
pub fn local_endpoints(port: u16) -> Vec<String> {
    // Reuse the network check's interface filter: don't advertise VPN, VM or bridge
    // addresses as the address a user should type on the other device.
    let mut list: Vec<String> = crate::network::lan_interfaces()
        .into_iter()
        .filter_map(|interface| {
            let ip = interface.address.parse::<IpAddr>().ok()?;
            Some(SocketAddr::new(ip, port).to_string())
        })
        .collect();
    list.sort();
    list.dedup();
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_packet_is_validated_and_uses_source_ip() {
        let announcement = BroadcastAnnouncement {
            v: 1,
            instance: "lanclip-abc12345".into(),
            name: " Office \nPC ".into(),
            port: 45873,
            protocol: lanclip_core::PROTOCOL_VERSION,
        };
        let packet = serde_json::to_vec(&announcement).unwrap();
        let source: SocketAddr = "192.168.3.24:50000".parse().unwrap();
        let service = decode_broadcast(&packet, "lanclip-local", source).unwrap();
        assert_eq!(service.fullname, "lanclip-abc12345._lanclip._tcp.local.");
        assert_eq!(service.name, "Office PC");
        assert_eq!(service.endpoints, vec!["192.168.3.24:45873"]);
        assert_eq!(service.source, DiscoverySource::Broadcast);
        assert!(decode_broadcast(&packet, "lanclip-abc12345", source).is_none());
        assert!(decode_broadcast(b"not json", "lanclip-local", source).is_none());
    }
}
