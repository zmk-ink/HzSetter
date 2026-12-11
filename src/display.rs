use std::collections::BTreeSet;

use windows_sys::Win32::Graphics::Gdi::{
    CDS_TEST, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_BADDUALVIEW,
    DISP_CHANGE_BADFLAGS, DISP_CHANGE_BADMODE, DISP_CHANGE_BADPARAM, DISP_CHANGE_FAILED,
    DISP_CHANGE_NOTUPDATED, DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL,
    DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_MIRRORING_DRIVER,
    DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW, DM_BITSPERPEL, DM_DISPLAYFREQUENCY,
    DM_DISPLAYORIENTATION, DM_INTERLACED, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION,
    ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsExW,
};

#[derive(Clone, Debug)]
pub struct Display {
    pub device_name: String,
    pub monitor_name: String,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    pub current_hz: u32,
    pub rates: Vec<u32>,
    /// 当前分辨率之外的模式。先放其他分辨率上的 50 Hz，再放最高分辨率的刷新率。
    pub alt: Vec<ModeOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeOption {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawMode {
    width: u32,
    height: u32,
    bits: u32,
    hz: u32,
}

pub fn enumerate() -> Result<Vec<Display>, String> {
    let mut displays = Vec::new();
    let mut index = 0u32;

    loop {
        let mut adapter = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..DISPLAY_DEVICEW::default()
        };
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut adapter, 0) } == 0 {
            break;
        }
        index += 1;

        let flags = adapter.StateFlags;
        if flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0
            || flags & DISPLAY_DEVICE_MIRRORING_DRIVER != 0
        {
            continue;
        }

        let device_name = wide_to_string(&adapter.DeviceName);
        if device_name.is_empty() {
            continue;
        }
        let device = to_wide(&device_name);

        let mut current = blank_devmode();
        if unsafe {
            EnumDisplaySettingsExW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut current, 0)
        } == 0
            || current.dmPelsWidth == 0
            || current.dmPelsHeight == 0
        {
            continue;
        }

        let modes = list_modes(&device);
        let current_mode = RawMode {
            width: current.dmPelsWidth,
            height: current.dmPelsHeight,
            bits: current.dmBitsPerPel,
            hz: current.dmDisplayFrequency,
        };
        let mut rates = rates_at(
            &modes,
            current_mode.width,
            current_mode.height,
            current_mode.bits,
        );
        insert_rate(&mut rates, current_mode.hz);

        displays.push(Display {
            monitor_name: monitor_name(&device),
            device_name,
            primary: flags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
            width: current.dmPelsWidth,
            height: current.dmPelsHeight,
            current_hz: current.dmDisplayFrequency,
            rates,
            alt: alternate_modes(&modes, &current_mode),
        });
    }

    if displays.is_empty() {
        return Err("没有检测到正在使用的显示器。".into());
    }

    if !displays.iter().any(|display| display.primary) {
        displays[0].primary = true;
    }
    displays.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.device_name.cmp(&b.device_name))
    });
    Ok(displays)
}

pub fn set_mode(device_name: &str, width: u32, height: u32, hz: u32) -> Result<(), String> {
    let prepared = prepare_mode(device_name, width, height, hz)?;
    if prepared.current_width == width
        && prepared.current_height == height
        && prepared.current_hz == hz
    {
        return Ok(());
    }

    let label = mode_label(
        prepared.current_width,
        prepared.current_height,
        width,
        height,
        hz,
    );
    let test = change_mode(&prepared, CDS_TEST);
    if test != DISP_CHANGE_SUCCESSFUL {
        return Err(format!(
            "无法切换到 {label}（{}）。",
            disp_change_text(test)
        ));
    }

    let applied = change_mode(&prepared, CDS_UPDATEREGISTRY);
    if applied == DISP_CHANGE_SUCCESSFUL || applied == DISP_CHANGE_RESTART {
        return Ok(());
    }

    let dynamic = change_mode(&prepared, 0);
    if dynamic == DISP_CHANGE_SUCCESSFUL || dynamic == DISP_CHANGE_RESTART {
        Ok(())
    } else {
        Err(format!(
            "设置 {label} 失败（{}）。",
            disp_change_text(dynamic)
        ))
    }
}

struct PreparedMode {
    device: Vec<u16>,
    mode: DEVMODEW,
    current_width: u32,
    current_height: u32,
    current_hz: u32,
}

