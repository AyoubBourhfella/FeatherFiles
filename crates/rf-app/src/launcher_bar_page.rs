//! Settings → Başlatıcı Çubuğu (Launcher Bar): standalone lightweight top-edge launcher bar.
//! Runs completely independently of the bottom Dock/taskbar replacement.

use gpui_kit::assets::IconName as L;
use gpui_kit::component::h_flex;
use gpui_kit::*;

use crate::select_box::{Choice, select_box};
use crate::settings::{self, DockMagnify, LauncherBarHideMode, LauncherBarMonitors, LauncherBarStyle, Settings};
use crate::settings_view::{button, card_body, dropdown, section, shell, switch};
use crate::t;
use crate::theme::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    General,
    Appearance,
}

impl Section {
    pub(crate) const ALL: [Section; 2] = [Section::General, Section::Appearance];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Section::General => t!("GENEL"),
            Section::Appearance => t!("GÖRÜNÜM"),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Control {
    Switch(fn(&Settings) -> bool, fn(&mut Settings, bool)),
    Style(fn(&Settings) -> LauncherBarStyle, fn(&mut Settings, LauncherBarStyle)),
    Monitors,
    HideMode(fn(&Settings) -> LauncherBarHideMode, fn(&mut Settings, LauncherBarHideMode)),
    Magnify(fn(&Settings) -> DockMagnify, fn(&mut Settings, DockMagnify)),
    Pick(fn(&Settings) -> u8, fn(&mut Settings, u8), fn() -> Vec<(u8, String)>),
    Opacity,
}

#[derive(Clone, Copy)]
pub(crate) struct Entry {
    pub id: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    pub field: &'static str,
    pub section: Section,
    pub always_live: bool,
    pub icon: L,
    pub title: &'static str,
    pub desc: &'static str,
    pub control: Control,
}

pub(crate) fn intro() -> &'static str {
    t!("Ekranın üst kenarında hafif, yüzen bir uygulama, oyun ve klasör başlatıcı. Windows görev çubuğuna, masaüstüne veya kısayollara dokunmaz ve alt Dock'tan tamamen bağımsız çalışır. Varsayılan olarak kapalıdır.")
}

fn style_choices() -> Vec<(LauncherBarStyle, String)> {
    vec![
        (LauncherBarStyle::GlassPill, t!("Yüzen cam hap").into()),
        (LauncherBarStyle::EdgeBar, t!("Üst kenara yapışık çubuk").into()),
        (LauncherBarStyle::Minimal, t!("Minimal (yalnızca simgeler)").into()),
    ]
}

fn hide_mode_choices() -> Vec<(LauncherBarHideMode, String)> {
    vec![
        (LauncherBarHideMode::Off, t!("Her zaman görünür").into()),
        (LauncherBarHideMode::AutoHide, t!("Üst kenarda otomatik gizle").into()),
        (LauncherBarHideMode::SmartHide, t!("Pencere üstüne gelince akıllı gizle").into()),
    ]
}

fn magnify_choices() -> Vec<(DockMagnify, String)> {
    vec![
        (DockMagnify::Off, t!("Kapalı").into()),
        (DockMagnify::Subtle, t!("Hafif").into()),
        (DockMagnify::Full, t!("Tam").into()),
    ]
}

fn autohide_delay_choices() -> Vec<(u8, String)> {
    vec![
        (0, t!("Anında").into()),
        (4, "0,4 s".into()),
        (8, "0,8 s".into()),
        (12, "1,2 s".into()),
        (20, "2 s".into()),
    ]
}

fn reveal_delay_choices() -> Vec<(u8, String)> {
    vec![
        (0, t!("Anında").into()),
        (10, "100 ms".into()),
        (20, "200 ms".into()),
        (35, "350 ms".into()),
        (50, "500 ms".into()),
    ]
}

fn icon_size_choices() -> Vec<(u8, String)> {
    [32u8, 36, 40, 44, 48, 56, 64]
        .into_iter()
        .map(|s| (s, format!("{s} px")))
        .collect()
}

fn radius_choices() -> Vec<(u8, String)> {
    [0u8, 6, 10, 14, 18, 24, 32]
        .into_iter()
        .map(|r| (r, if r == 0 { t!("Kapalı").into() } else { format!("{r} px") }))
        .collect()
}

const OPACITY_DEFAULT: u8 = u8::MAX;

fn opacity_choices() -> Vec<(u8, String)> {
    vec![
        (OPACITY_DEFAULT, t!("Varsayılan").into()),
        (0, "%0".into()),
        (20, "%20".into()),
        (40, "%40".into()),
        (60, "%60".into()),
        (80, "%80".into()),
        (100, "%100".into()),
    ]
}

