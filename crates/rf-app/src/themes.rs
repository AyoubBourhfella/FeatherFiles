//! Theme folders: colours and icons of the user's own (issues 93 and 94: "a theme folder that loads colors and icons" as the first
//! step towards themes and icon packs).
//!
//! A theme is a folder in `<settings folder>\themes\` (Settings > Appearance > Theme folder picks one):
//! * `theme.toml`: colours over the built-in palette, in a `[dark]` and a `[light]` table (one is enough), each key a colour of the
//!   palette (`accent`, `text`, `window_bg` ...: [`COLOR_KEYS`]) and each value `#RRGGBB` or `#RRGGBBAA`;
//! * `icons\`: pictures (`.png`, `.svg` or `.ico`) for folders (`folder`), for file types by extension (`pdf`, `zip` ...) and for
//!   every other file (`file`). A program's own icon (an .exe's, a shortcut's) stays unless the theme has a picture for exactly
//!   its extension.
//!
//! Read when the setting changes; a theme that cannot be read is no theme (and says why in the log). `docs/themes.md` has an
//! example.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use gpui_kit::Hsla;

use crate::theme::Palette;

/// The palette's colours a theme may set, by their names in `theme.toml`.
pub const COLOR_KEYS: &[&str] = &[
    "window_bg", "titlebar_bg", "sidebar_bg", "content_bg", "card_bg", "bar_bg", "tile_bg", "tile_hover", "border", "divider", "text",
    "text_secondary", "text_tertiary", "accent", "accent_text", "hover", "pressed", "selection", "selection_border", "tab_active",
    "danger",
];

const ICON_EXTS: &[&str] = &["png", "svg", "ico"];

#[derive(Default, Debug)]
pub struct Theme {
    pub name: String,
    dark: Vec<(String, Hsla)>,
    light: Vec<(String, Hsla)>,
    /// "folder", "file" or an extension (lower case) -> its picture.
    icons: HashMap<String, PathBuf>,
}

static CURRENT: RwLock<Option<Arc<Theme>>> = RwLock::new(None);

/// `<settings folder>\themes`.
pub fn dir() -> Option<PathBuf> {
    crate::settings::app_dir().map(|d| d.join("themes"))
}

