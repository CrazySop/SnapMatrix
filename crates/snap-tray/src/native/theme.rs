use crate::config_store::Theme;
use windows_sys::core::w;
use windows_sys::Win32::{
    Graphics::Gdi as g,
    System::Registry as reg,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging as wm,
    },
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub canvas: u32,
    pub surface: u32,
    pub text: u32,
    pub secondary: u32,
    pub stroke: u32,
    pub divider: u32,
    pub hover: u32,
    pub pressed: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub accent_hover: u32,
    pub accent_down: u32,
    pub selected: u32,
    pub focus: u32,
    pub success: u32,
    pub warning: u32,
    pub danger: u32,
    pub selection: u32,
    pub dark: bool,
    pub contrast: bool,
}
const LIGHT: Palette = Palette {
    canvas: 0xf5f7fa,
    surface: 0xffffff,
    text: 0x18212e,
    secondary: 0x526174,
    stroke: 0xc7d1dd,
    divider: 0xe1e6ed,
    hover: 0xedf1f6,
    pressed: 0xdee6f0,
    accent: 0x005fb8,
    on_accent: 0xffffff,
    accent_hover: 0x0054a3,
    accent_down: 0x00498e,
    selected: 0xe4f1ff,
    focus: 0x005fb8,
    success: 0x106b45,
    warning: 0x895300,
    danger: 0xc42b1c,
    selection: 0x16bdff,
    dark: false,
    contrast: false,
};
const DARK: Palette = Palette {
    canvas: 0x191d23,
    surface: 0x242931,
    text: 0xf4f6fa,
    secondary: 0xb4c0cf,
    stroke: 0x47515f,
    divider: 0x363d48,
    hover: 0x303845,
    pressed: 0x3b4553,
    accent: 0x78c6ff,
    on_accent: 0x071d2e,
    accent_hover: 0x94d2ff,
    accent_down: 0x5ab4f4,
    selected: 0x173856,
    focus: 0x78c6ff,
    success: 0x67d9a3,
    warning: 0xffc36a,
    danger: 0xff9288,
    selection: 0x16bdff,
    dark: true,
    contrast: false,
};
pub fn palette(choice: &Theme) -> Palette {
    unsafe {
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if wm::SystemParametersInfoW(
            wm::SPI_GETHIGHCONTRAST,
            hc.cbSize,
            (&mut hc as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            let system = |id| g::GetSysColor(id).swap_bytes() >> 8;
            let text = system(g::COLOR_WINDOWTEXT);
            let surface = system(g::COLOR_WINDOW);
            let accent = system(g::COLOR_HIGHLIGHT);
            return Palette {
                canvas: surface,
                surface,
                text,
                secondary: text,
                stroke: text,
                divider: text,
                hover: surface,
                pressed: surface,
                accent,
                on_accent: system(g::COLOR_HIGHLIGHTTEXT),
                accent_hover: accent,
                accent_down: accent,
                selected: surface,
                focus: text,
                success: text,
                warning: text,
                danger: text,
                selection: accent,
                dark: false,
                contrast: true,
            };
        }
        let mut light = 1u32;
        if *choice == Theme::System {
            reg::RegGetValueW(
                reg::HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                reg::RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut light as *mut u32).cast(),
                &mut 4,
            );
        }
        if *choice == Theme::Dark || light == 0 {
            DARK
        } else {
            LIGHT
        }
    }
}
