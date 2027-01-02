//! Native window chrome policy: plain OS window with only the standard title bar, or a
//! borderless window when `chrome.enabled = false` (R15–R17, R33).

/// Which frame the native window uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChromeChoice {
    /// Standard OS title bar, border and window controls.
    Decorated,
    /// No title bar, border or window controls.
    Borderless,
}

/// Decide the window chrome from the configured `chrome.enabled` flag.
pub fn chrome_choice(enabled: bool) -> ChromeChoice {
    if enabled {
        ChromeChoice::Decorated
    } else {
        ChromeChoice::Borderless
    }
}

/// `WS_OVERLAPPEDWINDOW`: standard Win32 title bar, border and controls.
pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
/// `WS_POPUP`: no title bar, border or window controls.
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_EX_APPWINDOW: u32 = 0x0004_0000;
pub const WS_EX_LAYERED: u32 = 0x0008_0000;

/// Win32 window style for the configured chrome choice (R15, R16, R17).
pub fn win32_style(enabled: bool) -> u32 {
    match chrome_choice(enabled) {
        ChromeChoice::Decorated => WS_OVERLAPPEDWINDOW,
        ChromeChoice::Borderless => WS_POPUP,
    }
}

/// Win32 extended style: layered windows carry `background.opacity` (R33).
pub fn win32_ex_style(enabled: bool, opacity: f64) -> u32 {
    let mut style = WS_EX_APPWINDOW;
    if chrome_choice(enabled) == ChromeChoice::Borderless || opacity < 1.0 {
        style |= WS_EX_LAYERED;
    }
    style
}

/// Layered-window alpha byte for `background.opacity` in `0.0..=1.0`.
pub fn layered_alpha(opacity: f64) -> u8 {
    (opacity.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Whether the window carries the standard Win32 title bar.
pub fn has_title_bar(enabled: bool) -> bool {
    chrome_choice(enabled) == ChromeChoice::Decorated
}

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(windows)]
pub mod windows;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_enabled_uses_standard_title_bar_and_disabled_is_borderless() {
        assert_eq!(chrome_choice(true), ChromeChoice::Decorated);
        assert_eq!(chrome_choice(false), ChromeChoice::Borderless);
        assert!(has_title_bar(true));
        assert!(!has_title_bar(false));
        assert_eq!(win32_style(true), WS_OVERLAPPEDWINDOW);
        assert_eq!(win32_style(false), WS_POPUP);
        assert_eq!(win32_style(true) & WS_POPUP, 0);
        assert_eq!(win32_style(false) & WS_OVERLAPPEDWINDOW, 0);
        assert_eq!(win32_ex_style(true, 1.0) & WS_EX_LAYERED, 0);
        assert_ne!(win32_ex_style(true, 0.5) & WS_EX_LAYERED, 0);
        assert_eq!(win32_ex_style(false, 1.0) & WS_EX_LAYERED, WS_EX_LAYERED);
    }

    #[test]
    fn opacity_maps_to_layered_alpha_bytes() {
        assert_eq!(layered_alpha(0.0), 0);
        assert_eq!(layered_alpha(1.0), 255);
        assert_eq!(layered_alpha(0.5), 128);
        assert_eq!(layered_alpha(-1.0), 0);
        assert_eq!(layered_alpha(2.0), 255);
    }
}