/// The theme folders there, by name.
pub fn list() -> Vec<String> {
    let Some(d) = dir() else { return Vec::new() };
    let mut v: Vec<String> = std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

/// Built-in curated color themes selectable from Settings > Appearance.
#[derive(Clone, Copy, Debug)]
pub struct BuiltinTheme {
    pub id: &'static str,
    pub name: &'static str,
    pub is_dark: bool,
    pub is_black: bool,
    /// Preview swatches rendered in Settings: `[background, surface, accent, text]`.
    pub swatches: [u32; 4],
    colors: &'static [(&'static str, &'static str)],
}

const BUILTINS: &[BuiltinTheme] = &[
    BuiltinTheme {
        id: "@catppuccin-mocha",
        name: "Catppuccin Mocha",
        is_dark: true,
        is_black: false,
        swatches: [0x1E1E2E, 0x313244, 0xCBA6F7, 0xCDD6F4],
        colors: &[
            ("window_bg", "#1E1E2EE8"),
            ("titlebar_bg", "#181825F0"),
            ("sidebar_bg", "#181825E6"),
            ("content_bg", "#1E1E2E"),
            ("card_bg", "#252536"),
            ("bar_bg", "#1E1E2EF2"),
            ("tile_bg", "#31324499"),
            ("tile_hover", "#45475ACC"),
            ("border", "#45475A"),
            ("divider", "#313244"),
            ("text", "#CDD6F4"),
            ("text_secondary", "#BAC2DE"),
            ("text_tertiary", "#9399B2"),
            ("accent", "#CBA6F7"),
            ("accent_text", "#11111B"),
            ("hover", "#CDD6F414"),
            ("pressed", "#CDD6F422"),
            ("selection", "#CBA6F733"),
            ("selection_border", "#CBA6F7"),
            ("tab_active", "#313244"),
            ("danger", "#F38BA8"),
        ],
    },
    BuiltinTheme {
        id: "@catppuccin-latte",
        name: "Catppuccin Latte",
        is_dark: false,
        is_black: false,
        swatches: [0xEFF1F5, 0xE6E9EF, 0x8839EF, 0x4C4F69],
        colors: &[
            ("window_bg", "#EFF1F5EB"),
            ("titlebar_bg", "#E6E9EFF2"),
            ("sidebar_bg", "#E6E9EFE8"),
            ("content_bg", "#EFF1F5"),
            ("card_bg", "#FFFFFF"),
            ("bar_bg", "#EFF1F5F4"),
            ("tile_bg", "#CCD0DA88"),
            ("tile_hover", "#BCC0CCBB"),
            ("border", "#BCC0CC"),
            ("divider", "#CCD0DA"),
            ("text", "#4C4F69"),
            ("text_secondary", "#5C5F77"),
            ("text_tertiary", "#7C7F93"),
            ("accent", "#8839EF"),
            ("accent_text", "#FFFFFF"),
            ("hover", "#4C4F6912"),
            ("pressed", "#4C4F691E"),
            ("selection", "#8839EF26"),
            ("selection_border", "#8839EF"),
            ("tab_active", "#FFFFFF"),
            ("danger", "#D20F39"),
        ],
    },
    BuiltinTheme {
        id: "@nord",
        name: "Nord",
        is_dark: true,
        is_black: false,
        swatches: [0x2E3440, 0x3B4252, 0x88C0D0, 0xECEFF4],
        colors: &[
            ("window_bg", "#2E3440E8"),
            ("titlebar_bg", "#242933F0"),
            ("sidebar_bg", "#292E39E6"),
            ("content_bg", "#2E3440"),
            ("card_bg", "#3B4252"),
            ("bar_bg", "#2E3440F2"),
            ("tile_bg", "#3B4252AA"),
            ("tile_hover", "#434C5EDD"),
            ("border", "#4C566A"),
            ("divider", "#3B4252"),
            ("text", "#ECEFF4"),
            ("text_secondary", "#D8DEE9"),
            ("text_tertiary", "#9BA7BA"),
            ("accent", "#88C0D0"),
            ("accent_text", "#242933"),
            ("hover", "#ECEFF414"),
            ("pressed", "#ECEFF422"),
            ("selection", "#88C0D033"),
            ("selection_border", "#88C0D0"),
            ("tab_active", "#434C5E"),
            ("danger", "#BF616A"),
        ],
    },
    BuiltinTheme {
        id: "@dracula",
        name: "Dracula",
        is_dark: true,
        is_black: false,
        swatches: [0x282A36, 0x44475A, 0xBD93F9, 0xF8F8F2],
        colors: &[
            ("window_bg", "#282A36E8"),
            ("titlebar_bg", "#21222CF0"),
            ("sidebar_bg", "#21222CE6"),
            ("content_bg", "#282A36"),
            ("card_bg", "#343746"),
            ("bar_bg", "#282A36F2"),
            ("tile_bg", "#44475A99"),
            ("tile_hover", "#44475ADD"),
            ("border", "#4D5066"),
            ("divider", "#3B3E4D"),
            ("text", "#F8F8F2"),
            ("text_secondary", "#D6D6DC"),
            ("text_tertiary", "#6272A4"),
            ("accent", "#BD93F9"),
            ("accent_text", "#191A21"),
            ("hover", "#F8F8F214"),
            ("pressed", "#F8F8F222"),
            ("selection", "#BD93F933"),
            ("selection_border", "#BD93F9"),
            ("tab_active", "#44475A"),
            ("danger", "#FF5555"),
        ],
    },
    BuiltinTheme {
        id: "@tokyo-night",
        name: "Tokyo Night",
        is_dark: true,
        is_black: false,
        swatches: [0x1A1B26, 0x24283B, 0x7AA2F7, 0xC0CAF5],
        colors: &[
            ("window_bg", "#1A1B26E8"),
            ("titlebar_bg", "#16161EF0"),
            ("sidebar_bg", "#16161EE6"),
            ("content_bg", "#1A1B26"),
            ("card_bg", "#24283B"),
            ("bar_bg", "#1A1B26F2"),
            ("tile_bg", "#292E4299"),
            ("tile_hover", "#343B58CC"),
            ("border", "#3B4261"),
            ("divider", "#292E42"),
            ("text", "#C0CAF5"),
            ("text_secondary", "#A9B1D6"),
            ("text_tertiary", "#7882A6"),
            ("accent", "#7AA2F7"),
            ("accent_text", "#15161E"),
            ("hover", "#C0CAF514"),
            ("pressed", "#C0CAF522"),
            ("selection", "#7AA2F733"),
            ("selection_border", "#7AA2F7"),
            ("tab_active", "#292E42"),
            ("danger", "#F7768E"),
        ],
    },
    BuiltinTheme {
        id: "@one-dark",
        name: "One Dark",
        is_dark: true,
        is_black: false,
        swatches: [0x282C34, 0x353B45, 0x61AFEF, 0xABB2BF],
        colors: &[
            ("window_bg", "#282C34E8"),
            ("titlebar_bg", "#21252BF0"),
            ("sidebar_bg", "#21252BE6"),
            ("content_bg", "#282C34"),
            ("card_bg", "#2C313C"),
            ("bar_bg", "#282C34F2"),
            ("tile_bg", "#353B45AA"),
            ("tile_hover", "#3E4451DD"),
            ("border", "#4B5263"),
            ("divider", "#353B45"),
            ("text", "#E6EAF0"),
            ("text_secondary", "#ABB2BF"),
            ("text_tertiary", "#7F848E"),
            ("accent", "#61AFEF"),
            ("accent_text", "#1B1E24"),
            ("hover", "#E6EAF014"),
            ("pressed", "#E6EAF022"),
            ("selection", "#61AFEF33"),
            ("selection_border", "#61AFEF"),
            ("tab_active", "#353B45"),
            ("danger", "#E06C75"),
        ],
    },
    BuiltinTheme {
        id: "@rose-pine",
        name: "Rosé Pine",
        is_dark: true,
        is_black: false,
        swatches: [0x191724, 0x26233A, 0xEBBCBA, 0xE0DEF4],
        colors: &[
            ("window_bg", "#191724E8"),
            ("titlebar_bg", "#1F1D2EF0"),
            ("sidebar_bg", "#1F1D2EE6"),
            ("content_bg", "#191724"),
            ("card_bg", "#26233A"),
            ("bar_bg", "#191724F2"),
            ("tile_bg", "#26233AAA"),
            ("tile_hover", "#312E49DD"),
            ("border", "#403D52"),
            ("divider", "#2A273F"),
            ("text", "#E0DEF4"),
            ("text_secondary", "#908CAA"),
            ("text_tertiary", "#6E6A86"),
            ("accent", "#EBBCBA"),
            ("accent_text", "#191724"),
            ("hover", "#E0DEF414"),
            ("pressed", "#E0DEF422"),
            ("selection", "#EBBCBA33"),
            ("selection_border", "#EBBCBA"),
            ("tab_active", "#26233A"),
            ("danger", "#EB6F92"),
        ],
    },
    BuiltinTheme {
        id: "@gruvbox",
        name: "Gruvbox Dark",
        is_dark: true,
        is_black: false,
        swatches: [0x282828, 0x3C3836, 0xFE8019, 0xEBDBB2],
        colors: &[
            ("window_bg", "#282828EB"),
            ("titlebar_bg", "#1D2021F0"),
            ("sidebar_bg", "#1D2021E8"),
            ("content_bg", "#282828"),
            ("card_bg", "#32302F"),
            ("bar_bg", "#282828F2"),
            ("tile_bg", "#3C3836AA"),
            ("tile_hover", "#504945DD"),
            ("border", "#504945"),
            ("divider", "#3C3836"),
            ("text", "#EBDBB2"),
            ("text_secondary", "#D5C4A1"),
            ("text_tertiary", "#A89984"),
            ("accent", "#FE8019"),
            ("accent_text", "#1D2021"),
            ("hover", "#EBDBB214"),
            ("pressed", "#EBDBB222"),
            ("selection", "#FE801933"),
            ("selection_border", "#FE8019"),
            ("tab_active", "#3C3836"),
            ("danger", "#FB4934"),
        ],
    },
    BuiltinTheme {
        id: "@everforest",
        name: "Everforest",
        is_dark: true,
        is_black: false,
        swatches: [0x2D353B, 0x3D484D, 0xA7C080, 0xD3C6AA],
        colors: &[
            ("window_bg", "#2D353BEB"),
            ("titlebar_bg", "#272E33F0"),
            ("sidebar_bg", "#272E33E8"),
            ("content_bg", "#2D353B"),
            ("card_bg", "#343F44"),
            ("bar_bg", "#2D353BF2"),
            ("tile_bg", "#3D484DAA"),
            ("tile_hover", "#475258DD"),
            ("border", "#4F585E"),
            ("divider", "#3D484D"),
            ("text", "#D3C6AA"),
            ("text_secondary", "#B9B09A"),
            ("text_tertiary", "#859289"),
            ("accent", "#A7C080"),
            ("accent_text", "#232A2E"),
            ("hover", "#D3C6AA14"),
            ("pressed", "#D3C6AA22"),
            ("selection", "#A7C08033"),
            ("selection_border", "#A7C080"),
            ("tab_active", "#3D484D"),
            ("danger", "#E67E80"),
        ],
    },
    BuiltinTheme {
        id: "@midnight-oled",
        name: "Midnight OLED",
        is_dark: true,
        is_black: true,
        swatches: [0x000000, 0x12141A, 0x38BDF8, 0xF1F5F9],
        colors: &[
            ("window_bg", "#000000F2"),
            ("titlebar_bg", "#000000F8"),
            ("sidebar_bg", "#06080CF0"),
            ("content_bg", "#000000"),
            ("card_bg", "#0D1017"),
            ("bar_bg", "#05070AF5"),
            ("tile_bg", "#121620AA"),
            ("tile_hover", "#1B2130DD"),
            ("border", "#242B3D"),
            ("divider", "#171C28"),
            ("text", "#F1F5F9"),
            ("text_secondary", "#CBD5E1"),
            ("text_tertiary", "#64748B"),
            ("accent", "#38BDF8"),
            ("accent_text", "#000000"),
            ("hover", "#F1F5F912"),
            ("pressed", "#F1F5F920"),
            ("selection", "#38BDF833"),
            ("selection_border", "#38BDF8"),
            ("tab_active", "#151924"),
            ("danger", "#F87171"),
        ],
    },
];

/// All curated built-in themes.
pub fn builtins() -> &'static [BuiltinTheme] {
    BUILTINS
}