pub(crate) fn entries() -> Vec<Entry> {
    use Section::*;
    vec![
        // ---- GENEL
        Entry {
            id: "lb-enabled",
            field: "launcher_bar_enabled",
            section: General,
            always_live: true,
            icon: L::PanelTop,
            title: t!("Başlatıcı Çubuğunu kullan (Beta)"),
            desc: t!("Üst kenarda hafif oyun, uygulama ve kısayol çubuğunu başlatır."),
            control: Control::Switch(|s| s.launcher_bar_enabled, |s, v| s.launcher_bar_enabled = v),
        },
        Entry {
            id: "lb-monitors",
            field: "launcher_bar_monitors",
            section: General,
            always_live: false,
            icon: L::Monitor,
            title: t!("Monitörler"),
            desc: t!("Başlatıcı Çubuğunun hangi ekranda görüneceğini seçin."),
            control: Control::Monitors,
        },
        Entry {
            id: "lb-autohide",
            field: "launcher_bar_autohide",
            section: General,
            always_live: false,
            icon: L::ArrowUpToLine,
            title: t!("Otomatik gizleme"),
            desc: t!("Her zaman görünür kalır, üst kenara gidince açılır veya bir pencere çubuğu kaplayınca gizlenir."),
            control: Control::HideMode(|s| s.launcher_bar_autohide, |s, v| s.launcher_bar_autohide = v),
        },
        Entry {
            id: "lb-autohide-delay",
            field: "launcher_bar_autohide_delay",
            section: General,
            always_live: false,
            icon: L::Timer,
            title: t!("Gizlenmeden önce bekleme"),
            desc: t!("İmleç çubuktan ayrıldıktan sonra gizlenmeden önce ne kadar bekleneceği."),
            control: Control::Pick(|s| s.launcher_bar_autohide_delay, |s, v| s.launcher_bar_autohide_delay = v, autohide_delay_choices),
        },
        Entry {
            id: "lb-reveal-delay",
            field: "launcher_bar_reveal_delay",
            section: General,
            always_live: false,
            icon: L::Clock,
            title: t!("Görünmeden önce üst kenarda bekleme"),
            desc: t!("Pencere sekmelerine dokunurken çubuğun yanlışlıkla açılmasını önler."),
            control: Control::Pick(|s| s.launcher_bar_reveal_delay, |s, v| s.launcher_bar_reveal_delay = v, reveal_delay_choices),
        },
        Entry {
            id: "lb-hide-fullscreen",
            field: "launcher_bar_hide_fullscreen",
            section: General,
            always_live: false,
            icon: L::Maximize,
            title: t!("Tam ekran uygulamalarda gizle"),
            desc: t!("Bir oyun veya tam ekran video açıkken çubuğu tamamen gizler."),
            control: Control::Switch(|s| s.launcher_bar_hide_fullscreen, |s, v| s.launcher_bar_hide_fullscreen = v),
        },
        Entry {
            id: "lb-lock-icons",
            field: "launcher_bar_lock_icons",
            section: General,
            always_live: false,
            icon: L::Lock,
            title: t!("Simge sırasını kilitle"),
            desc: t!("Sürükleyerek yanlışlıkla sıralama değişikliğini engeller."),
            control: Control::Switch(|s| s.launcher_bar_lock_icons, |s, v| s.launcher_bar_lock_icons = v),
        },
        Entry {
            id: "lb-performance",
            field: "launcher_bar_performance",
            section: General,
            always_live: false,
            icon: L::Gauge,
            title: t!("Performans kipi"),
            desc: t!("Cam efektini ve kayma animasyonlarını kapatarak en düşük GPU/CPU kullanımını sağlar."),
            control: Control::Switch(|s| s.launcher_bar_performance, |s, v| s.launcher_bar_performance = v),
        },
        // ---- GÖRÜNÜM
        Entry {
            id: "lb-style",
            field: "launcher_bar_style",
            section: Appearance,
            always_live: false,
            icon: L::Layers,
            title: t!("Görünüm tarzı"),
            desc: t!("Yüzen cam hap, üst kenara yapışık çubuk veya çerçevesiz sade simgeler."),
            control: Control::Style(|s| s.launcher_bar_style, |s, v| s.launcher_bar_style = v),
        },
        Entry {
            id: "lb-icon-size",
            field: "launcher_bar_icon_size",
            section: Appearance,
            always_live: false,
            icon: L::Maximize2,
            title: t!("Simge boyutu"),
            desc: t!("Simgelerin dinlenme durumundaki boyutu (32–64 px)."),
            control: Control::Pick(|s| s.launcher_bar_icon_size, |s, v| s.launcher_bar_icon_size = v, icon_size_choices),
        },
        Entry {
            id: "lb-magnify",
            field: "launcher_bar_magnify",
            section: Appearance,
            always_live: false,
            icon: L::ZoomIn,
            title: t!("Üzerine gelince büyütme"),
            desc: t!("Fare simgelerin üzerindeyken simgeler yumuşakça aşağı doğru büyür."),
            control: Control::Magnify(|s| s.launcher_bar_magnify, |s, v| s.launcher_bar_magnify = v),
        },
        Entry {
            id: "lb-reflection",
            field: "launcher_bar_reflection",
            section: Appearance,
            always_live: false,
            icon: L::Sparkles,
            title: t!("Simge yansıması"),
            desc: t!("Simgelerin altında Nexus tarzı yumuşak bir yansıma gösterir."),
            control: Control::Switch(|s| s.launcher_bar_reflection, |s, v| s.launcher_bar_reflection = v),
        },
        Entry {
            id: "lb-tooltips",
            field: "launcher_bar_tooltips",
            section: Appearance,
            always_live: false,
            icon: L::MessageSquare,
            title: t!("Ad ipuçlarını göster"),
            desc: t!("Fare bir simgenin üzerindeyken öğenin adını altında gösterir."),
            control: Control::Switch(|s| s.launcher_bar_tooltips, |s, v| s.launcher_bar_tooltips = v),
        },
        Entry {
            id: "lb-opaque",
            field: "launcher_bar_opaque",
            section: Appearance,
            always_live: false,
            icon: L::Square,
            title: t!("Düz arka plan"),
            desc: t!("Cam bulanıklığı yerine düz, yüksek kontrastlı bir zemin kullanır."),
            control: Control::Switch(|s| s.launcher_bar_opaque, |s, v| s.launcher_bar_opaque = v),
        },
        Entry {
            id: "lb-corner-radius",
            field: "launcher_bar_corner_radius",
            section: Appearance,
            always_live: false,
            icon: L::Square,
            title: t!("Köşe yuvarlaklığı"),
            desc: t!("Çubuk köşelerinin yuvarlaklık miktarı."),
            control: Control::Pick(|s| s.launcher_bar_corner_radius, |s, v| s.launcher_bar_corner_radius = v, radius_choices),
        },
        Entry {
            id: "lb-opacity",
            field: "launcher_bar_opacity",
            section: Appearance,
            always_live: false,
            icon: L::Sun,
            title: t!("Saydamlık"),
            desc: t!("Çubuk arka planının yoğunluğunu ayarlar."),
            control: Control::Opacity,
        },
    ]
}

