//! Small raster tray icons generated in-process; no network or font dependency.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaIcon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayIconState {
    Idle,
    Paused,
    Transfer { percent: Option<u8> },
    Error,
}

const SIZE: u32 = 64;

pub fn render(state: TrayIconState, template: bool) -> RgbaIcon {
    let mut icon = RgbaIcon {
        width: SIZE,
        height: SIZE,
        rgba: vec![0; (SIZE * SIZE * 4) as usize],
    };
    let ink = if template { [0, 0, 0] } else { [47, 124, 246] };
    match state {
        TrayIconState::Transfer { percent } => draw_transfer(&mut icon, percent, template, ink),
        TrayIconState::Idle => draw_idle(&mut icon, ink),
        TrayIconState::Paused => draw_paused(&mut icon, ink),
        TrayIconState::Error => draw_error(&mut icon, ink),
    }
    icon
}

fn draw_transfer(icon: &mut RgbaIcon, percent: Option<u8>, template: bool, ink: [u8; 3]) {
    let track = if template {
        [0, 0, 0, 72]
    } else {
        [255, 255, 255, 96]
    };
    let cy = 32.0f32;
    let cx = 32.0f32;
    let radius = 23.0f32;
    let half = 4.0f32;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let distance = (dx * dx + dy * dy).sqrt();
            let ring_alpha = coverage((distance - radius).abs() - half);
            if ring_alpha <= 0.0 {
                continue;
            }
            let angle = (dx.atan2(-dy) + std::f32::consts::TAU) % std::f32::consts::TAU;
            let fraction = angle / std::f32::consts::TAU;
            let (fg, alpha) = match percent {
                Some(value) => {
                    let progress = (value.min(99) as f32 / 100.0).max(0.015);
                    if fraction <= progress {
                        (Some(ink), ring_alpha)
                    } else {
                        (None, ring_alpha * (track[3] as f32 / 255.0))
                    }
                }
                None => {
                    // Preparing is visibly indeterminate: alternating cap dots around the track.
                    let wheel = ((fraction * 8.0).floor() as u32).is_multiple_of(2);
                    if wheel {
                        (Some(ink), ring_alpha)
                    } else {
                        (None, ring_alpha * (track[3] as f32 / 255.0))
                    }
                }
            };
            if let Some(color) = fg {
                blend(
                    icon,
                    x,
                    y,
                    [color[0], color[1], color[2]],
                    (alpha * 255.0) as u8,
                );
            } else {
                blend(
                    icon,
                    x,
                    y,
                    [track[0], track[1], track[2]],
                    (alpha * track[3] as f32) as u8,
                );
            }
        }
    }
}

fn draw_idle(icon: &mut RgbaIcon, ink: [u8; 3]) {
    // Two offset sheets in the app icon's rounded-square language. The front
    // sheet cuts the back out first, so the overlap stays clean at menu-bar size.
    rounded_box(icon, 13.0, 14.0, 39.0, 49.0, 7.0, 4.8, ink);
    clear_rounded_box(icon, 25.0, 24.0, 54.0, 59.0, 8.0);
    rounded_box(icon, 25.0, 24.0, 54.0, 59.0, 8.0, 4.8, ink);
}

fn draw_paused(icon: &mut RgbaIcon, ink: [u8; 3]) {
    outlined_circle(icon, ink);
    rounded_box_filled(icon, 23.0, 20.0, 28.5, 44.0, 2.0, ink);
    rounded_box_filled(icon, 35.5, 20.0, 41.0, 44.0, 2.0, ink);
}

fn draw_error(icon: &mut RgbaIcon, ink: [u8; 3]) {
    outlined_circle(icon, ink);
    rounded_box_filled(icon, 29.3, 17.0, 34.7, 37.0, 2.0, ink);
    let cx = 32.0;
    let cy = 45.0;
    let mut dot = [0u8; 4];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - 2.8;
            let a = coverage(d);
            if a > 0.0 {
                dot[3] = (a * 255.0) as u8;
                blend(icon, x, y, ink, dot[3]);
            }
        }
    }
}

