use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

pub const SERVICE_TYPE: &str = "_lanclip._tcp.local.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredService {
    pub fullname: String,
    pub name: String,
    pub endpoints: Vec<String>,
    pub protocol: u16,
}

#[derive(Clone, Debug)]
pub enum DiscoveryEvent {
    Found(DiscoveredService),
    Lost(String),
}

/// Advertises this device without its stable identity and browses for LanClip peers.
pub struct Discovery {
    daemon: ServiceDaemon,
    pub events: Receiver<DiscoveryEvent>,
    _thread: thread::JoinHandle<()>,
}

impl Discovery {
    pub fn start(device_name: &str, port: u16) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| format!("无法启动 mDNS：{e}"))?;
        let browser = daemon
            .browse(SERVICE_TYPE)
            .map_err(|e| format!("无法浏览局域网设备：{e}"))?;
        let suffix: String = (0..4)
            .map(|_| format!("{:02x}", rand::random::<u8>()))
            .collect();
        let instance = format!("lanclip-{suffix}");
        let host = format!("{instance}.local.");
        let display: String = device_name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let properties = [("v", "1"), ("name", display.as_str())];
        let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", port, &properties[..])
            .map_err(|e| format!("无法创建 mDNS 服务：{e}"))?
            .enable_addr_auto();
        daemon
            .register(info)
            .map_err(|e| format!("无法注册 mDNS 服务：{e}"))?;
        let (tx, rx): (Sender<DiscoveryEvent>, Receiver<DiscoveryEvent>) = mpsc::channel();
        let worker = thread::spawn(move || {
            while let Ok(event) = browser.recv() {
                match event {
                    ServiceEvent::ServiceResolved(resolved) => {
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
                        let _ = tx.send(DiscoveryEvent::Found(DiscoveredService {
                            fullname: resolved.fullname.clone(),
                            name,
                            endpoints,
                            protocol,
                        }));
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => {
                        let _ = tx.send(DiscoveryEvent::Lost(fullname));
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

/// Non-loopback interface addresses used for the manually entered IP:port fallback.
pub fn local_endpoints(port: u16) -> Vec<String> {
    let mut out = HashSet::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for interface in interfaces {
            if interface.is_loopback() {
                continue;
            }
            let ip = interface.ip();
            if matches!(ip, IpAddr::V4(v4) if v4.is_link_local()) {
                continue;
            }
            out.insert(SocketAddr::new(ip, port).to_string());
        }
    }
    let mut list: Vec<String> = out.into_iter().collect();
    list.sort();
    list
}
