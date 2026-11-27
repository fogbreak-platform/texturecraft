use eframe::egui;
use texturecraft_ui_egui::theme::{Accent, Brightness, Tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" | "day" => Some(Self::Light),
            "dark" | "night" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn to_brightness(self) -> Brightness {
        match self {
            Self::Dark => Brightness::Dark,
            Self::Light => Brightness::Light,
        }
    }
}

pub fn initial_theme_mode() -> ThemeMode {
    if let Some(win) = web_sys::window() {
        if let Ok(search) = win.location().search() {
            for part in search.trim_start_matches('?').split('&') {
                if let Some(val) = part.strip_prefix("theme=")
                    && let Some(mode) = ThemeMode::from_str_opt(val)
                {
                    return mode;
                }
            }
        }
        if let Ok(Some(storage)) = win.local_storage()
            && let Ok(Some(val)) = storage.get_item("fogbreak:theme")
            && let Some(mode) = ThemeMode::from_str_opt(&val)
        {
            return mode;
        }
    }
    ThemeMode::Dark
}

pub fn sync_dom_theme(mode: ThemeMode) {
    if let Some(win) = web_sys::window() {
        if let Some(doc) = win.document()
            && let Some(root) = doc.document_element()
        {
            let _ = root.set_attribute("data-theme", mode.as_str());
        }
        if let Ok(Some(storage)) = win.local_storage() {
            let _ = storage.set_item("fogbreak:theme", mode.as_str());
        }
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let dark = matches!(mode, ThemeMode::Dark);
    let bg = if dark {
        egui::Color32::from_rgb(0x11, 0x18, 0x21)
    } else {
        egui::Color32::from_rgb(0xF7, 0xFA, 0xFC)
    };
    let panel = if dark {
        egui::Color32::from_rgb(0x17, 0x20, 0x2B)
    } else {
        egui::Color32::from_rgb(0xEF, 0xF5, 0xF9)
    };
    let row = if dark {
        egui::Color32::from_rgb(0x1C, 0x27, 0x35)
    } else {
        egui::Color32::from_rgb(0xE6, 0xEF, 0xF5)
    };
    let row_hover = if dark {
        egui::Color32::from_rgb(0x24, 0x34, 0x47)
    } else {
        egui::Color32::from_rgb(0xDC, 0xE8, 0xF1)
    };
    let separator = if dark {
        egui::Color32::from_rgb(0x27, 0x35, 0x45)
    } else {
        egui::Color32::from_rgb(0xCB, 0xD8, 0xE4)
    };
    let ink = if dark {
        egui::Color32::from_rgb(0xF7, 0xFA, 0xFC)
    } else {
        egui::Color32::from_rgb(0x11, 0x18, 0x21)
    };
    let dim = if dark {
        egui::Color32::from_rgb(0x94, 0xA6, 0xB8)
    } else {
        egui::Color32::from_rgb(0x52, 0x64, 0x76)
    };
    let accent = egui::Color32::from_rgb(0x08, 0x7F, 0x9C);
    let accent_soft = if dark {
        egui::Color32::from_rgb(0x12, 0x3A, 0x47)
    } else {
        egui::Color32::from_rgb(0xD3, 0xEC, 0xF2)
    };

    let mut tokens = Tokens::for_brightness(mode.to_brightness()).with_accent(Accent::Blue);
    tokens.dark = dark;
    tokens.chrome = bg;
    tokens.panel = panel;
    tokens.row = row;
    tokens.row_hover = row_hover;
    tokens.row_selected = accent_soft;
    tokens.separator = separator;
    tokens.text = ink;
    tokens.text_dim = dim;
    tokens.text_strong = ink;
    tokens.accent = if dark { egui::Color32::from_rgb(0x2B, 0xAD, 0xCD) } else { accent };
    tokens.accent_strong = accent;
    tokens.accent_dim = accent_soft;
    tokens.field = bg;
    tokens.field_border = separator;
    tokens.button = row;
    tokens.button_border = separator;
    tokens.tool_active = accent_soft;
    tokens.viewport_accent = accent;
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, tokens));

    ctx.all_styles_mut(|style| {
        let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        visuals.dark_mode = dark;
        visuals.panel_fill = panel;
        visuals.window_fill = panel;
        visuals.extreme_bg_color = bg;
        visuals.text_edit_bg_color = Some(bg);
        visuals.faint_bg_color = row;
        visuals.code_bg_color = bg;
        visuals.override_text_color = Some(ink);
        visuals.selection.bg_fill = accent;
        visuals.selection.stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
        visuals.hyperlink_color = tokens.accent;
        visuals.widgets.active.bg_fill = accent;
        visuals.widgets.hovered.weak_bg_fill = row_hover;
        visuals.widgets.inactive.weak_bg_fill = row;
        style.visuals = visuals;
    });
}
