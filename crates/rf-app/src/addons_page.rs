//! Settings > Eklentiler, the store: the add-ons rustyfiles can install (`addons.rs`), each with its version, licence and source, and Install,
//! Update and Remove. The list is read when the page is first shown (and with "Yeniden dene" after a failure); an install or update
//! runs on a thread of its own and says how far it is. An update stops the running add-on first and starts it again after
//! ([`install_blocking`]), so the new version is the one that runs.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use gpui_kit::component::input::InputState;

use crate::addons::{self, AddonInfo, Manifest};
use crate::themes_market::{self, ThemeInfo, ThemeList};
use crate::settings_view::{button, card};
use crate::t;
use crate::theme::Palette;

/// An install or update under way: the bytes so far and in all, and its cancel switch.
struct Busy {
    done: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    manifest: Option<Result<Manifest, String>>,
    loading: bool,
    busy: HashMap<String, Busy>,
    /// The last thing that went wrong with an add-on (shown under it until the next try).
    errors: HashMap<String, String>,
    /// The themes of the store (`themes.json`), read when the page is first shown.
    themes: Option<Result<ThemeList, String>>,
    themes_loading: bool,
    /// The search box over the themes (made by [`ensure_search`]: an input needs a window) and what it was last read as.
    theme_search: Option<Entity<InputState>>,
    theme_query: String,
    theme_filter: ThemeFilter,
    /// How many of the matches are on the page (a store of hundreds of themes shows [`THEMES_AT_FIRST`], then more on a click).
    theme_shown: usize,
    /// Each theme's name and author, folded, in the list's order: what the search looks in (made once when the list arrives).
    theme_hay: Vec<String>,
}

/// Matches shown before "Show more", and what each click adds.
const THEMES_AT_FIRST: usize = 12;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum ThemeFilter {
    #[default]
    All,
    Dark,
    Light,
}

impl ThemeFilter {
    /// A theme without a stated appearance is both.
    fn admits(self, appearance: Option<&str>) -> bool {
        match (self, appearance.map(str::trim)) {
            (ThemeFilter::All, _) | (_, None) | (_, Some("")) => true,
            (ThemeFilter::Dark, Some(a)) => a.eq_ignore_ascii_case("dark"),
            (ThemeFilter::Light, Some(a)) => a.eq_ignore_ascii_case("light"),
        }
    }
}

/// The indexes (into the list) of the themes that match the typed words (every word in the name or the author) and the filter.
fn matching_themes(list: &[ThemeInfo], hay: &[String], query: &str, filter: ThemeFilter) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(rf_core::entry::fold_case).collect();
    (0..list.len())
        .filter(|&i| filter.admits(list[i].appearance.as_deref()) && hay.get(i).is_some_and(|h| words.iter().all(|w| h.contains(w.as_str()))))
        .collect()
}

/// The search box of the themes, made on first need (called by the settings page, which has the window).
pub fn ensure_search(window: &mut Window, cx: &mut App) {
    if state(cx).theme_search.is_some() {
        return;
    }
    let e = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Tema ara")));
    // typing redraws the page (the box is not part of a view of its own)
    cx.observe(&e, |_, cx| cx.refresh_windows()).detach();
    state(cx).theme_search = Some(e);
}

impl Global for State {}

fn state(cx: &mut App) -> &mut State {
    if !cx.has_global::<State>() {
        cx.set_global(State::default());
    }
    cx.global_mut::<State>()
}