/// Finds a built-in theme by its `@<slug>` ID.
pub fn find_builtin(id: &str) -> Option<&'static BuiltinTheme> {
    BUILTINS.iter().find(|b| b.id == id)
}

fn load_builtin(b: &BuiltinTheme) -> Theme {
    let pairs: Vec<(String, Hsla)> = b
        .colors
        .iter()
        .filter_map(|(k, v)| parse_hex(v).map(|c| ((*k).to_string(), c)))
        .collect();
    Theme {
        name: b.id.to_string(),
        dark: pairs.clone(),
        light: pairs,
        icons: HashMap::new(),
    }
}

/// The theme in use (`""`: none). Called when the settings change.
pub fn set(name: &str) {
    let now = CURRENT.read().ok().and_then(|c| c.as_ref().map(|t| t.name.clone())).unwrap_or_default();
    if now == name && !name.is_empty() {
        return;
    }
    if let Some(b) = find_builtin(name) {
        let theme = Some(Arc::new(load_builtin(b)));
        if let Ok(mut c) = CURRENT.write() {
            *c = theme;
        }
        return;
    }
    // a theme is a folder IN the themes folder: one name, no way out of it or onto another drive or server (a private security report:
    // an imported settings file named "\\host\share" and the theme was read from there)
    let one_name = !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != "..";
    let theme = one_name.then(|| dir().map(|d| load(&d.join(name), name))).flatten().map(Arc::new);
    if let Ok(mut c) = CURRENT.write() {
        *c = theme;
    }
}