fn monitor_dropdown(p: &Palette, s: &Settings) -> AnyElement {
    let label: SharedString = match s.launcher_bar_monitors {
        LauncherBarMonitors::Primary => t!("Ana ekran").into(),
        LauncherBarMonitors::All => t!("Tüm ekranlar").into(),
        LauncherBarMonitors::Specific => {
            if s.launcher_bar_monitor_name.is_empty() {
                t!("Ana ekran").into()
            } else {
                s.launcher_bar_monitor_name.clone().into()
            }
        }
    };
    let current_mode = s.launcher_bar_monitors;
    let current_name = s.launcher_bar_monitor_name.clone();
    select_box("lb-monitors", p, label, move |_| {
        let mut out = vec![
            Choice::new(t!("Ana ekran"), current_mode == LauncherBarMonitors::Primary, |_, cx| {
                settings::update(cx, |st| {
                    st.launcher_bar_monitors = LauncherBarMonitors::Primary;
                    st.launcher_bar_monitor_name.clear();
                });
            }),
            Choice::new(t!("Tüm ekranlar"), current_mode == LauncherBarMonitors::All, |_, cx| {
                settings::update(cx, |st| {
                    st.launcher_bar_monitors = LauncherBarMonitors::All;
                    st.launcher_bar_monitor_name.clear();
                });
            }),
        ];
        for (idx, disp) in rf_win::dock::monitors::displays().into_iter().enumerate() {
            let name = disp.name.clone();
            let text = if disp.primary {
                format!("{} {} ({})", t!("Ekran"), idx + 1, t!("ana"))
            } else {
                format!("{} {}", t!("Ekran"), idx + 1)
            };
            let selected = current_mode == LauncherBarMonitors::Specific && current_name.eq_ignore_ascii_case(&name);
            out.push(Choice::new(format!("{text} — {name}"), selected, move |_, cx| {
                let name = name.clone();
                settings::update(cx, |st| {
                    st.launcher_bar_monitors = LauncherBarMonitors::Specific;
                    st.launcher_bar_monitor_name = name;
                });
            }));
        }
        out
    })
}