fn load(cx: &mut App) {
    let st = state(cx);
    if st.loading {
        return;
    }
    st.loading = true;
    cx.spawn(async move |cx| {
        let got = cx.background_spawn(async { addons::fetch_manifest() }).await;
        cx.update(|cx| {
            let st = cx.global_mut::<State>();
            st.loading = false;
            st.manifest = Some(got);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// What the add-on is for, in the user's language (the list's own words are English).
fn description(id: &str) -> Option<&'static str> {
    match id {
        "hyperdownload" => Some(t!("İndirme yöneticisi: bir dosyayı birçok bağlantıyla birden indirir, duraklatılıp kaldığı yerden sürdürülür; torrent ve magnet bağlantılarını da indirir")),
        "hypertask" => Some(t!("Görev yöneticisi: çalışan işlemler, hizmetler ve işlemci, bellek, disk, ağ ve ekran kartı kullanımı")),
        "inalterm" => Some(t!("Terminal: bölünmüş paneller, dosya ağacı, HyperGlass ve Zed temaları")),
        "rustynet" => Some(t!("Ağ araçları: DNS değiştirici, ping, hız testi, yerel ağ cihazları ve uygulama bazlı trafik kontrolü")),
        _ => None,
    }
}

/// Installs or updates `info` with the add-on stopped for it. HyperDownload, when it runs, is asked to end (it saves its list of
/// downloads and takes them up again when it starts), the new version goes in beside the old one, and it is started again when it was
/// running. Before this an update left the old version running until the next start of the PC or of the add-on. Blocking.
pub(crate) fn install_blocking(info: &AddonInfo, progress: &dyn Fn(u64, u64), cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    let hd = info.id == crate::hyperdownload::ID;
    let was_running = hd
        && addons::installed(&info.id).is_some()
        && crate::hyperdownload::running().is_some_and(|rpc| {
            let _ = rpc.call("aria2.shutdown", vec![]);
            true
        });
    if was_running {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while std::time::Instant::now() < until && crate::hyperdownload::running().is_some() {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    let r = addons::install(info, progress, cancelled).map(|_| ());
    // HyperDownload: the browsers learn where its host is
    if r.is_ok() && hd {
        crate::hyperdownload::register_host();
    }
    // (after a failed update too: the old version is still the installed one)
    if was_running {
        let _ = crate::hyperdownload::connect();
    }
    r
}

fn install(info: AddonInfo, cx: &mut App) {
    let id = info.id.clone();
    let done = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let total = info.file().map_or(0, |f| f.size);
    let st = state(cx);
    st.errors.remove(&id);
    st.busy.insert(id.clone(), Busy { done: done.clone(), total, cancel: cancel.clone() });
    // the page shows the progress: it is drawn again now and then while the install runs
    cx.spawn({
        let id = id.clone();
        async move |cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                let going = cx.update(|cx| {
                    cx.refresh_windows();
                    cx.try_global::<State>().is_some_and(|s| s.busy.contains_key(&id))
                });
                if !going {
                    break;
                }
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let (d, c) = (done.clone(), cancel.clone());
        let got = cx
            .background_spawn(async move { install_blocking(&info, &|n, _| d.store(n, Ordering::Relaxed), &|| c.load(Ordering::Relaxed)) })
            .await;
        cx.update(|cx| {
            let st = cx.global_mut::<State>();
            st.busy.remove(&id);
            if let Err(e) = got {
                st.errors.insert(id, e);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Removes an add-on: its running program is ended first, off the interface thread.
///
/// WHY (discussions 825 and 827: "clicking the Remove button did nothing ... I had to manually open Task Manager, locate the process,
/// and end the task before I could remove it"). HyperDownload keeps running in the background after a download, and a browser keeps
/// its host started from the same folder while the extension is on; Windows does not delete a program that is running, so the folder
/// stayed and the button only showed an error under the card. The add-on is asked to end (HyperDownload's own shutdown call, which
/// saves its list), and whatever still runs from its folder a moment later is ended.
fn remove(id: String, cx: &mut App) {
    let task = cx.background_spawn({
        let id = id.clone();
        async move {
            if id == crate::hyperdownload::ID {
                crate::hyperdownload::unregister_host();
                if let Some(rpc) = crate::hyperdownload::running() {
                    let _ = rpc.call("aria2.shutdown", vec![]);
                }
            }
            if let Some(dir) = addons::dir_of(&id) {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while std::time::Instant::now() < until && !rf_win::folder_procs::running_in(&dir).is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                rf_win::folder_procs::end_in(&dir, std::time::Duration::from_secs(3));
            }
            addons::remove(&id)
        }
    });
    cx.spawn(async move |cx| {
        let got = task.await;
        let _ = cx.update(|cx| {
            let st = state(cx);
            match got {
                Ok(()) => {
                    st.errors.remove(&id);
                }
                Err(e) => {
                    st.errors.insert(id, format!("{}: {e}", t!("Kaldırılamadı (program açık olabilir)")));
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn open_url(url: String) {
    if !addons::is_https_url(&url) {
        return;
    }
    std::thread::spawn(move || {
        let _ = rf_win::shell::open(std::path::Path::new(&url));
    });
}

/// HyperDownload's folder for what the browsers hand it (HyperDownload issues 1 and 3). The browser's helper reads it from
/// `host.json`, written again at each change, so it holds from the next download on.
fn download_folder_card(p: &Palette, cx: &mut App) -> AnyElement {
    let s = cx.global::<crate::settings::Settings>();
    let custom = !s.hd_downloads.trim().is_empty();
    let shown = crate::hyperdownload::download_folder(s).map(|d| d.display().to_string()).unwrap_or_default();
    card(
        p,
        L::FolderDown,
        t!("İndirme klasörü"),
        Some(shown.as_str()),
        h_flex()
            .gap_2()
            .children(custom.then(|| {
                button("hd-downloads-reset", p, t!("Varsayılan"), |_, cx| {
                    crate::settings::update(cx, |s| s.hd_downloads.clear());
                    // (off this thread: the registration waits a moment for the add-on's own)
                    let now = cx.global::<crate::settings::Settings>().clone();
                    cx.background_spawn(async move { crate::hyperdownload::register_host_with(&now) }).detach();
                })
            }))
            .child(button("hd-downloads", p, t!("Değiştir…"), |_, cx| {
                let (tx, rx) = futures::channel::oneshot::channel::<Option<std::path::PathBuf>>();
                let title = t!("İndirmelerin klasörünü seçin");
                rf_win::sta::run(move |owner| {
                    let _ = tx.send(rf_win::dialogs::pick(owner, title, rf_win::dialogs::Pick::Folder));
                });
                cx.spawn(async move |cx| {
                    if let Ok(Some(path)) = rx.await {
                        let _ = cx.update(|cx| {
                            crate::settings::update(cx, |s| s.hd_downloads = path.to_string_lossy().into_owned());
                            let now = cx.global::<crate::settings::Settings>().clone();
                            cx.background_spawn(async move { crate::hyperdownload::register_host_with(&now) }).detach();
                        });
                    }
                })
                .detach();
            }))
            .into_any_element(),
    )
}

/// The key of an add-on's browser extension in the page's state (what is busy, what went wrong).
fn extension_key(id: &str) -> String {
    format!("{id}-extension")
}

/// HyperDownload's browser extension, which is not in the browsers' stores yet and so is loaded by hand. What can be done for
/// the user is done here: the extension's folder is put ready (downloaded, checked against the list's SHA-256, in a place that
/// stays), its path is copied, and the browser is opened. The rest is theirs there (the extensions page, Developer mode, "Load
/// unpacked", paste): a browser lets no program add an extension for it, and Chrome does not even open `chrome://extensions`
/// when it is named on its command line (tried 2026-12-05: a new tab came up instead), so the card says the address to type.
///
/// WHY (Discord, 2026-12-04: "i can't load the unpacked extension", after choosing the repository's folder instead of the one
/// inside it; the user: "there is no way to install the extension in HyperDownload's settings").
fn extension_card(info: &AddonInfo, p: &Palette, cx: &mut App) -> Option<AnyElement> {
    info.extension.as_ref()?;
    let key = extension_key(&info.id);
    let busy = state(cx).busy.contains_key(&key);
    let error = state(cx).errors.get(&key).cloned();
    let mut desc = t!("Tarayıcının indirmelerini HyperDownload'a verir. Henüz mağazalarda değil, elle yüklenir: tarayıcınızın düğmesine basın (klasör hazırlanır, yolu panoya kopyalanır, tarayıcı açılır). Tarayıcıda adres çubuğuna chrome://extensions yazın (Edge: edge://extensions, Brave: brave://extensions), Geliştirici modunu açın, \"Paketlenmemiş öğe yükle\"ye basın ve klasör kutusuna yolu yapıştırın.").to_string();
    if let (Some(v), Some(dir)) = (addons::extension_version(&info.id), addons::extension_dir(&info.id)) {
        desc.push('\n');
        desc.push_str(&format!("{} {v} · {}", t!("Hazır olan sürüm:"), dir.display()));
    }
    if let Some(e) = &error {
        desc.push('\n');
        desc.push_str(e);
    }
    let browsers = crate::hyperdownload::browsers();
    if browsers.is_empty() {
        desc.push('\n');
        desc.push_str(t!("Chrome, Edge, Brave, Yandex Browser, Vivaldi ya da Opera bulunamadı."));
    }
    let control: AnyElement = if busy {
        div().text_sm().text_color(p.text_secondary).child(t!("Hazırlanıyor…")).into_any_element()
    } else {
        let mut row = h_flex().gap_2();
        for b in browsers {
            let (info, exe) = (info.clone(), b.exe);
            row = row.child(button(SharedString::from(format!("hd-extension-{}", b.name)), p, b.name, move |_, cx| load_extension(info.clone(), exe.clone(), cx)));
        }
        row.into_any_element()
    };
    Some(card(p, L::Puzzle, t!("Tarayıcı uzantısı"), Some(&desc), control))
}

/// A browser's button of [`extension_card`]: the folder ready (as it is when it already is this version's), its path on the
/// clipboard, the browser open.
fn load_extension(info: AddonInfo, exe: std::path::PathBuf, cx: &mut App) {
    let key = extension_key(&info.id);
    let st = state(cx);
    st.errors.remove(&key);
    st.busy.insert(key.clone(), Busy { done: Arc::new(AtomicU64::new(0)), total: 0, cancel: Arc::new(AtomicBool::new(false)) });
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let got = cx
            .background_spawn(async move {
                match (addons::extension_version(&info.id), addons::extension_dir(&info.id)) {
                    (Some(v), Some(dir)) if v == info.version => Ok(dir),
                    _ => addons::install_extension(&info, &|| false),
                }
            })
            .await;
        cx.update(|cx| {
            let failed = match got {
                Ok(dir) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(dir.to_string_lossy().into_owned()));
                    std::process::Command::new(&exe).spawn().err().map(|e| format!("{}: {e}", exe.display()))
                }
                Err(e) => Some(e),
            };
            let st = cx.global_mut::<State>();
            st.busy.remove(&key);
            if let Some(e) = failed {
                st.errors.insert(key, e);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The symbol of an add-on's tile (the page had one picture for all of them).
fn symbol(id: &str) -> L {
    match id {
        "hyperdownload" => L::CloudDownload,
        "hypertask" => L::Activity,
        "inalterm" => L::SquareTerminal,
        "rustynet" => L::Network,
        _ => L::Package,
    }
}

/// A button of a store card. `primary` is the card's one main action (accent filled); the others are quiet. Tab reaches it, and
/// the focus ring shows where it stands (the plain `button` has none).
fn action(id: impl Into<ElementId>, p: &Palette, label: impl Into<SharedString>, primary: bool, run: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let ring = p.text;
    let base = div()
        .id(id)
        .h(px(32.))
        .px_4()
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .rounded(crate::theme::RADIUS_SM)
        .border_1()
        .text_sm()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_color(ring))
        .active(|s| s.opacity(0.8));
    let base = if primary {
        let accent = p.accent;
        base.bg(accent).border_color(accent).text_color(p.accent_text).font_weight(FontWeight::MEDIUM).hover(|s| s.opacity(0.9))
    } else {
        base.bg(p.hover).border_color(p.border).hover(|s| s.bg(p.pressed))
    };
    base.child(label.into()).on_click(move |_, window, cx| run(window, cx)).into_any_element()
}

/// The small pill of a card: who made it, "Installed", "Experimental".
pub(crate) fn pill(p: &Palette, icon: Option<L>, text: impl Into<SharedString>, tint: bool) -> AnyElement {
    let (fg, bg, line) = if tint { (p.accent, p.accent.opacity(0.14), p.accent.opacity(0.0)) } else { (p.text_secondary, p.hover, p.border) };
    h_flex()
        .flex_shrink_0()
        .h(px(20.))
        .px(px(7.))
        .gap_1()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(line)
        .bg(bg)
        .text_size(px(11.))
        .text_color(fg)
        .whitespace_nowrap()
        .children(icon.map(|i| Icon::new(i).size(px(11.)).text_color(fg)))
        .child(text.into())
        .into_any_element()
}

/// The maker's badge: "rustyfiles" (accent) or "Community · author" (neutral).
pub(crate) fn maker_badge(p: &Palette, maker: addons::Maker, author: Option<&str>) -> AnyElement {
    match maker {
        addons::Maker::Rustyfiles => pill(p, Some(L::BadgeCheck), "rustyfiles", true),
        addons::Maker::Community => {
            let who = author.map(str::trim).filter(|a| !a.is_empty());
            let text = match who {
                Some(a) => format!("{} · {a}", t!("Topluluk")),
                None => t!("Topluluk").to_string(),
            };
            pill(p, Some(L::Users), text, false)
        }
    }
}

/// A store card's frame: it takes the width the grid gives it and the height of the tallest in its row.
pub(crate) fn tile(p: &Palette) -> Div {
    v_flex().flex_1().min_w_0().gap_3().p_4().rounded(crate::theme::RADIUS).bg(p.hover).border_1().border_color(p.border)
}

/// Cards in rows of `cols` of equal width. A row that is not full gets empty places, so the last card keeps the width of the others.
pub(crate) fn grid(cards: Vec<AnyElement>, cols: usize) -> AnyElement {
    let cols = cols.max(1);
    let mut rows = v_flex().w_full().gap_3();
    let mut it = cards.into_iter().peekable();
    while it.peek().is_some() {
        let mut row = h_flex().w_full().gap_3().items_stretch();
        for n in 0..cols {
            row = row.child(match it.next() {
                Some(c) => v_flex().flex_1().min_w_0().child(c).into_any_element(),
                None => div().id(SharedString::from(format!("grid-gap-{n}"))).flex_1().min_w_0().into_any_element(),
            });
        }
        rows = rows.child(row);
    }
    rows.into_any_element()
}

/// How many cards fit in a row of the Settings pane: two, three when it is wide, one when it is narrow. A pane not measured yet gets two.
pub(crate) fn columns(cx: &mut App) -> usize {
    match crate::settings_view::content_width(cx) {
        w if w <= 0.0 => 2,
        w if w >= 900.0 => 3,
        w if w >= 560.0 => 2,
        _ => 1,
    }
}

/// A section's title, with the number of what it holds.
pub(crate) fn heading(p: &Palette, title: &str, note: Option<String>) -> AnyElement {
    h_flex()
        .pt_5()
        .pb_1()
        .gap_2()
        .items_baseline()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title.to_string()))
        .children(note.map(|n| div().text_xs().text_color(p.text_secondary).child(n)))
        .into_any_element()
}

/// A page's empty, loading or failed state: a symbol, what is the matter, what to do.
pub(crate) fn notice(p: &Palette, icon: L, title: &str, body: Option<&str>, control: Option<AnyElement>) -> AnyElement {
    v_flex()
        .w_full()
        .items_center()
        .gap_2()
        .px_4()
        .py_6()
        .rounded(crate::theme::RADIUS)
        .border_1()
        .border_color(p.border)
        .child(Icon::new(icon).size(px(24.)).text_color(p.text_tertiary))
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(title.to_string()))
        .children(body.map(|b| div().max_w(px(460.)).text_xs().text_center().text_color(p.text_secondary).child(b.to_string())))
        .children(control.map(|c| div().pt_1().child(c)))
        .into_any_element()
}

/// A download's progress: a thin bar under the card's words.
pub(crate) fn progress_bar(p: &Palette, fraction: Option<f32>) -> AnyElement {
    let track = div().w_full().h(px(4.)).rounded_full().bg(p.border).overflow_hidden();
    match fraction {
        Some(f) => track.child(div().h_full().rounded_full().bg(p.accent).w(relative(f.clamp(0.02, 1.0)))).into_any_element(),
        // (size not known: a part of the bar stands for the work going on)
        None => track.child(div().h_full().rounded_full().bg(p.accent).w(relative(0.3))).into_any_element(),
    }
}

/// One add-on's card of the store.
fn addon_card(info: &AddonInfo, p: &Palette, cx: &mut App) -> AnyElement {
    let id = info.id.clone();
    let have = addons::installed(&id);
    let busy = state(cx).busy.get(&id).map(|b| (b.done.load(Ordering::Relaxed), b.total, b.cancel.clone()));
    let error = state(cx).errors.get(&id).cloned();
    let available = info.file().is_some();
    let update = available && have.as_ref().is_some_and(|h| addons::newer(&info.version, &h.version));

    let mut badges = h_flex().gap_1p5().flex_wrap().items_center().child(maker_badge(p, info.maker(), info.author.as_deref()));
    if info.experimental {
        badges = badges.child(crate::settings_view::experimental_pill(p));
    }
    let head = h_flex()
        .gap_3()
        .items_start()
        .child(
            div()
                .flex_shrink_0()
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(crate::theme::RADIUS)
                .bg(p.accent.opacity(0.14))
                .child(Icon::new(symbol(&id)).size(px(22.)).text_color(p.accent)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(info.name.clone()))
                .child(badges),
        );

    let mut meta = h_flex().gap_x_3().gap_y_1().flex_wrap().items_center().text_xs().text_color(p.text_tertiary);
    meta = meta.child(format!("v{}", info.version)).child(info.license.clone());
    if let Some(f) = info.file().filter(|f| f.size > 0) {
        meta = meta.child(format!("{:.1} MB", f.size as f64 / 1e6));
    }
    if !info.source.is_empty() {
        let source = info.source.clone();
        meta = meta.child(
            h_flex()
                .id(SharedString::from(format!("addon-source-{id}")))
                .gap_1()
                .items_center()
                .text_color(p.accent)
                .cursor_pointer()
                .tab_index(0)
                .hover(|s| s.underline())
                .child(Icon::new(L::ExternalLink).size(px(11.)).text_color(p.accent))
                .child(t!("Kaynak kodu"))
                .on_click(move |_, _, _| open_url(source.clone())),
        );
    }

    let mut state_pills = h_flex().gap_1p5().flex_wrap().items_center();
    if let Some(h) = &have {
        state_pills = state_pills.child(pill(p, Some(L::CircleCheck), format!("{} {}", t!("Kurulu"), h.version), false));
    }
    if update {
        state_pills = state_pills.child(pill(p, Some(L::ArrowUp), format!("{} {}", t!("Yeni sürüm:"), info.version), true));
    }

    let footer: AnyElement = match (&busy, &have) {
        (Some((done, total, cancel)), _) => {
            let (done, total, cancel) = (*done, *total, cancel.clone());
            let text = if total > 0 { format!("{} {}%", t!("İndiriliyor"), (done * 100 / total.max(1)).min(100)) } else { format!("{} {:.1} MB", t!("İndiriliyor"), done as f64 / 1e6) };
            let fraction = (total > 0).then(|| done as f32 / total as f32);
            v_flex()
                .gap_2()
                .child(progress_bar(p, fraction))
                .child(
                    h_flex().gap_2().items_center().justify_between().child(div().text_sm().text_color(p.text_secondary).child(text)).child(action(
                        SharedString::from(format!("addon-cancel-{id}")),
                        p,
                        t!("İptal"),
                        false,
                        move |_, _| cancel.store(true, Ordering::Relaxed),
                    )),
                )
                .into_any_element()
        }
        (None, Some(h)) => {
            let mut row = h_flex().gap_2().flex_wrap().items_center();
            // a program of its own (HyperTask): opened from here. It had no other way in (Discord, 2026-12-10: "I don't even know how
            // to start it"). HyperDownload is not: it runs in the background and its window is the app's Downloads page.
            let program = (id != crate::hyperdownload::ID).then(|| addons::program(&id)).flatten();
            let can_open = program.is_some();
            if let Some(exe) = program {
                row = row.child(action(SharedString::from(format!("addon-open-{id}")), p, t!("Aç"), !update, move |_, cx| {
                    // (the add-on takes rustyfiles' theme and language for its first frame: HyperTask's README)
                    let s = cx.global::<crate::settings::Settings>();
                    let theme = match s.theme {
                        crate::settings::ThemePref::System => "system",
                        crate::settings::ThemePref::Light => "light",
                        crate::settings::ThemePref::Dark => "dark",
                        crate::settings::ThemePref::Black => "black",
                    };
                    let args = ["--theme".to_string(), theme.to_string(), "--lang".to_string(), s.language.code().to_string()];
                    let exe = exe.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = std::process::Command::new(&exe).args(&args).spawn() {
                            log::warn!("add-on: could not start {}: {e}", exe.display());
                        }
                    });
                }));
            }
            if update {
                let i = info.clone();
                row = row.child(action(SharedString::from(format!("addon-update-{id}")), p, t!("Güncelle"), true, move |_, cx| install(i.clone(), cx)));
            }
            let _ = (h, can_open);
            let rid = id.clone();
            row.child(action(SharedString::from(format!("addon-remove-{id}")), p, t!("Kaldır"), false, move |_, cx| remove(rid.clone(), cx))).into_any_element()
        }
        (None, None) if available => {
            let i = info.clone();
            h_flex().child(action(SharedString::from(format!("addon-install-{id}")), p, t!("Kur"), true, move |_, cx| install(i.clone(), cx))).into_any_element()
        }
        (None, None) => div().text_xs().text_color(p.text_secondary).child(t!("Bu işlemci için henüz bir sürümü yok.")).into_any_element(),
    };

    tile(p)
        .child(head)
        .child(div().flex_1().text_xs().text_color(p.text_secondary).child(description(&id).map(str::to_string).unwrap_or_default()))
        .child(meta)
        .children((have.is_some() || update).then_some(state_pills))
        .children(error.map(|e| div().text_xs().text_color(p.danger).child(e)))
        .child(footer)
        .into_any_element()
}

// ---------------------------------------------------------------- themes

/// One theme's card: its colours as a strip, its words, and the button for where it stands (Install, Apply, Remove).
fn theme_card(info: &ThemeInfo, p: &Palette, cx: &mut App) -> AnyElement {
    let key = theme_key(&info.id);
    let have = themes_market::installed(&info.id);
    let applied = have && cx.global::<crate::settings::Settings>().theme_folder == info.id;
    let busy = state(cx).busy.contains_key(&key);
    let error = state(cx).errors.get(&key).cloned();

    let colors: Vec<gpui_kit::Hsla> = info.colors.iter().filter_map(|c| crate::themes::parse_hex(c)).collect();
    let strip = h_flex()
        .w_full()
        .h(px(52.))
        .rounded(crate::theme::RADIUS_SM)
        .border_1()
        .border_color(p.border)
        .overflow_hidden()
        .children(colors.into_iter().enumerate().map(|(n, c)| {
            // (the first colour is the theme's ground, so it gets the most of the strip)
            if n == 0 { div().h_full().flex_shrink_0().w(relative(0.5)).bg(c) } else { div().h_full().flex_1().bg(c) }
        }));

    let mut pills = h_flex().gap_1p5().flex_wrap().items_center().child(maker_badge(p, info.maker(), short_author(info.author.as_deref()).as_deref()));
    if applied {
        pills = pills.child(pill(p, Some(L::Check), t!("Uygulanıyor"), true));
    } else if have {
        pills = pills.child(pill(p, Some(L::CircleCheck), t!("Kurulu"), false));
    }

    let id = info.id.clone();
    let footer: AnyElement = if busy {
        div().text_sm().text_color(p.text_secondary).child(t!("Hazırlanıyor…")).into_any_element()
    } else if have {
        let (apply_id, remove_id) = (id.clone(), id.clone());
        let mut row = h_flex().gap_2().flex_wrap().items_center();
        if !applied {
            row = row.child(action(SharedString::from(format!("theme-apply-{id}")), p, t!("Uygula"), true, move |_, cx| {
                let n = apply_id.clone();
                crate::settings::update(cx, |s| s.theme_folder = n)
            }));
        }
        row.child(action(SharedString::from(format!("theme-remove-{id}")), p, t!("Kaldır"), false, move |_, cx| remove_theme(remove_id.clone(), cx))).into_any_element()
    } else {
        let i = info.clone();
        h_flex().child(action(SharedString::from(format!("theme-install-{id}")), p, t!("Kur"), true, move |_, cx| install_theme(i.clone(), cx))).into_any_element()
    };

    tile(p)
        .child(strip)
        .child(
            v_flex()
                .gap_1()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(info.name.clone()))
                .child(pills),
        )
        .child(div().flex_1().text_xs().text_color(p.text_secondary).child(info.description.clone()))
        .child(div().text_xs().text_color(p.text_tertiary).child(format!("v{}", info.version)))
        .children(error.map(|e| div().text_xs().text_color(p.danger).child(e)))
        .child(footer)
        .into_any_element()
}

/// A long author line ("A, B, C") would push the card's badge past its edge: at most 26 characters, with "…".
fn short_author(a: Option<&str>) -> Option<String> {
    let a = a?.trim();
    Some(if a.chars().count() > 26 { format!("{}…", a.chars().take(25).collect::<String>().trim_end()) } else { a.to_string() })
}

/// The key of a theme in the page's state (what is busy, what went wrong); an add-on's id never has a colon.
fn theme_key(id: &str) -> String {
    format!("theme:{id}")
}

fn load_themes(cx: &mut App) {
    let st = state(cx);
    if st.themes_loading {
        return;
    }
    st.themes_loading = true;
    cx.spawn(async move |cx| {
        let got = cx.background_spawn(async { themes_market::fetch_list() }).await;
        cx.update(|cx| {
            let st = cx.global_mut::<State>();
            st.themes_loading = false;
            st.theme_hay = match &got {
                Ok(l) => l.themes.iter().map(|t| rf_core::entry::fold_case(&format!("{} {}", t.name, t.author.as_deref().unwrap_or("")))).collect(),
                Err(_) => Vec::new(),
            };
            st.themes = Some(got);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Brings a theme into the themes folder, off the interface thread. It is not applied: that is the next click.
fn install_theme(info: ThemeInfo, cx: &mut App) {
    let key = theme_key(&info.id);
    let st = state(cx);
    st.errors.remove(&key);
    st.busy.insert(key.clone(), Busy { done: Arc::new(AtomicU64::new(0)), total: 0, cancel: Arc::new(AtomicBool::new(false)) });
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let id = info.id.clone();
        let got = cx
            .background_spawn(async move {
                let root = crate::themes::dir().ok_or("no folder for themes")?;
                themes_market::install_in(&root, &info, &|| false)
            })
            .await;
        cx.update(|cx| {
            // (a theme that is the one in use is read again: its colours may have changed)
            if got.is_ok() && cx.global::<crate::settings::Settings>().theme_folder == id {
                crate::themes::set("");
                crate::themes::set(&id);
            }
            let st = cx.global_mut::<State>();
            st.busy.remove(&key);
            if let Err(e) = got {
                st.errors.insert(key, e);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Removes a theme's folder; when it is the theme in use, the built-in look comes back first.
fn remove_theme(id: String, cx: &mut App) {
    if cx.global::<crate::settings::Settings>().theme_folder == id {
        crate::settings::update(cx, |s| s.theme_folder.clear());
    }
    let key = theme_key(&id);
    let task = cx.background_spawn(async move {
        let root = crate::themes::dir().ok_or("no folder for themes")?;
        themes_market::remove_in(&root, &id)
    });
    cx.spawn(async move |cx| {
        let got = task.await;
        let _ = cx.update(|cx| {
            let st = state(cx);
            match got {
                Ok(()) => {
                    st.errors.remove(&key);
                }
                Err(e) => {
                    st.errors.insert(key, e);
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The search box and the Dark / Light / All choice over the store's themes.
fn theme_toolbar(p: &Palette, search: Option<&Entity<InputState>>, filter: ThemeFilter) -> AnyElement {
    let chip = |id: &'static str, label: &str, me: ThemeFilter| {
        let on = filter == me;
        div()
            .id(id)
            .h(px(28.))
            .px_3()
            .flex()
            .items_center()
            .rounded_full()
            .border_1()
            .border_color(if on { p.accent.opacity(0.0) } else { p.border })
            .bg(if on { p.accent.opacity(0.14) } else { p.hover })
            .text_xs()
            .text_color(if on { p.accent } else { p.text_secondary })
            .font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL })
            .cursor_pointer()
            .tab_index(0)
            .hover(move |s| s.bg(if on { p.accent.opacity(0.2) } else { p.pressed }))
            .child(label.to_string())
            .on_click(move |_, _, cx| {
                let st = state(cx);
                st.theme_filter = me;
                st.theme_shown = THEMES_AT_FIRST;
                cx.refresh_windows();
            })
    };
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_3()
        .items_center()
        .children(search.map(|e| {
            h_flex()
                .h(px(32.))
                .w(px(280.))
                .max_w_full()
                .px_2()
                .gap_1()
                .items_center()
                .rounded(crate::theme::RADIUS_SM)
                .bg(p.hover)
                .border_1()
                .border_color(p.border)
                .child(Icon::new(L::Search).size(px(14.)).flex_shrink_0().text_color(p.text_secondary))
                .child(crate::text_menu::input(e).appearance(false).cleanable(true))
        }))
        .child(
            h_flex()
                .gap_1p5()
                .child(chip("themes-all", t!("Tümü"), ThemeFilter::All))
                .child(chip("themes-dark", t!("Koyu"), ThemeFilter::Dark))
                .child(chip("themes-light", t!("Aydınlık"), ThemeFilter::Light)),
        )
        .into_any_element()
}

/// The Themes part of the page.
fn themes_section(p: &Palette, cols: usize, cx: &mut App) -> Vec<AnyElement> {
    if state(cx).themes.is_none() {
        load_themes(cx);
    }
    let list = state(cx).themes.clone();
    let mut out = Vec::new();
    match list {
        None => {
            out.push(heading(p, t!("Temalar"), None));
            out.push(notice(p, L::LoaderCircle, t!("Tema listesi okunuyor…"), None, None));
        }
        Some(Err(e)) => {
            out.push(heading(p, t!("Temalar"), None));
            out.push(notice(
                p,
                L::CircleAlert,
                t!("Tema listesi okunamadı"),
                Some(&e),
                Some(action("themes-retry", p, t!("Yeniden dene"), true, |_, cx| {
                    state(cx).themes = None;
                    load_themes(cx);
                })),
            ));
        }
        Some(Ok(list)) => {
            let total = list.themes.len();
            let search = state(cx).theme_search.clone();
            let query = search.as_ref().map(|e| e.read(cx).value().trim().to_string()).unwrap_or_default();
            let (filter, shown) = {
                let st = state(cx);
                // (a new search starts at the first cards again)
                if query != st.theme_query {
                    st.theme_query = query.clone();
                    st.theme_shown = THEMES_AT_FIRST;
                }
                (st.theme_filter, st.theme_shown.max(THEMES_AT_FIRST))
            };
            let hits = matching_themes(&list.themes, &state(cx).theme_hay, &query, filter);
            let note = match total {
                0 => None,
                n if hits.len() == n => Some(n.to_string()),
                n => Some(format!("{} / {n}", hits.len())),
            };
            out.push(heading(p, t!("Temalar"), note));
            if list.themes.is_empty() {
                out.push(notice(p, L::Palette, t!("Şu an kurulabilecek bir tema yok."), Some(t!("Kendi temanızı Ayarlar › Görünüm › Tema klasörü'nden de kullanabilirsiniz.")), None));
            } else {
                out.push(theme_toolbar(p, search.as_ref(), filter));
                if hits.is_empty() {
                    out.push(notice(p, L::SearchX, t!("Eşleşen tema yok"), Some(t!("Başka bir ad ya da yapımcı yazın, ya da süzgeci Tümü yapın.")), None));
                } else {
                    let cards: Vec<AnyElement> = hits.iter().take(shown).map(|&i| theme_card(&list.themes[i], p, cx)).collect();
                    out.push(grid(cards, cols));
                    if hits.len() > shown {
                        let more = hits.len() - shown;
                        out.push(
                            h_flex()
                                .w_full()
                                .justify_center()
                                .items_center()
                                .gap_3()
                                .pt_1()
                                .child(action("themes-more", p, t!("Daha fazla göster"), false, |_, cx| {
                                    let st = state(cx);
                                    st.theme_shown = st.theme_shown.max(THEMES_AT_FIRST) + THEMES_AT_FIRST;
                                    cx.refresh_windows();
                                }))
                                .child(div().text_xs().text_color(p.text_secondary).child(format!("{shown} / {}", shown + more)))
                                .into_any_element(),
                        );
                    }
                }
            }
        }
    }
    out
}

pub fn page(p: &Palette, cx: &mut App) -> Vec<AnyElement> {
    if state(cx).manifest.is_none() {
        load(cx);
    }
    let mut out: Vec<AnyElement> = vec![
        v_flex()
            .pb_1()
            // (the page's title, "Eklenti mağazası", is the Settings shell's own)
            .child(div().max_w(px(640.)).text_sm().text_color(p.text_secondary).child(t!("Eklentiler rustyfiles'a ayrı programlar olarak eklenir: yalnızca siz kurunca indirilir, rustyfiles'ın listesindeki parmak iziyle (SHA-256) denetlenir ve istediğiniz zaman kaldırılır.")))
            .into_any_element(),
    ];
    let st = state(cx);
    let manifest = match &st.manifest {
        None => {
            out.push(notice(p, L::LoaderCircle, t!("Eklenti listesi okunuyor…"), None, None));
            return out;
        }
        Some(Err(e)) => {
            let e = e.clone();
            out.push(notice(
                p,
                L::CircleAlert,
                t!("Eklenti listesi okunamadı"),
                Some(&e),
                Some(action("addons-retry", p, t!("Yeniden dene"), true, |_, cx| {
                    state(cx).manifest = None;
                    load(cx);
                })),
            ));
            return out;
        }
        Some(Ok(m)) => m.clone(),
    };
    out.push(heading(p, t!("Eklentiler"), (!manifest.addons.is_empty()).then(|| manifest.addons.len().to_string())));
    if manifest.addons.is_empty() {
        out.push(notice(p, L::Package, t!("Şu an kurulabilecek bir eklenti yok."), Some(t!("Yeni eklentiler çıkınca burada görünür.")), None));
    }
    let cols = columns(cx);
    let cards: Vec<AnyElement> = manifest.addons.iter().map(|info| addon_card(info, p, cx)).collect();
    if !cards.is_empty() {
        out.push(grid(cards, cols));
    }
    // what belongs to an installed HyperDownload: below the grid, where the settings of an add-on are
    if let Some(info) = manifest.addons.iter().find(|i| i.id == crate::hyperdownload::ID)
        && addons::installed(&info.id).is_some()
    {
        out.push(heading(p, t!("HyperDownload ayarları"), None));
        out.push(download_folder_card(p, cx));
        let own = cx.global::<crate::settings::Settings>().hd_own_window;
        out.push(card(
            p,
            L::PictureInPicture2,
            t!("İndirilenler ayrı pencerede açılsın"),
            Some(t!("Kenar çubuğundaki HyperDownload satırı, sayfayı sekme yerine kendi penceresinde açar")),
            crate::settings_view::switch("hd-own-window", p, own, move |_, cx| crate::settings::update(cx, |s| s.hd_own_window = !own)),
        ));
        out.extend(extension_card(info, p, cx));
    }
    out.extend(themes_section(p, cols, cx));
    let _ = v_flex;
    out
}

#[cfg(test)]
mod tests {
    use super::{ThemeFilter, ThemeInfo, matching_themes};
    use serde_json::json;

    fn theme(name: &str, author: &str, appearance: Option<&str>) -> ThemeInfo {
        serde_json::from_value(json!({"id": name, "name": name, "author": author, "version": "1", "appearance": appearance,
                                       "file": {"url": "u", "sha256": "s"}}))
        .unwrap()
    }

    /// The store's search looks in name and author (every word, any case), the filter in the appearance; a theme that states none
    /// shows under both.
    #[test]
    fn the_theme_search_and_filter_pick_the_right_cards() {
        let list = vec![theme("Nord Ice", "Ann Lee", Some("dark")), theme("Paper", "Bo", Some("light")), theme("Plain", "Cy", None)];
        let hay: Vec<String> = list.iter().map(|t| rf_core::entry::fold_case(&format!("{} {}", t.name, t.author.as_deref().unwrap_or("")))).collect();
        assert_eq!(matching_themes(&list, &hay, "", ThemeFilter::All), vec![0, 1, 2]);
        assert_eq!(matching_themes(&list, &hay, "", ThemeFilter::Dark), vec![0, 2]);
        assert_eq!(matching_themes(&list, &hay, "", ThemeFilter::Light), vec![1, 2]);
        assert_eq!(matching_themes(&list, &hay, "NORD lee", ThemeFilter::All), vec![0]);
        assert!(matching_themes(&list, &hay, "nord", ThemeFilter::Light).is_empty());
    }
}
