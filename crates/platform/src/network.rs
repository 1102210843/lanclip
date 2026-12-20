//! Startup network diagnostics and OS settings helpers.

use std::net::Ipv4Addr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanInterface {
    pub name: String,
    pub address: String,
    /// Subnet-directed IPv4 broadcast address, when the interface exposes a usable netmask.
    pub broadcast: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirewallReport {
    /// ok, info, warn or unknown.
    pub status: String,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkReport {
    pub lan_interfaces: Vec<LanInterface>,
    pub firewall: Option<FirewallReport>,
}

/// Collects the local network facts LanClip can verify without sending LAN traffic.
/// The desktop runtime separately reports whether the TCP listener and mDNS service started.
pub fn inspect() -> NetworkReport {
    NetworkReport {
        lan_interfaces: lan_interfaces(),
        firewall: platform_firewall(),
    }
}

pub fn lan_interfaces() -> Vec<LanInterface> {
    let mut interfaces = Vec::new();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if interface.is_loopback() || interface.addr.is_link_local() {
            continue;
        }
        let name = interface.name.to_lowercase();
        const VIRTUAL_PREFIXES: &[&str] = &[
            "utun", "gif", "stf", "awdl", "llw", "ap", "vmenet", "vmnet", "vboxnet", "bridge",
            "docker", "veth", "virbr", "tun", "tap",
        ];
        const VIRTUAL_MARKERS: &[&str] = &[
            "virtual",
            "vethernet",
            "vmware",
            "parallels",
            "tailscale",
            "zerotier",
            "hyper-v",
        ];
        if VIRTUAL_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
            || VIRTUAL_MARKERS.iter().any(|marker| name.contains(marker))
        {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = interface.addr else {
            continue;
        };
        if !is_usable_lan_ipv4(v4.ip) {
            continue;
        }
        let mask = u32::from(v4.netmask);
        let broadcast = v4
            .broadcast
            .map(|address| address.to_string())
            .or_else(|| (mask != 0).then(|| Ipv4Addr::from(u32::from(v4.ip) | !mask).to_string()));
        interfaces.push(LanInterface {
            name: interface.name,
            address: v4.ip.to_string(),
            broadcast,
        });
    }
    interfaces.sort_by(|a, b| a.name.cmp(&b.name).then(a.address.cmp(&b.address)));
    interfaces.dedup();
    interfaces
}

fn is_usable_lan_ipv4(address: Ipv4Addr) -> bool {
    !address.is_loopback()
        && !address.is_link_local()
        && !address.is_unspecified()
        && !address.is_broadcast()
        && !address.is_multicast()
}

#[cfg(windows)]
fn platform_firewall() -> Option<FirewallReport> {
    Some(windows_firewall())
}

#[cfg(not(windows))]
fn platform_firewall() -> Option<FirewallReport> {
    None
}

#[cfg(windows)]
fn windows_firewall() -> FirewallReport {
    let script = r#"$p=@(Get-NetFirewallProfile -PolicyStore ActiveStore -ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ Name=[string]$_.Name; Enabled=[bool]$_.Enabled } }); $n=@(Get-NetConnectionProfile -ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ Name=[string]$_.Name; NetworkCategory=[string]$_.NetworkCategory } }); [pscustomobject]@{ profiles=$p; networks=$n } | ConvertTo-Json -Depth 4 -Compress"#;
    let unknown = || {
        FirewallReport {
        status: "unknown".into(),
        summary: "无法读取 Windows 防火墙状态；首次启动会自动请求网络访问，如已拒绝请在 Windows 安全中心允许 LanClip 通过专用网络。".into(),
    }
    };
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output();
    let Ok(output) = output else {
        return unknown();
    };
    if !output.status.success() {
        return unknown();
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return unknown();
    };
    let profiles = value
        .get("profiles")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let networks = value
        .get("networks")
        .and_then(|n| n.as_array())
        .cloned()
        .unwrap_or_default();
    if profiles.is_empty() {
        return unknown();
    }
    let private_enabled = profiles.iter().any(|profile| {
        profile
            .get("Name")
            .and_then(|v| v.as_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("Private"))
            && profile
                .get("Enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
    });
    let any_enabled = profiles.iter().any(|profile| {
        profile
            .get("Enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    });
    let public_network = networks.iter().any(|network| {
        network
            .get("NetworkCategory")
            .and_then(|v| v.as_str())
            .is_some_and(|category| category.eq_ignore_ascii_case("Public"))
    });
    if !any_enabled {
        return FirewallReport {
            status: "ok".into(),
            summary: "Windows 防火墙当前未启用。".into(),
        };
    }
    if public_network {
        return FirewallReport {
            status: "warn".into(),
            summary: "当前网络被 Windows 识别为“公用”。请将网络配置文件改为“专用”，并允许 LanClip 通过专用网络防火墙。".into(),
        };
    }
    if private_enabled {
        FirewallReport {
            status: "info".into(),
            summary: "Windows 防火墙已启用。应用启动时已请求专用网络访问；如未出现授权提示或曾拒绝，请在 Windows 安全中心允许 LanClip 通过专用网络。".into(),
        }
    } else {
        FirewallReport {
            status: "info".into(),
            summary: "未找到启用的“专用”防火墙配置；当前网络可能使用域配置。若无法发现设备，请允许 LanClip 通过防火墙。".into(),
        }
    }
}

/// Opens the page where the user can grant local-network access. The app triggers the system
/// prompt at startup by opening its listener and mDNS sockets; this helper is for a prior denial.
#[allow(clippy::needless_return)]
pub fn open_network_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let url = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork";
        let status = std::process::Command::new("open")
            .arg(url)
            .status()
            .map_err(|e| format!("无法打开系统设置：{e}"))?;
        if status.success() {
            return Ok(());
        }
        let fallback = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.network")
            .status();
        return fallback
            .map_err(|e| format!("无法打开系统设置：{e}"))
            .and_then(|s| {
                if s.success() {
                    Ok(())
                } else {
                    Err("无法打开系统设置".into())
                }
            });
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "start", "", "windowsdefender://network"])
            .status()
            .map_err(|e| format!("无法打开 Windows 安全中心：{e}"))?;
        if status.success() {
            return Ok(());
        }
        return Err("无法打开 Windows 安全中心".into());
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        Err("当前平台没有可用的网络设置入口".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_local_and_loopback_are_not_lan_candidates() {
        assert!(!is_usable_lan_ipv4(Ipv4Addr::LOCALHOST));
        assert!(!is_usable_lan_ipv4(Ipv4Addr::new(169, 254, 1, 2)));
        assert!(is_usable_lan_ipv4(Ipv4Addr::new(192, 168, 1, 20)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalNetworkPermission {
    NotApplicable,
    Requesting,
    Allowed,
    DeniedOrUnavailable,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn lanclip_request_local_network_permission();
    fn lanclip_local_network_permission_status() -> i32;
}

/// Triggers the macOS Local Network privacy prompt with a Network.framework NWBrowser.
/// Raw BSD sockets used by the mDNS implementation do not reliably trigger the TCC prompt.
pub fn request_local_network_permission() {
    #[cfg(target_os = "macos")]
    unsafe {
        lanclip_request_local_network_permission();
    }
}

/// macOS only. A waiting/failed NWBrowser state is reported as denied or unavailable.
#[allow(clippy::needless_return)]
pub fn local_network_permission_status() -> LocalNetworkPermission {
    #[cfg(target_os = "macos")]
    {
        return match unsafe { lanclip_local_network_permission_status() } {
            1 => LocalNetworkPermission::Allowed,
            2 => LocalNetworkPermission::DeniedOrUnavailable,
            _ => LocalNetworkPermission::Requesting,
        };
    }
    #[cfg(not(target_os = "macos"))]
    {
        LocalNetworkPermission::NotApplicable
    }
}