fn opacity_dropdown(p: &Palette, s: &Settings) -> AnyElement {
    let current = s.launcher_bar_opacity.unwrap_or(OPACITY_DEFAULT);
    let options = opacity_choices();
    let label = options.iter().find(|(v, _)| *v == current).map(|(_, l)| l.clone()).unwrap_or_else(|| t!("Varsayılan").into());
    select_box("lb-opacity", p, label, move |_| {
        options
            .iter()
            .map(|(v, l)| {
                let v = *v;
                Choice::new(l.clone(), v == current, move |_, cx| {
                    settings::update(cx, |st| {
                        st.launcher_bar_opacity = (v != OPACITY_DEFAULT).then_some(v.min(100));
                    });
                })
            })
            .collect()
    })
}

fn render_row(entry: Entry, p: &Palette, s: &Settings) -> AnyElement {
    let live = entry.always_live || s.launcher_bar_enabled;
    let control = match entry.control {
        Control::Switch(get, set) => switch(entry.id, p, get(s), move |_, cx| {
            settings::update(cx, |st| {
                let next = !get(st);
                set(st, next);
            });
        }),
        Control::Style(get, set) => dropdown(entry.id, p, get(s), style_choices(), set),
        Control::Monitors => monitor_dropdown(p, s),
        Control::HideMode(get, set) => dropdown(entry.id, p, get(s), hide_mode_choices(), set),
        Control::Magnify(get, set) => dropdown(entry.id, p, get(s), magnify_choices(), set),
        Control::Pick(get, set, choices) => dropdown(entry.id, p, get(s), choices(), set),
        Control::Opacity => opacity_dropdown(p, s),
    };
    let desc = if live {
        entry.desc.to_string()
    } else {
        format!(
            "{}\n{}",
            entry.desc,
            t!("Başlatıcı Çubuğu kapalı: bu ayar yalnızca çubuk çalışırken etkilidir.")
        )
    };
    let card = card_body(p, entry.icon, entry.title.into(), Some(desc.into()), Some(control));
    if live {
        shell(p).child(card).into_any_element()
    } else {
        shell(p).opacity(0.55).child(card).into_any_element()
    }
}

fn add_file_action() {
    std::thread::Builder::new()
        .name("lb-pick-file".into())
        .spawn(|| {
            let title = t!("Uygulama veya kısayol ekle");
            let filters = [
                (t!("Uygulamalar ve kısayollar"), "*.exe;*.lnk;*.url"),
                (t!("Tüm dosyalar"), "*.*"),
            ];
            let picked = rf_win::sta::call(std::time::Duration::from_secs(300), move || {
                let hwnd = windows::Win32::Foundation::HWND(std::ptr::null_mut());
                rf_win::dialogs::pick(hwnd, title, rf_win::dialogs::Pick::File { filters: &filters })
            })
            .flatten();
            if let Some(path) = picked {
                if let Some(dir) = crate::settings::app_dir() {
                    let store = dir.join(rf_win::launcher_bar::FILE);
                    let mut file = rf_win::launcher_bar::load(&store);
                    if let Some(entry) = rf_win::launcher_bar::entry_from_path(&path) {
                        if !rf_win::launcher_bar::contains_target(&file.items, &path.to_string_lossy()) {
                            file.items.push(entry);
                            if let Err(e) = rf_win::launcher_bar::save(&store, &file) {
                                log::warn!("launcher-bar: cannot save {}: {e}", store.display());
                            }
                            crate::launcher_bar::control::notify_items_changed();
                        }
                    }
                }
            }
        })
        .ok();
}

