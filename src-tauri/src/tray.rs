use lanclip_core::progress::{TransferDirection, TransferPhase};
use lanclip_platform::tray_icon::{render, TrayIconState};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    AppHandle, Manager,
};

use crate::{
    runtime::RuntimeHandle,
    snapshot::{AppSnapshot, UiCommand},
};

#[allow(deprecated)]
pub fn create(app: &AppHandle, snapshot: &AppSnapshot) -> tauri::Result<()> {
    let image = icon_image(snapshot);
    let menu = build_menu(app, snapshot)?;
    tauri::tray::TrayIconBuilder::with_id("main")
        .icon(image)
        .icon_as_template(cfg!(target_os = "macos"))
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip(tooltip(snapshot))
        .on_menu_event(|app, event| handle_menu_event(app, event.id().as_ref()))
        .build(app)?;
    update_visual(app, snapshot);
    Ok(())
}

pub fn update(app: &AppHandle, snapshot: &AppSnapshot) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    if let Ok(menu) = build_menu(app, snapshot) {
        let _ = tray.set_menu(Some(menu));
    }
    // `set_icon` drops the template flag on macOS, which makes the black glyph
    // nearly invisible in a dark menu bar. This API keeps it a live template.
    let _ = tray.set_icon_templated(Some(icon_image(snapshot)));
    let _ = tray.set_tooltip(Some(tooltip(snapshot)));
    update_visual(app, snapshot);
}

fn update_visual(_app: &AppHandle, snapshot: &AppSnapshot) {
    #[cfg(target_os = "macos")]
    {
        if let Some(tray) = _app.tray_by_id("main") {
            let title = mac_title(snapshot);
            let _ = tray.set_title(title.as_deref());
        }
    }
}

fn icon_state(snapshot: &AppSnapshot) -> TrayIconState {
    if snapshot.paused {
        TrayIconState::Paused
    } else if snapshot.progress.active_count > 0 {
        TrayIconState::Transfer {
            percent: snapshot.progress.percent,
        }
    } else {
        TrayIconState::Idle
    }
}

fn icon_image(snapshot: &AppSnapshot) -> tauri::image::Image<'static> {
    let icon = render(icon_state(snapshot), cfg!(target_os = "macos"));
    tauri::image::Image::new_owned(icon.rgba, icon.width, icon.height)
}

fn mac_title(snapshot: &AppSnapshot) -> Option<String> {
    if snapshot.paused {
        return Some("已暂停".into());
    }
    let summary = &snapshot.progress;
    if summary.active_count == 0 {
        return None;
    }
    let Some(percent) = summary.percent else {
        return Some("准备中".into());
    };
    let all_send = snapshot
        .transfers
        .iter()
        .all(|t| t.direction == TransferDirection::Send);
    let all_receive = snapshot
        .transfers
        .iter()
        .all(|t| t.direction == TransferDirection::Receive);
    let arrow = if all_send {
        "↑ "
    } else if all_receive {
        "↓ "
    } else {
        ""
    };
    Some(format!("{arrow}{percent}%"))
}

fn tooltip(snapshot: &AppSnapshot) -> String {
    if snapshot.paused {
        return "LanClip · 自动同步已暂停".into();
    }
    if snapshot.progress.active_count > 0 {
        let summary = &snapshot.progress;
        if let Some(percent) = summary.percent {
            return format!(
                "LanClip · {} 个传输 · {percent}% · {} / {}",
                summary.active_count,
                format_bytes(summary.bytes_done),
                format_bytes(summary.bytes_total)
            );
        }
        return format!(
            "LanClip · {} 个文件传输准备中",
            snapshot.progress.active_count
        );
    }
    let online = snapshot.peers.iter().filter(|p| p.online).count();
    if online > 0 {
        format!("LanClip · 已连接 {online} 台设备")
    } else {
        "LanClip · 等待配对或连接".into()
    }
}