fn outlined_circle(icon: &mut RgbaIcon, ink: [u8; 3]) {
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 + 0.5 - 32.0).powi(2) + (y as f32 + 0.5 - 32.0).powi(2)).sqrt();
            let a = coverage((d - 24.0).abs() - 3.0);
            if a > 0.0 {
                blend(icon, x, y, ink, (a * 255.0) as u8);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rounded_box(
    icon: &mut RgbaIcon,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    thickness: f32,
    ink: [u8; 3],
) {
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = rounded_box_distance(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1, radius);
            let a = coverage(d.abs() - thickness / 2.0);
            if a > 0.0 {
                blend(icon, x, y, ink, (a * 255.0) as u8);
            }
        }
    }
}

fn clear_rounded_box(icon: &mut RgbaIcon, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) {
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = rounded_box_distance(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1, radius);
            let a = coverage(d);
            if a > 0.0 {
                let index = ((y * SIZE + x) * 4) as usize;
                let old = icon.rgba[index + 3] as f32 / 255.0;
                icon.rgba[index + 3] = ((old * (1.0 - a).max(0.0)) * 255.0).round() as u8;
            }
        }
    }
}

fn rounded_box_filled(
    icon: &mut RgbaIcon,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    ink: [u8; 3],
) {
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = rounded_box_distance(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1, radius);
            let a = coverage(d);
            if a > 0.0 {
                blend(icon, x, y, ink, (a * 255.0) as u8);
            }
        }
    }
}

fn rounded_box_distance(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> f32 {
    let cx = (x0 + x1) / 2.0;
    let cy = (y0 + y1) / 2.0;
    let hx = (x1 - x0) / 2.0 - radius;
    let hy = (y1 - y0) / 2.0 - radius;
    let qx = (px - cx).abs() - hx;
    let qy = (py - cy).abs() - hy;
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius
}

/// Signed distance -> coverage over roughly one pixel.
fn coverage(distance: f32) -> f32 {
    (0.5 - distance).clamp(0.0, 1.0)
}

fn blend(icon: &mut RgbaIcon, x: u32, y: u32, rgb: [u8; 3], alpha: u8) {
    if alpha == 0 {
        return;
    }
    let index = ((y * SIZE + x) * 4) as usize;
    let old_a = icon.rgba[index + 3] as f32 / 255.0;
    let new_a = alpha as f32 / 255.0;
    let out_a = new_a + old_a * (1.0 - new_a);
    if out_a <= 0.0 {
        return;
    }
    for (channel, component) in rgb.iter().enumerate() {
        let old = icon.rgba[index + channel] as f32;
        let value = (*component as f32 * new_a + old * old_a * (1.0 - new_a)) / out_a;
        icon.rgba[index + channel] = value.round().clamp(0.0, 255.0) as u8;
    }
    icon.rgba[index + 3] = (out_a * 255.0).round() as u8;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_and_idle_icons_are_nonempty_and_differ() {
        let idle = render(TrayIconState::Idle, false);
        let progress = render(TrayIconState::Transfer { percent: Some(25) }, false);
        let more = render(TrayIconState::Transfer { percent: Some(75) }, false);
        assert_ne!(idle.rgba, progress.rgba);
        assert_ne!(progress.rgba, more.rgba);
        assert!(progress.rgba.chunks(4).any(|p| p[3] > 200));
        assert_eq!(progress.rgba.len(), 64 * 64 * 4);
    }
    #[test]
    fn template_icons_only_use_black_ink() {
        let icon = render(TrayIconState::Transfer { percent: Some(10) }, true);
        assert!(icon
            .rgba
            .chunks(4)
            .filter(|p| p[3] > 0)
            .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0));
    }
}