fn current() -> Option<Arc<Theme>> {
    CURRENT.read().ok()?.clone()
}

/// Reads a theme folder. Colours that cannot be read are left out and logged.
pub fn load(folder: &Path, name: &str) -> Theme {
    let mut t = Theme { name: name.to_string(), ..Default::default() };
    let file = folder.join("theme.toml");
    match std::fs::read(&file) {
        Ok(bytes) => match toml_text(&bytes) {
            Some(text) => match parse_colors(&text) {
                Ok((dark, light)) => (t.dark, t.light) = (dark, light),
                Err(e) => log::warn!("theme {name}: theme.toml: {e}"),
            },
            None => log::warn!("theme {name}: theme.toml is not UTF-8 or UTF-16 text; its colours are not used"),
        },
        // (a theme of icons only has no theme.toml)
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log::warn!("theme {name}: theme.toml: {e}"),
    }
    for e in std::fs::read_dir(folder.join("icons")).into_iter().flatten().flatten() {
        let p = e.path();
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().to_lowercase()) else { continue };
        if ICON_EXTS.contains(&ext.as_str()) {
            // (one picture per name: an .svg is preferred, then a .png)
            let better = |old: &PathBuf| rank(&ext) < rank(&old.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default());
            if t.icons.get(&stem).is_none_or(better) {
                t.icons.insert(stem, p);
            }
        }
    }
    // what was found, in the log, so that a theme that "does nothing" says why (issue 997: "Nothing is written to rustyfiles.log")
    log::info!(target: "rustyfiles::start", "theme {name}: {} dark and {} light colours, {} icons", t.dark.len(), t.light.len(), t.icons.len());
    t
}