fn prepare_mode(
    device_name: &str,
    width: u32,
    height: u32,
    hz: u32,
) -> Result<PreparedMode, String> {
    if hz < 20 || width == 0 || height == 0 {
        return Err("显示模式无效。".into());
    }

    let device = to_wide(device_name);
    let mut current = blank_devmode();
    if unsafe { EnumDisplaySettingsExW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut current, 0) }
        == 0
    {
        return Err("无法读取当前显示模式。".into());
    }

    let mut mode = match find_mode(&device, width, height, current.dmBitsPerPel, hz) {
        Some(mode) => mode,
        None if width == current.dmPelsWidth && height == current.dmPelsHeight => {
            let mut fallback = current;
            fallback.dmDisplayFrequency = hz;
            fallback
        }
        None => return Err(format!("没有 {width}×{height} · {hz} Hz 这个模式。")),
    };
    mode.Anonymous1 = current.Anonymous1;
    mode.dmFields |= DM_POSITION
        | DM_DISPLAYORIENTATION
        | DM_BITSPERPEL
        | DM_PELSWIDTH
        | DM_PELSHEIGHT
        | DM_DISPLAYFREQUENCY;
    mode.dmPelsWidth = width;
    mode.dmPelsHeight = height;
    mode.dmDisplayFrequency = hz;
    Ok(PreparedMode {
        device,
        mode,
        current_width: current.dmPelsWidth,
        current_height: current.dmPelsHeight,
        current_hz: current.dmDisplayFrequency,
    })
}

fn change_mode(prepared: &PreparedMode, flags: u32) -> i32 {
    unsafe {
        ChangeDisplaySettingsExW(
            prepared.device.as_ptr(),
            &prepared.mode,
            std::ptr::null_mut(),
            flags,
            std::ptr::null(),
        )
    }
}

fn find_mode(device: &[u16], width: u32, height: u32, bits: u32, hz: u32) -> Option<DEVMODEW> {
    let mut fallback = None;
    let mut mode_index = 0u32;
    loop {
        let mut mode = blank_devmode();
        if unsafe { EnumDisplaySettingsExW(device.as_ptr(), mode_index, &mut mode, 0) } == 0 {
            break;
        }
        mode_index += 1;
        if !is_interlaced(&mode)
            && mode.dmPelsWidth == width
            && mode.dmPelsHeight == height
            && mode.dmDisplayFrequency == hz
        {
            if mode.dmBitsPerPel == bits {
                return Some(mode);
            }
            if fallback.is_none() || mode.dmBitsPerPel >= 32 {
                fallback = Some(mode);
            }
        }
        if mode_index > 2000 {
            break;
        }
    }
    fallback
}

fn list_modes(device: &[u16]) -> Vec<RawMode> {
    let mut modes = Vec::new();
    let mut mode_index = 0u32;
    loop {
        let mut mode = blank_devmode();
        if unsafe { EnumDisplaySettingsExW(device.as_ptr(), mode_index, &mut mode, 0) } == 0 {
            break;
        }
        mode_index += 1;
        if !is_interlaced(&mode)
            && mode.dmPelsWidth > 0
            && mode.dmPelsHeight > 0
            && mode.dmDisplayFrequency >= 20
        {
            modes.push(RawMode {
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
                bits: mode.dmBitsPerPel,
                hz: mode.dmDisplayFrequency,
            });
        }
        if mode_index > 2000 {
            break;
        }
    }
    modes
}

fn rates_at(modes: &[RawMode], width: u32, height: u32, bits: u32) -> Vec<u32> {
    let mut rates = BTreeSet::new();
    for mode in modes {
        if mode.width == width && mode.height == height && mode.bits == bits && mode.hz >= 20 {
            rates.insert(mode.hz);
        }
    }
    rates.into_iter().collect()
}

fn insert_rate(rates: &mut Vec<u32>, hz: u32) {
    if hz >= 20 && !rates.contains(&hz) {
        rates.push(hz);
        rates.sort_unstable();
    }
}

