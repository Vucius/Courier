use iced::{Color, Theme};

pub const SIDEBAR_WIDTH: f32 = 236.0;
pub const THREAD_LIST_WIDTH: f32 = 328.0;
pub const TOOLBAR_HEIGHT: f32 = 44.0;
pub const NARROW_BREAKPOINT: f32 = 960.0;

pub const SPACE_SM: u16 = 8;

pub const FONT_CAPTION: u16 = 11;
pub const FONT_TITLE: u16 = 15;
pub const FONT_HEADING: u16 = 18;

pub const RADIUS_SM: f32 = 5.0;
pub const RADIUS_MD: f32 = 6.0;
pub const RADIUS_LG: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub sidebar_bg: Color,
    pub surface: Color,
    pub surface_alt: Color,
    pub surface_hover: Color,
    pub row_selected: Color,
    pub divider: Color,
    pub border: Color,
    pub text: Color,
    pub text_muted: Color,
    pub text_subtle: Color,
    pub accent: Color,
    pub accent_solid: Color,
    pub accent_hover: Color,
    pub accent_muted: Color,
    pub accent_text: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub danger_solid: Color,
    pub danger_bg: Color,
}

pub const LIGHT: Palette = Palette {
    dark: false,
    sidebar_bg: rgb(242, 243, 245),
    surface: rgb(255, 255, 255),
    surface_alt: rgb(245, 246, 248),
    surface_hover: rgb(235, 239, 245),
    row_selected: rgb(221, 234, 255),
    divider: rgb(224, 228, 234),
    border: rgb(196, 204, 214),
    text: rgb(29, 29, 31),
    text_muted: rgb(82, 91, 102),
    text_subtle: rgb(88, 97, 109),
    accent: rgb(0, 96, 223),
    accent_solid: rgb(0, 96, 223),
    accent_hover: rgb(0, 78, 194),
    accent_muted: rgb(148, 186, 245),
    accent_text: rgb(255, 255, 255),
    success: rgb(19, 115, 62),
    warning: rgb(143, 81, 0),
    danger: rgb(198, 40, 40),
    danger_solid: rgb(198, 40, 40),
    danger_bg: rgb(253, 236, 236),
};

pub const DARK: Palette = Palette {
    dark: true,
    sidebar_bg: rgb(29, 31, 36),
    surface: rgb(22, 24, 28),
    surface_alt: rgb(34, 37, 43),
    surface_hover: rgb(42, 46, 54),
    row_selected: rgb(27, 54, 93),
    divider: rgb(46, 51, 61),
    border: rgb(69, 76, 89),
    text: rgb(243, 244, 246),
    text_muted: rgb(176, 184, 196),
    text_subtle: rgb(160, 169, 182),
    accent: rgb(106, 173, 255),
    accent_solid: rgb(10, 102, 230),
    accent_hover: rgb(26, 117, 240),
    accent_muted: rgb(56, 98, 160),
    accent_text: rgb(255, 255, 255),
    success: rgb(76, 217, 138),
    warning: rgb(245, 183, 73),
    danger: rgb(255, 115, 115),
    danger_solid: rgb(198, 40, 40),
    danger_bg: rgb(64, 28, 30),
};

pub fn palette(dark: bool) -> Palette {
    if dark { DARK } else { LIGHT }
}

pub fn iced_theme(dark: bool) -> Theme {
    let p = palette(dark);
    Theme::custom(
        if dark {
            "Courier Dark".to_string()
        } else {
            "Courier Light".to_string()
        },
        iced::theme::Palette {
            background: p.surface,
            text: p.text,
            primary: p.accent_solid,
            success: p.success,
            danger: p.danger_solid,
        },
    )
}

pub fn detect_system_dark_mode() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
            .ok()
            .is_some_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .trim()
                        .eq_ignore_ascii_case("Dark")
            })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}