/// The text of a theme file: UTF-8, or UTF-16 with its byte order mark, which Windows PowerShell's `>` writes. A byte order mark
/// is dropped. Issue 997: a theme.toml written that way was read as no file at all, without a word in the log. Pure.
pub(crate) fn toml_text(bytes: &[u8]) -> Option<String> {
    let units = |be: bool| bytes[2..].chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect::<Vec<u16>>();
    match bytes {
        [0xFF, 0xFE, ..] => String::from_utf16(&units(false)).ok(),
        [0xFE, 0xFF, ..] => String::from_utf16(&units(true)).ok(),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    }
}

fn rank(ext: &str) -> usize {
    ICON_EXTS.iter().position(|e| *e == ext).map_or(usize::MAX, |i| [1, 0, 2][i])
}

/// `[dark]` and `[light]` of a `theme.toml`. Pure.
pub fn parse_colors(text: &str) -> Result<(Vec<(String, Hsla)>, Vec<(String, Hsla)>), String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let part = |key: &str| -> Vec<(String, Hsla)> {
        let Some(toml::Value::Table(t)) = table.get(key) else { return Vec::new() };
        t.iter()
            .filter(|(k, _)| {
                let known = COLOR_KEYS.contains(&k.as_str());
                if !known {
                    log::warn!("theme: {key}.{k} is no colour key of the palette (docs/themes.md lists them)");
                }
                known
            })
            .filter_map(|(k, v)| match v.as_str().and_then(parse_hex) {
                Some(c) => Some((k.clone(), c)),
                None => {
                    log::warn!("theme: {key}.{k} is no #RRGGBB colour");
                    None
                }
            })
            .collect()
    };
    Ok((part("dark"), part("light")))
}

/// `#RRGGBB` or `#RRGGBBAA`. Pure.
pub fn parse_hex(s: &str) -> Option<Hsla> {
    let h = s.trim().strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(gpui_kit::rgb(v).into()),
        8 => Some(gpui_kit::rgba(v).into()),
        _ => None,
    }
}

/// Puts the theme's colours over a palette (its dark or light set, as the palette is).
pub fn apply(p: &mut Palette) {
    let Some(t) = current() else { return };
    let set = if p.dark { &t.dark } else { &t.light };
    for (k, c) in set {
        if let Some(slot) = field(p, k) {
            *slot = *c;
        }
    }
}

fn field<'a>(p: &'a mut Palette, key: &str) -> Option<&'a mut Hsla> {
    Some(match key {
        "window_bg" => &mut p.window_bg,
        "titlebar_bg" => &mut p.titlebar_bg,
        "sidebar_bg" => &mut p.sidebar_bg,
        "content_bg" => &mut p.content_bg,
        "card_bg" => &mut p.card_bg,
        "bar_bg" => &mut p.bar_bg,
        "tile_bg" => &mut p.tile_bg,
        "tile_hover" => &mut p.tile_hover,
        "border" => &mut p.border,
        "divider" => &mut p.divider,
        "text" => &mut p.text,
        "text_secondary" => &mut p.text_secondary,
        "text_tertiary" => &mut p.text_tertiary,
        "accent" => &mut p.accent,
        "accent_text" => &mut p.accent_text,
        "hover" => &mut p.hover,
        "pressed" => &mut p.pressed,
        "selection" => &mut p.selection,
        "selection_border" => &mut p.selection_border,
        "tab_active" => &mut p.tab_active,
        "danger" => &mut p.danger,
        _ => return None,
    })
}