fn add_folder_action() {
    std::thread::Builder::new()
        .name("lb-pick-folder".into())
        .spawn(|| {
            let title = t!("Klasör ekle");
            let picked = rf_win::sta::call(std::time::Duration::from_secs(300), move || {
                let hwnd = windows::Win32::Foundation::HWND(std::ptr::null_mut());
                rf_win::dialogs::pick(hwnd, title, rf_win::dialogs::Pick::Folder)
            })
            .flatten();
            if let Some(path) = picked {
                if let Some(dir) = crate::settings::app_dir() {
                    let store = dir.join(rf_win::launcher_bar::FILE);
                    let mut file = rf_win::launcher_bar::load(&store);
                    if let Some(entry) = rf_win::launcher_bar::entry_from_path(&path) {
                        if !rf_win::launcher_bar::contains_target(&file.items, &path.to_string_lossy()) {
                            file.items.push(entry);
                            if let Err(e) = rf_win::launcher_bar::save(&store, &file) {
                                log::warn!("launcher-bar: cannot save {}: {e}", store.display());
                            }
                            crate::launcher_bar::control::notify_items_changed();
                        }
                    }
                }
            }
        })
        .ok();
}

fn add_separator_action() {
    std::thread::Builder::new()
        .name("lb-add-sep".into())
        .spawn(|| {
            if let Some(dir) = crate::settings::app_dir() {
                let store = dir.join(rf_win::launcher_bar::FILE);
                let mut file = rf_win::launcher_bar::load(&store);
                let end = file.items.len();
                rf_win::launcher_bar::insert_separator(&mut file.items, end);
                if let Err(e) = rf_win::launcher_bar::save(&store, &file) {
                    log::warn!("launcher-bar: cannot save {}: {e}", store.display());
                }
                crate::launcher_bar::control::notify_items_changed();
            }
        })
        .ok();
}

pub(crate) fn page(p: &Palette, s: &Settings, _cx: &mut App) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = Vec::new();
    rows.push(
        h_flex()
            .items_center()
            .gap(px(8.))
            .pb(px(6.))
            .child(crate::settings_view::beta_pill(p))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_secondary)
                    .child(t!("Beta: bu özellik geliştirme aşamasındadır; görünüm ve davranış güncellemelerle değişebilir.")),
            )
            .into_any_element(),
    );
    rows.push(
        div()
            .text_size(px(12.5))
            .text_color(p.text_secondary)
            .pb(px(6.))
            .child(intro())
            .into_any_element(),
    );

    let all = entries();
    for sec in Section::ALL {
        rows.push(section(p, sec.title()));
        for entry in all.iter().copied().filter(|e| e.section == sec) {
            rows.push(render_row(entry, p, s));
        }
    }

    rows.push(section(p, t!("ÖĞELER")));
    let actions = h_flex()
        .gap(px(8.))
        .flex_wrap()
        .child(button("lb-add-file", p, t!("Uygulama veya kısayol ekle…"), |_, _| add_file_action()))
        .child(button("lb-add-folder", p, t!("Klasör ekle…"), |_, _| add_folder_action()))
        .child(button("lb-add-sep", p, t!("Ayırıcı ekle"), |_, _| add_separator_action()))
        .into_any_element();
    rows.push(
        shell(p)
            .child(card_body(
                p,
                L::Plus,
                t!("Öğeleri yönet").into(),
                Some(t!("Uygulama, .lnk, Steam/oyun .url kısayolu veya klasörleri doğrudan üst çubuğa sürükleyip bırakabilir, sağ tıklayarak yeniden adlandırabilir veya özel simge seçebilirsiniz.").into()),
                Some(actions),
            ))
            .into_any_element(),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::{Control, Entry, entries};
    use crate::settings::Settings;

    #[test]
    fn every_switch_reads_and_writes_only_its_own_field() {
        let switches: Vec<Entry> = entries().into_iter().filter(|e| matches!(e.control, Control::Switch(..))).collect();
        assert!(switches.len() >= 5);
        for (i, e) in switches.iter().enumerate() {
            let Control::Switch(get, set) = e.control else { unreachable!() };
            for start in [false, true] {
                let mut s = Settings::default();
                for o in &switches {
                    if let Control::Switch(_, set_o) = o.control {
                        set_o(&mut s, start);
                    }
                }
                set(&mut s, !start);
                for (j, o) in switches.iter().enumerate() {
                    let Control::Switch(get_o, _) = o.control else { unreachable!() };
                    assert_eq!(get_o(&s), if i == j { !start } else { start }, "{} changed through {}", o.field, e.field);
                }
                assert_eq!(get(&s), !start);
            }
        }
    }

    #[test]
    fn no_entry_touches_dock_fields_and_defaults_match() {
        let def = Settings::default();
        for e in entries() {
            assert!(e.field.starts_with("launcher_bar_"), "unexpected field {}", e.field);
            if let Control::Switch(get, _) = e.control {
                if e.field == "launcher_bar_enabled" {
                    assert!(!get(&def), "must default to off");
                }
            }
        }
    }
}