fn transfer_label(
    snapshot: &AppSnapshot,
    transfer: &lanclip_core::progress::TransferView,
) -> String {
    let direction = match transfer.direction {
        TransferDirection::Send => "发送给",
        TransferDirection::Receive => "接收自",
    };
    let progress = match transfer.phase {
        TransferPhase::Preparing => "准备中".to_string(),
        _ => match transfer.percent() {
            Some(value) => format!("{value}%"),
            None => "准备中".into(),
        },
    };
    let _ = snapshot;
    format!(
        "取消 · {direction} {} · {progress} · {} / {} · {}/{} 个文件",
        transfer.peer_name,
        format_bytes(transfer.bytes_done),
        format_bytes(transfer.bytes_total),
        transfer.files_done,
        transfer.files_total
    )
}

fn build_menu(app: &AppHandle, snapshot: &AppSnapshot) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    let heading = if snapshot.paused {
        "LanClip · 自动同步已暂停".to_string()
    } else if snapshot.progress.active_count > 0 {
        let summary = &snapshot.progress;
        match summary.percent {
            Some(value) => format!(
                "正在传输 {} 项 · {value}% · {} / {}",
                summary.active_count,
                format_bytes(summary.bytes_done),
                format_bytes(summary.bytes_total)
            ),
            None => format!("正在准备 {} 个文件传输", summary.active_count),
        }
    } else {
        let online = snapshot.peers.iter().filter(|p| p.online).count();
        if online > 0 {
            format!("LanClip · 已连接 {online} 台设备")
        } else {
            "LanClip · 等待配对或连接".into()
        }
    };
    let heading_item = MenuItem::with_id(app, "status", &heading, false, None::<&str>)?;
    menu.append(&heading_item)?;
    for transfer in &snapshot.transfers {
        let label = transfer_label(snapshot, transfer);
        let item = MenuItem::with_id(
            app,
            format!("cancel:{}", transfer.id),
            label,
            true,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }
    if !snapshot.transfers.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    let toggle_label = if snapshot.paused {
        "继续自动同步"
    } else {
        "暂停自动同步"
    };
    let toggle = MenuItem::with_id(app, "toggle", toggle_label, true, None::<&str>)?;
    menu.append(&toggle)?;
    for peer in snapshot
        .peers
        .iter()
        .filter(|peer| peer.online && peer.enabled)
    {
        let item = MenuItem::with_id(
            app,
            format!("send:{}", peer.id),
            format!("发送当前剪贴板到 {}", peer.name),
            true,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }
    let open = MenuItem::with_id(app, "open", "打开 LanClip", true, None::<&str>)?;
    let inbox = MenuItem::with_id(app, "inbox", "打开收件箱", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 LanClip", true, None::<&str>)?;
    menu.append(&open)?;
    menu.append(&inbox)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&quit)?;
    Ok(menu)
}

fn handle_menu_event(app: &AppHandle, id: &str) {
    if id == "open" {
        show_main(app);
        return;
    }
    if id == "quit" {
        app.exit(0);
        return;
    }
    let Some(handle) = app.try_state::<RuntimeHandle>() else {
        return;
    };
    if id == "toggle" {
        let paused = handle.snapshot().paused;
        handle.notify(UiCommand::SetPaused { paused: !paused });
    } else if id == "inbox" {
        handle.notify(UiCommand::OpenInbox);
    } else if let Some(peer) = id.strip_prefix("send:") {
        handle.notify(UiCommand::SendCurrent {
            peer: peer.to_string(),
        });
    } else if let Some(transfer) = id.strip_prefix("cancel:") {
        handle.notify(UiCommand::CancelTransfer {
            id: transfer.to_string(),
        });
    }
}

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB {
        format!("{bytes} B")
    } else if bytes < KIB * KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else if bytes < KIB * KIB * KIB {
        format!("{:.1} MiB", bytes as f64 / (KIB * KIB) as f64)
    } else {
        format!("{:.2} GiB", bytes as f64 / (KIB * KIB * KIB) as f64)
    }
}