/// The theme's picture for an item: a folder's, its extension's, or (for a file without a picture of its own, such as a
/// program's) the theme's picture for every file.
pub fn icon_file(is_dir: bool, ext: &str, own_picture: bool) -> Option<PathBuf> {
    let t = current()?;
    pick_icon(&t.icons, is_dir, ext, own_picture)
}

/// [`icon_file`] for a given set of pictures. Pure.
fn pick_icon(icons: &HashMap<String, PathBuf>, is_dir: bool, ext: &str, own_picture: bool) -> Option<PathBuf> {
    if is_dir {
        return icons.get("folder").cloned();
    }
    let ext = ext.to_lowercase();
    if let Some(p) = icons.get(&ext).filter(|_| !ext.is_empty()) {
        return Some(p.clone());
    }
    (!own_picture).then(|| icons.get("file").cloned()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 997: a theme.toml saved as UTF-16 (Windows PowerShell's `>`) or with a UTF-8 byte order mark is read like a plain one.
    #[test]
    fn a_theme_file_in_utf16_or_with_a_byte_order_mark_is_read() {
        let text = "[dark]
accent = \"#4CC3FF\"
";
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend(text.as_bytes());
        for bytes in [le, be, bom, text.as_bytes().to_vec()] {
            let read = toml_text(&bytes).expect("read");
            assert_eq!(read, text);
            let (dark, _) = parse_colors(&read).unwrap();
            assert_eq!(dark.len(), 1);
        }
        assert!(toml_text(&[0xC3, 0x28]).is_none(), "bytes that are no text are refused, not read as an empty file");
    }

    #[test]
    fn colours_are_read_by_the_palettes_names() {
        let (dark, light) = parse_colors("[dark]\naccent = \"#88C0D0\"\nwindow_bg = \"#2E3440CC\"\nnot_a_colour = \"#FFFFFF\"\ntext = \"blue\"\n[light]\naccent = \"#5E81AC\"\n").unwrap();
        let keys: Vec<&str> = dark.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["accent", "window_bg"], "unknown keys and colours that are no #RRGGBB are left out");
        assert_eq!(light.len(), 1);
        assert!((dark[1].1.a - 0.8).abs() < 0.01, "#RRGGBBAA keeps its alpha");
        assert!(parse_colors("[dark\n").is_err());
    }

    #[test]
    fn a_program_keeps_its_own_icon_unless_its_extension_has_a_picture() {
        let icons: HashMap<String, PathBuf> =
            [("folder", "f.svg"), ("file", "x.svg"), ("pdf", "pdf.png"), ("lnk", "lnk.svg")].into_iter().map(|(k, v)| (k.to_string(), PathBuf::from(v))).collect();
        assert_eq!(pick_icon(&icons, true, "", true), Some(PathBuf::from("f.svg")));
        assert_eq!(pick_icon(&icons, false, "PDF", false), Some(PathBuf::from("pdf.png")));
        assert_eq!(pick_icon(&icons, false, "txt", false), Some(PathBuf::from("x.svg")), "any other file");
        assert_eq!(pick_icon(&icons, false, "exe", true), None, "a program's own icon stays");
        assert_eq!(pick_icon(&icons, false, "lnk", true), Some(PathBuf::from("lnk.svg")), "unless its extension has a picture");
    }

    #[test]
    fn builtin_themes_are_valid_and_apply_to_palette() {
        let all = builtins();
        assert_eq!(all.len(), 10);
        for b in all {
            assert!(b.id.starts_with('@') && !b.id.contains(['/', '\\', ':']));
            assert!(!b.colors.is_empty());
            for (k, v) in b.colors {
                assert!(COLOR_KEYS.contains(k), "{k} must be a valid COLOR_KEYS entry");
                assert!(parse_hex(v).is_some(), "{} color {k}={v} must parse as hex", b.id);
            }
        }
        let mut p = Palette::dark();
        let before = p.window_bg;
        set("@nord");
        apply(&mut p);
        assert_ne!(p.window_bg, before);
        set("");
    }
}