// 50 Hz 可能只存在于更低的分辨率。这种情况允许一并改分辨率。
// 当前不是最高分辨率时，把最高分辨率的刷新率也列出来，方便切回去。
fn alternate_modes(modes: &[RawMode], current: &RawMode) -> Vec<ModeOption> {
    let mut alt = Vec::new();
    let current_rates = rates_at(modes, current.width, current.height, current.bits);
    let home = home_size(modes, current.bits);

    if !current_rates.contains(&50) {
        if let Some((width, height)) = best_size_for_hz(modes, 50, current.bits) {
            let listed_with_home =
                home == Some((width, height)) && home != Some((current.width, current.height));
            if !listed_with_home {
                alt.push(ModeOption {
                    width,
                    height,
                    hz: 50,
                });
            }
        }
    }

    if let Some((width, height)) = home {
        if width != current.width || height != current.height {
            for hz in rates_at(modes, width, height, current.bits) {
                if alt
                    .iter()
                    .any(|mode| mode.width == width && mode.height == height && mode.hz == hz)
                {
                    continue;
                }
                alt.push(ModeOption { width, height, hz });
            }
        }
    }
    alt
}

fn home_size(modes: &[RawMode], bits: u32) -> Option<(u32, u32)> {
    modes
        .iter()
        .filter(|mode| mode.bits == bits && mode.hz >= 20 && mode.width > 0 && mode.height > 0)
        .max_by_key(|mode| (mode.width as u64 * mode.height as u64, mode.width))
        .map(|mode| (mode.width, mode.height))
}

fn best_size_for_hz(modes: &[RawMode], hz: u32, bits: u32) -> Option<(u32, u32)> {
    modes
        .iter()
        .filter(|mode| mode.hz == hz && mode.width > 0 && mode.height > 0)
        .max_by_key(|mode| {
            let bits_rank = if mode.bits == bits {
                2u8
            } else if mode.bits >= 32 {
                1
            } else {
                0
            };
            (
                bits_rank,
                mode.bits,
                mode.width as u64 * mode.height as u64,
                mode.width,
            )
        })
        .map(|mode| (mode.width, mode.height))
}

fn is_interlaced(mode: &DEVMODEW) -> bool {
    display_flags(mode) & DM_INTERLACED != 0
}

fn display_flags(mode: &DEVMODEW) -> u32 {
    unsafe { mode.Anonymous2.dmDisplayFlags }
}

fn mode_label(current_width: u32, current_height: u32, width: u32, height: u32, hz: u32) -> String {
    if width == current_width && height == current_height {
        format!("{hz} Hz")
    } else {
        format!("{width}×{height} · {hz} Hz")
    }
}

fn monitor_name(adapter: &[u16]) -> String {
    let mut monitor = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..DISPLAY_DEVICEW::default()
    };
    if unsafe { EnumDisplayDevicesW(adapter.as_ptr(), 0, &mut monitor, 0) } == 0 {
        return String::new();
    }
    let name = wide_to_string(&monitor.DeviceString);
    const GENERIC: &[&str] = &[
        "Generic PnP Monitor",
        "Generic Non-PnP Monitor",
        "Default Monitor",
        "通用即插即用监视器",
        "通用非即插即用监视器",
        "默认监视器",
    ];
    if GENERIC
        .iter()
        .any(|generic| name.eq_ignore_ascii_case(generic) || name == *generic)
    {
        String::new()
    } else {
        name
    }
}

fn blank_devmode() -> DEVMODEW {
    let mut mode = DEVMODEW::default();
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    mode
}

fn disp_change_text(code: i32) -> &'static str {
    match code {
        DISP_CHANGE_SUCCESSFUL => "已成功",
        DISP_CHANGE_RESTART => "需要重启后生效",
        DISP_CHANGE_FAILED => "驱动拒绝了这个模式",
        DISP_CHANGE_BADMODE => "显示器不支持这个模式",
        DISP_CHANGE_NOTUPDATED => "无法写入当前设置",
        DISP_CHANGE_BADFLAGS => "参数不被支持",
        DISP_CHANGE_BADPARAM => "参数无效",
        DISP_CHANGE_BADDUALVIEW => "多显示器模式不兼容",
        _ => "未知错误",
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::{ModeOption, RawMode, alternate_modes, enumerate};

    fn raw(width: u32, height: u32, bits: u32, hz: u32) -> RawMode {
        RawMode {
            width,
            height,
            bits,
            hz,
        }
    }

    fn option(width: u32, height: u32, hz: u32) -> ModeOption {
        ModeOption { width, height, hz }
    }

    #[test]
    fn fifty_hz_can_change_resolution_and_home_rates_stay_reachable() {
        let modes = vec![
            raw(2560, 1080, 32, 59),
            raw(2560, 1080, 32, 60),
            raw(2560, 1080, 32, 75),
            raw(1920, 1080, 32, 50),
            raw(1920, 1080, 32, 60),
            raw(1920, 1080, 32, 75),
            raw(1280, 720, 32, 50),
            raw(1280, 720, 32, 60),
        ];

        assert_eq!(
            alternate_modes(&modes, &raw(2560, 1080, 32, 60)),
            vec![option(1920, 1080, 50)]
        );
        assert_eq!(
            alternate_modes(&modes, &raw(1920, 1080, 32, 50)),
            vec![
                option(2560, 1080, 59),
                option(2560, 1080, 60),
                option(2560, 1080, 75),
            ]
        );
        assert_eq!(
            alternate_modes(&modes, &raw(1680, 1050, 32, 60)),
            vec![
                option(1920, 1080, 50),
                option(2560, 1080, 59),
                option(2560, 1080, 60),
                option(2560, 1080, 75),
            ]
        );
        assert_eq!(
            alternate_modes(&modes, &raw(1280, 720, 32, 60)),
            vec![
                option(2560, 1080, 59),
                option(2560, 1080, 60),
                option(2560, 1080, 75),
            ]
        );
    }

    #[test]
    fn fifty_hz_on_the_home_resolution_is_not_listed_twice() {
        let modes = vec![
            raw(2560, 1080, 32, 50),
            raw(2560, 1080, 32, 60),
            raw(1920, 1080, 32, 60),
        ];
        assert_eq!(
            alternate_modes(&modes, &raw(1920, 1080, 32, 60)),
            vec![option(2560, 1080, 50), option(2560, 1080, 60)]
        );
        assert!(alternate_modes(&modes, &raw(2560, 1080, 32, 60)).is_empty());
    }

    #[test]
    fn fifty_hz_prefers_the_current_color_depth() {
        let modes = vec![
            raw(1920, 1080, 16, 50),
            raw(1280, 720, 32, 50),
            raw(1920, 1080, 32, 60),
        ];
        assert_eq!(
            alternate_modes(&modes, &raw(1920, 1080, 32, 60)),
            vec![option(1280, 720, 50)]
        );
    }

    #[test]
    fn lists_attached_displays() {
        let displays = enumerate().expect("枚举显示器");
        for display in &displays {
            eprintln!(
                "{} primary={} {}x{} {}Hz rates={:?} alt={:?}",
                display.device_name,
                display.primary,
                display.width,
                display.height,
                display.current_hz,
                display.rates,
                display
                    .alt
                    .iter()
                    .map(|mode| format!("{}x{}@{}", mode.width, mode.height, mode.hz))
                    .collect::<Vec<_>>()
            );
        }
        assert!(!displays.is_empty());
        let primary = displays
            .iter()
            .find(|display| display.primary)
            .expect("主屏幕");
        assert!(primary.width >= 640, "width {}", primary.width);
        assert!(primary.height >= 480, "height {}", primary.height);
        assert!(primary.current_hz >= 20, "hz {}", primary.current_hz);
        assert!(primary.rates.contains(&primary.current_hz));
    }

    #[test]
    fn listed_rates_pass_driver_test() {
        let displays = enumerate().expect("枚举显示器");
        for display in &displays {
            for hz in &display.rates {
                assert_driver_accepts(display, display.width, display.height, *hz);
            }
            for mode in &display.alt {
                assert_driver_accepts(display, mode.width, mode.height, mode.hz);
            }
        }
    }

    fn assert_driver_accepts(display: &super::Display, width: u32, height: u32, hz: u32) {
        let prepared =
            super::prepare_mode(&display.device_name, width, height, hz).unwrap_or_else(|err| {
                panic!("{} {width}x{height} {hz} Hz: {err}", display.device_name)
            });
        let result = super::change_mode(&prepared, super::CDS_TEST);
        assert_eq!(
            result,
            super::DISP_CHANGE_SUCCESSFUL,
            "{} {width}x{height} {hz} Hz 未被驱动接受（{}）",
            display.device_name,
            super::disp_change_text(result)
        );
    }
}
