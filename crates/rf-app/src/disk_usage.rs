//! Disk usage page (Location::DiskUsage): where the space under a folder or drive goes.
//! The walk is [`rf_win::diskusage`] (below-normal priority, closing the tab stops it); this
//! file draws the result: the current folder's children as a list, biggest first, and as a
//! squarified treemap (folders show their own children inside them, one level deep). A second tab finds duplicate files under the
//! folder shown (`disk_dupes`, issue 1378).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::format;
use rf_core::treemap::{Rect, squarify};
use rf_win::diskusage::{DiskScan, DiskTree, Metric};

use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::icons;
use crate::t;
use crate::theme::{self, Palette};

/// Rows in the list (the biggest ones; the treemap shows the rest by area).
const LIST_MAX: usize = 400;
/// Rectangles smaller than this (either side) are not drawn.
const MIN_RECT: f32 = 3.;
/// Height of a folder's name strip inside the treemap.
const HEAD_H: f32 = 17.;
/// A folder rectangle shows its children when it is at least this big.
const NEST_MIN: (f32, f32) = (70., 46.);

/// Tab and breadcrumb title: "Disk kullanımı — Windows".
pub fn title(root: &std::path::Path) -> String {
    format!("{} — {}", t!("Disk kullanımı"), rf_core::history::display_name(root))
}

pub enum DiskEvent {
    /// Open this path's folder in a normal view with the item selected.
    ShowInFolder(PathBuf),
    /// Open this folder in a new tab, and leave this tab on the analysis (issue 35: "investigating a large subfolder ruins your
    /// current analysis progress because you lose the broader disk usage view and have to trigger a rescan all over again").
    OpenInNewTab(PathBuf),
}

impl EventEmitter<DiskEvent> for DiskUsageView {}

/// The page's tabs: where the space goes, duplicates (issue 1378), and smart cleanup presets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Usage,
    Duplicates,
    Cleanup,
}

/// One drawn rectangle of the treemap.
struct Cell {
    id: u32,
    rect: Rect,
    /// A folder's name strip (its children are separate cells inside it).
    head: bool,
    nested: bool,
}

pub struct DiskUsageView {
    root: PathBuf,
    scan: Option<DiskScan>,
    /// (entries, bytes) while walking.
    progress: (u64, u64),
    /// (shared: the Duplicates tab's search reads it on its own thread)
    tree: Option<Arc<DiskTree>>,
    tab: Tab,
    dupes: Option<Entity<crate::disk_dupes::DupesView>>,
    _dupes_sub: Option<Subscription>,
    cleanup_presets: Vec<crate::cleanup_presets::CleanupPreset>,
    cleanup_stats: Vec<crate::cleanup_presets::PresetStats>,
    cleanup_loaded: bool,
    cur: u32,
    metric: Metric,
    /// Children of `cur`, biggest first.
    kids: Vec<u32>,
    selected: HashSet<u32>,
    anchor: Option<usize>,
    hover: Option<u32>,
    /// Size of the treemap area, measured while drawing.
    area: Size<Pixels>,
    cells: Option<((u32, Metric, i32, i32), Vec<Cell>)>,
    started: std::time::Instant,
    /// The folders the mouse's Back button came up from, the last one first: its Forward button goes down them again (issue 1495).
    ahead: Vec<u32>,
    /// The folder that was shown when F5 started a new scan: shown again when the new tree arrives (issue 2172).
    reopen: Option<PathBuf>,
    focus: FocusHandle,
    freed: u64,
    _poll: Option<Task<()>>,
}

impl DiskUsageView {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            // on a spinning NTFS disk with the administrator switch on, the file table comes first (#1155); the walk is the fallback
            scan: Some(DiskScan::start_with(root.clone(), crate::admin_helper::fast_tree)),
            root,
            progress: (0, 0),
            tree: None,
            tab: Tab::Usage,
            dupes: None,
            _dupes_sub: None,
            cleanup_presets: crate::cleanup_presets::default_presets(),
            cleanup_stats: Vec::new(),
            cleanup_loaded: false,
            cur: 0,
            metric: Metric::Logical,
            kids: Vec::new(),
            selected: HashSet::new(),
            anchor: None,
            hover: None,
            area: size(px(600.), px(400.)),
            cells: None,
            started: std::time::Instant::now(),
            ahead: Vec::new(),
            reopen: None,
            focus: cx.focus_handle(),
            freed: 0,
            _poll: None,
        };
        this.poll(cx);
        this
    }

    /// F5 in the analysis: the folder is measured again (issue 2172: F5 did nothing here), and the folder on screen is shown again
    /// once the new tree is there. A scan still running is dropped, which stops it.
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scan.is_some() {
            return;
        }
        self.reopen = self.tree.as_ref().map(|t| t.path(self.cur));
        self.scan = Some(DiskScan::start_with(self.root.clone(), crate::admin_helper::fast_tree));
        self.tree = None;
        self.progress = (0, 0);
        self.cur = 0;
        self.kids.clear();
        self.selected.clear();
        self.anchor = None;
        self.hover = None;
        self.cells = None;
        self.ahead.clear();
        self.freed = 0;
        self.started = std::time::Instant::now();
        self.poll(cx);
        cx.notify();
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Watches the walk: the counters 20 times a second (they are atomics: reading them costs nothing, and four updates a second
    /// looked stuck next to the copy cards, a Discord report), the finished tree when it arrives.
    fn poll(&mut self, cx: &mut Context<Self>) {
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(50)).await;
                let Ok(done) = this.update(cx, |v, cx| {
                    let Some(scan) = &v.scan else { return true };
                    v.progress = scan.progress();
                    if let Some(t) = scan.take() {
                        // (after F5, the folder that was on screen, if it is still there)
                        v.cur = v.reopen.take().and_then(|p| t.find(&p)).unwrap_or(0);
                        v.tree = Some(Arc::new(t));
                        v.scan = None;
                        v.refresh_kids();
                        cx.notify();
                        return true;
                    }
                    cx.notify();
                    false
                }) else {
                    return;
                };
                if done {
                    return;
                }
            }
        }));
    }

    /// What the Duplicates tab searches: the tree, the folder shown, and its path.
    pub(crate) fn search_target(&self) -> Option<(Arc<DiskTree>, u32, PathBuf)> {
        let t = self.tree.as_ref()?;
        Some((t.clone(), self.cur, t.path(self.cur)))
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if tab == Tab::Duplicates && self.dupes.is_none() {
            let me = cx.entity().downgrade();
            let view = cx.new(|_| crate::disk_dupes::DupesView::new(me));
            self._dupes_sub = Some(cx.subscribe(&view, |_, _, ev: &DiskEvent, cx| match ev {
                DiskEvent::ShowInFolder(p) => cx.emit(DiskEvent::ShowInFolder(p.clone())),
                DiskEvent::OpenInNewTab(p) => cx.emit(DiskEvent::OpenInNewTab(p.clone())),
            }));
            self.dupes = Some(view);
        }
        if tab == Tab::Cleanup && !self.cleanup_loaded {
            self.scan_cleanup_presets(cx);
        }
        self.tab = tab;
        cx.notify();
    }

    fn scan_cleanup_presets(&mut self, cx: &mut Context<Self>) {
        if self.cleanup_presets.is_empty() {
            self.cleanup_presets = crate::cleanup_presets::default_presets();
        }
        self.cleanup_stats = vec![crate::cleanup_presets::PresetStats { scanning: true, ..Default::default() }; self.cleanup_presets.len()];
        self.cleanup_loaded = true;
        for (i, preset) in self.cleanup_presets.iter().enumerate() {
            let kind = preset.kind.clone();
            let (tx, rx) = futures::channel::oneshot::channel();
            std::thread::Builder::new()
                .name("rf-clean-scan".into())
                .spawn(move || {
                    let _ = tx.send(crate::cleanup_presets::scan_preset(&kind));
                })
                .ok();
            cx.spawn(async move |this, cx| {
                let (bytes, files) = rx.await.unwrap_or((0, 0));
                let _ = this.update(cx, |v, cx| {
                    if let Some(st) = v.cleanup_stats.get_mut(i) {
                        st.bytes = bytes;
                        st.files = files;
                        st.scanning = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn confirm_clean_preset(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preset) = self.cleanup_presets.get(ix) else { return };
        let Some(stats) = self.cleanup_stats.get(ix) else { return };
        if stats.cleaning || stats.scanning {
            return;
        }
        let kind = preset.kind.clone();
        let title = format!("{}?", preset.title);
        let msg = format!(
            "{} ({} {})",
            format::size(stats.bytes),
            count(stats.files),
            t!("öğe temizlenecek; kullanımdaki dosyalar atlanır.")
        );
        let me = cx.entity().downgrade();
        crate::prompt::show(
            title,
            Some(msg),
            None,
            vec![
                crate::prompt::Button::new(t!("Temizle"), crate::prompt::Kind::Danger, move |_, _, cx| {
                    let kind = kind.clone();
                    let me2 = me.clone();
                    let _ = me.update(cx, |v, cx| {
                        if let Some(st) = v.cleanup_stats.get_mut(ix) {
                            st.cleaning = true;
                            cx.notify();
                        }
                        let (tx, rx) = futures::channel::oneshot::channel();
                        std::thread::Builder::new()
                            .name("rf-clean-run".into())
                            .spawn(move || {
                                let res = crate::cleanup_presets::clean_preset(&kind);
                                let after = crate::cleanup_presets::scan_preset(&kind);
                                let _ = tx.send((res, after));
                            })
                            .ok();
                        cx.spawn(async move |_, cx| {
                            if let Ok(((freed, _, skipped), (bytes, files))) = rx.await {
                                let _ = me2.update(cx, |v, cx| {
                                    v.freed = v.freed.saturating_add(freed);
                                    if let Some(st) = v.cleanup_stats.get_mut(ix) {
                                        st.bytes = bytes;
                                        st.files = files;
                                        st.cleaning = false;
                                        st.last_skipped = skipped;
                                    }
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    });
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    fn render_cleanup(&self, header: AnyElement, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut list = v_flex().id("du-cleanup-list").flex_1().min_h_0().overflow_y_scroll().p_3().gap_2();
        for (i, preset) in self.cleanup_presets.iter().enumerate() {
            let st = self.cleanup_stats.get(i).copied().unwrap_or_default();
            let first_dir = match &preset.kind {
                crate::cleanup_presets::CleanupKind::DirectoryContents(dirs) => dirs.first().cloned(),
                crate::cleanup_presets::CleanupKind::RecycleBin => None,
            };
            let status_line = if st.scanning {
                t!("Taranıyor…").to_string()
            } else if st.cleaning {
                t!("Temizleniyor…").to_string()
            } else if st.last_skipped > 0 {
                format!("{} · {} {} ({} {})", format::size(st.bytes), count(st.files), t!("öğe"), st.last_skipped, t!("atlandı"))
            } else {
                format!("{} · {} {}", format::size(st.bytes), count(st.files), t!("öğe"))
            };
            list = list.child(
                h_flex()
                    .id(("du-clean-card", i))
                    .p_3()
                    .gap_3()
                    .items_center()
                    .rounded(theme::RADIUS)
                    .bg(p.hover)
                    .border_1()
                    .border_color(p.border)
                    .child(Icon::new(L::Sparkles).size(px(20.)).text_color(p.accent))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(preset.title))
                            .child(div().text_xs().text_color(p.text_secondary).child(preset.desc))
                            .child(div().text_xs().text_color(p.text_tertiary).child(status_line)),
                    )
                    .when_some(first_dir, |d, dir| {
                        d.child(
                            h_flex()
                                .id(("du-clean-open", i))
                                .h(px(30.))
                                .px_2()
                                .gap_1()
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .bg(p.pressed)
                                .cursor_pointer()
                                .text_xs()
                                .child(Icon::new(L::FolderOpen).size(px(13.)))
                                .child(t!("Klasörde aç"))
                                .on_click(cx.listener(move |_, _, _, cx| cx.emit(DiskEvent::OpenInNewTab(dir.clone())))),
                        )
                    })
                    .child(
                        h_flex()
                            .id(("du-clean-run", i))
                            .h(px(30.))
                            .px_3()
                            .gap_1()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.accent)
                            .text_color(p.accent_text)
                            .text_xs()
                            .when(!st.scanning && !st.cleaning && st.bytes > 0, |d| d.cursor_pointer())
                            .when(st.scanning || st.cleaning || st.bytes == 0, |d| d.opacity(0.45))
                            .child(Icon::new(L::Trash).size(px(13.)))
                            .child(t!("Temizle"))
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_clean_preset(i, window, cx))),
                    ),
            );
        }
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .child(header)
            .child(list)
            .into_any_element()
    }

    fn refresh_kids(&mut self) {
        self.cells = None;
        self.kids = self.tree.as_ref().map(|t| t.sorted_children(self.cur, self.metric)).unwrap_or_default();
    }

    fn go(&mut self, id: u32, cx: &mut Context<Self>) {
        // a folder picked by hand: the way Back came up no longer leads anywhere
        self.ahead.clear();
        self.cur = id;
        self.selected.clear();
        self.anchor = None;
        self.refresh_kids();
        cx.notify();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.tree.as_ref().and_then(|t| t.parent(self.cur)) {
            let from = self.cur;
            self.go(p, cx);
            self.selected.clear();
            self.selected.insert(from);
            self.anchor = self.kids.iter().position(|&k| k == from);
        }
    }

    /// The mouse's Back button: up one folder, as the Up button (issue 1495: it did nothing here, while it goes back in a folder view).
    fn back(&mut self, cx: &mut Context<Self>) {
        let from = self.cur;
        let mut ahead = std::mem::take(&mut self.ahead);
        self.up(cx);
        if self.cur != from {
            ahead.push(from);
        }
        self.ahead = ahead;
    }

    /// The mouse's Forward button: down again into the folder Back came up from.
    fn forward(&mut self, cx: &mut Context<Self>) {
        let Some(&next) = self.ahead.last() else { return };
        if self.tree.as_ref().and_then(|t| t.parent(next)) != Some(self.cur) {
            self.ahead.clear();
            return;
        }
        let mut ahead = std::mem::take(&mut self.ahead);
        ahead.pop();
        self.go(next, cx);
        self.ahead = ahead;
    }

    fn set_metric(&mut self, m: Metric, cx: &mut Context<Self>) {
        if self.metric != m {
            self.metric = m;
            self.refresh_kids();
            cx.notify();
        }
    }

    /// Click on a row or rectangle: folders open, files get selected; a double click on a
    /// file opens it. Shift and Ctrl select ranges or toggle items without navigating away.
    fn click_row(&mut self, idx: Option<usize>, id: u32, clicks: usize, ctrl: bool, shift: bool, cx: &mut Context<Self>) {
        if ctrl || shift {
            if let Some(i) = idx {
                click_select(&mut self.selected, &mut self.anchor, &self.kids, i, id, ctrl, shift);
            } else if shift {
                if !ctrl {
                    self.selected.clear();
                }
                self.selected.insert(id);
            } else if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            cx.notify();
            return;
        }
        let Some(t) = &self.tree else { return };
        if t.is_dir(id) {
            self.go(id, cx);
        } else if clicks >= 2 {
            crate::folder_view::open_in_background(t.path(id), cx);
        } else {
            self.selected.clear();
            self.selected.insert(id);
            self.anchor = idx.or_else(|| self.kids.iter().position(|&k| k == id));
            cx.notify();
        }
    }

    fn activate(&mut self, id: u32, clicks: usize, cx: &mut Context<Self>) {
        let idx = self.kids.iter().position(|&k| k == id);
        self.click_row(idx, id, clicks, false, false, cx);
    }

    fn selected_ids(&self) -> Vec<u32> {
        let mut out: Vec<u32> = self.kids.iter().copied().filter(|id| *id != 0 && self.selected.contains(id)).collect();
        for &id in &self.selected {
            if id != 0 && !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    fn show_in_folder(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(t) = &self.tree {
            cx.emit(DiskEvent::ShowInFolder(t.path(id)));
        }
    }

    /// A folder of the analysis in a tab of its own: from its menu, or a middle click on its row or rectangle. A file has no tab to
    /// open; its folder is what "show in folder" is for.
    fn open_in_new_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(t) = &self.tree
            && t.is_dir(id)
        {
            cx.emit(DiskEvent::OpenInNewTab(t.path(id)));
        }
    }

    fn on_deleted_many(&mut self, deleted: &[(u32, u64)], cx: &mut Context<Self>) {
        let Some(tree) = self.tree.as_mut() else { return };
        let tree = Arc::make_mut(tree);
        let mut changed = false;
        for &(id, bytes) in deleted {
            if tree.mark_deleted(id) {
                self.freed = self.freed.saturating_add(bytes);
                self.selected.remove(&id);
                if self.hover == Some(id) {
                    self.hover = None;
                }
                changed = true;
            }
        }
        if changed {
            self.anchor = None;
            self.refresh_kids();
            cx.notify();
        }
    }

    fn delete_items(&mut self, ids: Vec<u32>, permanent: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = &self.tree else { return };
        let items: Vec<(u32, PathBuf, u64, String)> = ids
            .into_iter()
            .filter(|&id| id != 0)
            .map(|id| (id, t.path(id), t.weight(id, self.metric), t.name(id).to_string()))
            .collect();
        if items.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = items.iter().map(|(_, p, _, _)| p.clone()).collect();
        let deleted: Vec<(u32, u64)> = items.iter().map(|(id, _, sz, _)| (*id, *sz)).collect();
        let total_size: u64 = items.iter().map(|(_, _, sz, _)| *sz).sum();
        let msg = if items.len() == 1 {
            let (_, path, size, name) = &items[0];
            if permanent {
                format!("{name} ({})\n{}\n{}", format::size(*size), path.display(), t!("Bu işlem geri alınamaz."))
            } else {
                format!("{name} ({})\n{}", format::size(*size), path.display())
            }
        } else if permanent {
            format!("{} {} ({})\n{}", items.len(), t!("öğe"), format::size(total_size), t!("Bu işlem geri alınamaz."))
        } else {
            format!("{} {} ({})", items.len(), t!("öğe"), format::size(total_size))
        };
        let me = cx.entity().downgrade();
        if permanent {
            crate::prompt::show(
                t!("Kalıcı olarak silinsin mi?"),
                Some(msg),
                None,
                vec![
                    crate::prompt::Button::new(t!("Kalıcı olarak sil"), crate::prompt::Kind::Danger, move |_, _, cx| {
                        crate::status_center::delete(cx, paths.clone(), true);
                        let _ = me.update(cx, |v, cx| v.on_deleted_many(&deleted, cx));
                        Ok(())
                    }),
                    crate::prompt::Button::cancel(),
                ],
                window,
                cx,
            );
        } else {
            crate::prompt::show(
                t!("Geri dönüşüm kutusuna taşınsın mı?"),
                Some(msg),
                None,
                vec![
                    crate::prompt::Button::new(t!("Geri dönüşüm kutusuna taşı"), crate::prompt::Kind::Primary, move |_, _, cx| {
                        crate::status_center::delete(cx, paths.clone(), false);
                        let _ = me.update(cx, |v, cx| v.on_deleted_many(&deleted, cx));
                        Ok(())
                    }),
                    crate::prompt::Button::cancel(),
                ],
                window,
                cx,
            );
        }
    }

    fn context_menu(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = &self.tree else { return };
        let is_dir = t.is_dir(id);
        if !self.selected.contains(&id) {
            self.selected.clear();
            self.selected.insert(id);
            self.anchor = self.kids.iter().position(|&k| k == id);
        }
        let sel_ids = self.selected_ids();
        self.focus.focus(window, cx);
        cx.notify();
        let me = cx.entity().downgrade();
        let mut items = Vec::new();
        {
            let me = me.clone();
            let label = if is_dir { t!("Bu klasöre git") } else { t!("Aç") };
            items.push(Item::action(label, MenuIcon::Lucide(if is_dir { L::FolderOpen } else { L::SquareArrowOutUpRight }), move |_, cx| {
                let _ = me.update(cx, |v, cx| v.activate(id, 2, cx));
            }));
        }
        if is_dir {
            let me = me.clone();
            items.push(Item::action(t!("Yeni sekmede aç"), MenuIcon::Lucide(L::SquarePlus), move |_, cx| {
                let _ = me.update(cx, |v, cx| v.open_in_new_tab(id, cx));
            }));
        }
        {
            let me = me.clone();
            items.push(Item::action(t!("Klasörde göster"), MenuIcon::Lucide(L::FolderSearch), move |_, cx| {
                let _ = me.update(cx, |v, cx| v.show_in_folder(id, cx));
            }));
        }
        let delete_targets = if sel_ids.is_empty() { vec![id] } else { sel_ids };
        if delete_targets.iter().any(|&i| i != 0) {
            items.push(Item::Separator);
            {
                let me = me.clone();
                let targets = delete_targets.clone();
                items.push(Item::action(t!("Geri dönüşüm kutusuna taşı"), MenuIcon::Lucide(L::Trash), move |window, cx| {
                    let _ = me.update(cx, |v, cx| v.delete_items(targets.clone(), false, window, cx));
                }));
            }
            items.push(Item::action(t!("Kalıcı olarak sil"), MenuIcon::Lucide(L::Trash), move |window, cx| {
                let _ = me.update(cx, |v, cx| v.delete_items(delete_targets.clone(), true, window, cx));
            }));
        }
        fluent_menu::show(Menu { quick: Vec::new(), items }, window.mouse_position(), window, cx);
    }

    // ---------- treemap layout

    /// Rectangles for the current folder inside `w` x `h`.
    fn layout(&mut self, w: f32, h: f32) -> &[Cell] {
        let key = (self.cur, self.metric, w as i32, h as i32);
        if self.cells.as_ref().is_none_or(|(k, _)| *k != key) {
            let cells = self.tree.as_ref().map(|t| build_cells(t, self.metric, &self.kids, w, h)).unwrap_or_default();
            self.cells = Some((key, cells));
        }
        self.cells.as_ref().map(|(_, c)| c.as_slice()).unwrap_or(&[])
    }
}

fn build_cells(t: &DiskTree, m: Metric, kids: &[u32], w: f32, h: f32) -> Vec<Cell> {
    let mut out = Vec::new();
    let weights: Vec<u64> = kids.iter().map(|&k| t.weight(k, m)).collect();
    let rects = squarify(&weights, Rect::new(0., 0., w, h));
    for (&id, r) in kids.iter().zip(rects) {
        if r.w < MIN_RECT || r.h < MIN_RECT {
            continue;
        }
        let r = r.inset(1.);
        out.push(Cell { id, rect: r, head: false, nested: false });
        if !t.is_dir(id) || r.w < NEST_MIN.0 || r.h < NEST_MIN.1 {
            continue;
        }
        // the folder's children inside it, below its name strip
        let inner = Rect::new(r.x + 3., r.y + HEAD_H, (r.w - 6.).max(0.), (r.h - HEAD_H - 3.).max(0.));
        let sub = t.sorted_children(id, m);
        let sw: Vec<u64> = sub.iter().map(|&k| t.weight(k, m)).collect();
        out.push(Cell { id, rect: Rect::new(r.x, r.y, r.w, HEAD_H), head: true, nested: false });
        for (&c, cr) in sub.iter().zip(squarify(&sw, inner)) {
            if cr.w >= MIN_RECT && cr.h >= MIN_RECT {
                out.push(Cell { id: c, rect: cr.inset(0.5), head: false, nested: true });
            }
        }
    }
    out
}

fn category_of(t: &DiskTree, id: u32) -> icons::Category {
    if t.is_dir(id) {
        return icons::Category::Folder;
    }
    let name = t.name(id);
    name.rsplit_once('.').map_or(icons::Category::Other, |(_, e)| icons::category_for_ext(&e.to_ascii_lowercase()))
}

fn count(n: u64) -> String {
    crate::bench_view::count(n)
}

impl Render for DiskUsageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let Some(t) = self.tree.as_ref() else {
            return self.render_scanning(&p).into_any_element();
        };
        let metric = self.metric;
        let cur = self.cur;
        let total = t.weight(cur, metric).max(1);

        // ---- header: up button, path, size, metric switch
        let mut crumbs = Vec::new();
        let mut c = cur;
        loop {
            crumbs.push(c);
            match t.parent(c) {
                Some(par) => c = par,
                None => break,
            }
        }
        crumbs.reverse();
        let root_name = {
            let n = rf_core::history::display_name(&self.root);
            if n.is_empty() { self.root.to_string_lossy().into_owned() } else { n }
        };
        let mut path_row = h_flex().gap_1().items_center().min_w_0().overflow_hidden();
        for (i, &c) in crumbs.iter().enumerate() {
            let label = if i == 0 { root_name.clone() } else { t.name(c).to_string() };
            let last = i + 1 == crumbs.len();
            if i > 0 {
                path_row = path_row.child(Icon::new(L::ChevronRight).size(px(12.)).text_color(p.text_tertiary));
            }
            path_row = path_row.child(
                div()
                    .id(("crumb", i))
                    .px_1p5()
                    .py_0p5()
                    .rounded(theme::RADIUS_SM)
                    .text_sm()
                    .whitespace_nowrap()
                    .when(last, |d| d.font_weight(FontWeight::SEMIBOLD).text_color(p.text))
                    .when(!last, |d| d.text_color(p.text_secondary).cursor_pointer().hover(|s| s.bg(p.hover)).on_click(cx.listener(move |v, _, _, cx| v.go(c, cx))))
                    .child(label),
            );
        }
        let can_up = t.parent(cur).is_some();
        let up_btn = div()
            .id("du-up")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::RADIUS_SM)
            .when(can_up, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)).on_click(cx.listener(|v, _, _, cx| v.up(cx))))
            .child(Icon::new(L::ArrowUp).size(px(16.)).text_color(if can_up { p.text } else { p.text_tertiary }));
        let seg = |id: &'static str, label: &'static str, m: Metric| {
            let on = metric == m;
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .rounded(theme::RADIUS_SM)
                .text_xs()
                .cursor_pointer()
                .when(on, |d| d.bg(p.selection).text_color(p.text))
                .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.bg(p.hover)))
                .on_click(cx.listener(move |v, _, _, cx| v.set_metric(m, cx)))
                .child(label)
        };
        let tab = self.tab;
        let tab_seg = |id: &'static str, label: &'static str, which: Tab| {
            let on = tab == which;
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .rounded(theme::RADIUS_SM)
                .text_xs()
                .cursor_pointer()
                .when(on, |d| d.bg(p.selection).text_color(p.text))
                .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.bg(p.hover)))
                .on_click(cx.listener(move |v, _, _, cx| v.set_tab(which, cx)))
                .child(label)
        };
        let tabs = h_flex()
            .gap_0p5()
            .p_0p5()
            .rounded(theme::RADIUS_SM)
            .bg(p.pressed)
            .child(tab_seg("t-usage", t!("Kullanım"), Tab::Usage))
            .child(tab_seg("t-dupes", t!("Kopyalar"), Tab::Duplicates))
            .child(tab_seg("t-cleanup", t!("Temizlik"), Tab::Cleanup));
        let rescan_btn = div()
            .id("du-rescan")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme::RADIUS_SM)
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Yeniden tara")).build(w, cx))
            .on_click(cx.listener(|v, _, _, cx| {
                if v.tab == Tab::Cleanup {
                    v.scan_cleanup_presets(cx);
                } else {
                    v.rescan(cx);
                }
            }))
            .child(Icon::new(L::RefreshCw).size(px(14.)).text_color(p.text_secondary));
        let sel_ids = if tab == Tab::Usage { self.selected_ids() } else { Vec::new() };
        let sel_count = sel_ids.len();
        let mut summary = format!(
            "{} · {}",
            format::size(t.weight(cur, metric)),
            format!("{} {}", count(t.files(cur) as u64), t!("dosya"))
        );
        if self.freed > 0 {
            summary.push_str(&format!(" · -{}", format::size(self.freed)));
        }
        let header = h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .child(tabs)
            .child(up_btn)
            .child(rescan_btn)
            .child(div().flex_1().min_w_0().child(path_row))
            .child(div().text_xs().text_color(p.text_secondary).whitespace_nowrap().child(summary))
            .when(!sel_ids.is_empty(), |d| {
                let del_ids = sel_ids.clone();
                let perm_ids = sel_ids.clone();
                let del_label = if sel_count > 1 { format!("{} ({sel_count})", t!("Sil")) } else { t!("Sil").to_string() };
                d.child(
                    h_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .id("du-delete")
                                .px_2()
                                .py_0p5()
                                .gap_1()
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .text_xs()
                                .cursor_pointer()
                                .bg(p.hover)
                                .hover(|s| s.bg(p.pressed))
                                .on_click(cx.listener(move |v, _, window, cx| v.delete_items(del_ids.clone(), false, window, cx)))
                                .child(Icon::new(L::Trash).size(px(12.)).text_color(p.text_secondary))
                                .child(del_label),
                        )
                        .child(
                            h_flex()
                                .id("du-perm-delete")
                                .px_2()
                                .py_0p5()
                                .gap_1()
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .text_xs()
                                .cursor_pointer()
                                .bg(p.hover)
                                .text_color(p.danger)
                                .hover(|s| s.bg(p.pressed))
                                .on_click(cx.listener(move |v, _, window, cx| v.delete_items(perm_ids.clone(), true, window, cx)))
                                .child(Icon::new(L::Trash).size(px(12.)).text_color(p.danger))
                                .child(t!("Kalıcı olarak sil")),
                        ),
                )
            })
            .when(tab == Tab::Usage, |d| d.child(
                h_flex()
                    .gap_0p5()
                    .p_0p5()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.pressed)
                    .child(seg("m-logical", t!("Boyut"), Metric::Logical))
                    .child(seg("m-disk", t!("Diskteki boyut"), Metric::OnDisk)),
            ));
        let on_key = cx.listener(|v, ev: &KeyDownEvent, window, cx| {
            match ev.keystroke.key.as_str() {
                "delete" if v.tab == Tab::Usage => {
                    let ids = v.selected_ids();
                    if !ids.is_empty() {
                        v.delete_items(ids, ev.keystroke.modifiers.shift, window, cx);
                        cx.stop_propagation();
                    }
                }
                "a" if v.tab == Tab::Usage && (ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform) => {
                    v.selected.clear();
                    for &id in &v.kids {
                        v.selected.insert(id);
                    }
                    v.anchor = (!v.kids.is_empty()).then_some(0);
                    cx.notify();
                    cx.stop_propagation();
                }
                "escape" if v.tab == Tab::Usage && !v.selected.is_empty() => {
                    v.selected.clear();
                    v.anchor = None;
                    cx.notify();
                    cx.stop_propagation();
                }
                "backspace" => {
                    v.up(cx);
                    cx.stop_propagation();
                }
                "f5" => {
                    v.rescan(cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
        });
        // the Duplicates tab: the same header (its path is the folder searched), the tab's own view below
        if tab == Tab::Duplicates
            && let Some(d) = self.dupes.clone()
        {
            return v_flex()
                .size_full()
                .track_focus(&self.focus)
                .on_key_down(on_key)
                .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), cx.listener(|v, _: &MouseDownEvent, _, cx| v.back(cx)))
                .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), cx.listener(|v, _: &MouseDownEvent, _, cx| v.forward(cx)))
                .child(header)
                .child(div().flex_1().min_h_0().child(d))
                .into_any_element();
        }
        if tab == Tab::Cleanup {
            return self.render_cleanup(header.into_any_element(), &p, cx);
        }

        // ---- list
        let mut list = v_flex().id("du-list").flex_1().min_h_0().overflow_y_scroll().p_1();
        for (i, &id) in self.kids.iter().take(LIST_MAX).enumerate() {
            let w = t.weight(id, metric);
            let frac = w as f32 / total as f32;
            let cat = category_of(t, id);
            let is_dir = t.is_dir(id);
            let sel = self.selected.contains(&id);
            let hov = self.hover == Some(id);
            list = list.child(
                h_flex()
                    .id(("du-row", i))
                    .relative()
                    .h(theme::ROW_H)
                    .px_2()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    .rounded(theme::RADIUS_SM)
                    .text_sm()
                    .cursor_pointer()
                    .when(sel, |d| d.bg(p.selection).child(theme::selection_pill(&p)))
                    .when(!sel && hov, |d| d.bg(p.hover))
                    .on_hover(cx.listener(move |v, on: &bool, _, cx| {
                        let want = on.then_some(id);
                        if *on && v.hover != want || !*on && v.hover == Some(id) {
                            v.hover = want;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                        v.focus.focus(window, cx);
                        v.click_row(Some(i), id, ev.click_count(), ev.modifiers().control, ev.modifiers().shift, cx);
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(move |v, _, window, cx| v.context_menu(id, window, cx)))
                    .on_mouse_down(MouseButton::Middle, cx.listener(move |v, _, _, cx| v.open_in_new_tab(id, cx)))
                    .child(Icon::new(icons::icon_for(cat)).size(px(16.)).text_color(theme::kind_color(cat, p.dark)))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(t.name(id).to_string()))
                    .child(div().w(px(76.)).flex_shrink_0().text_right().text_color(p.text_secondary).child(format::size(w)))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().h(px(4.)).flex_1().rounded_full().bg(p.pressed).child(div().h_full().rounded_full().bg(p.accent).w(relative(frac.clamp(0.0, 1.0)))))
                            .child(div().w(px(34.)).text_xs().text_right().text_color(p.text_tertiary).child(crate::i18n::pct(frac * 100.))),
                    )
                    .child(div().w(px(54.)).flex_shrink_0().text_xs().text_right().text_color(p.text_tertiary).when(is_dir, |d| d.child(count(t.files(id) as u64)))),
            );
        }
        let hidden = self.kids.len().saturating_sub(LIST_MAX);
        if hidden > 0 {
            list = list.child(div().px_2().py_1().text_xs().text_color(p.text_tertiary).child(format!("+{} {}", count(hidden as u64), t!("öğe daha"))));
        }
        if self.kids.is_empty() {
            list = list.child(div().p_4().text_sm().text_color(p.text_tertiary).child(t!("Bu klasör boş")));
        }

        // ---- treemap
        let (aw, ah) = (f32::from(self.area.width), f32::from(self.area.height));
        let cells: Vec<(u32, Rect, bool, bool)> = self.layout(aw, ah).iter().map(|c| (c.id, c.rect, c.head, c.nested)).collect();
        let hover = self.hover;
        let selected = &self.selected;
        let dark = p.dark;
        let folder_bg = if dark { hsla(0., 0., 1., 0.07) } else { hsla(0., 0., 0., 0.06) };
        let folder_head = if dark { hsla(0., 0., 1., 0.12) } else { hsla(0., 0., 0., 0.10) };
        let t = self.tree.as_ref().expect("tree");
        let mut map = div().relative().size_full().overflow_hidden();
        // a folder's label is measured as it is drawn, to tell how much of "name  size  share" fits (issue 1217)
        let xs = px(f32::from(window.rem_size()) * 0.75);
        let style = window.text_style();
        let measure = |s: &str| f32::from(window.text_system().layout_line(s, xs, &[style.to_run(s.len())], None).width);
        for (i, &(id, r, head, nested)) in cells.iter().enumerate() {
            let is_dir = t.is_dir(id);
            let cat = category_of(t, id);
            let lit = hover == Some(id) || selected.contains(&id);
            let base = if is_dir {
                if head { folder_head } else { folder_bg }
            } else {
                let mut c = theme::kind_color(cat, dark);
                c.a = if lit { 1.0 } else { 0.82 };
                c
            };
            let mut cell = div()
                .id(("du-cell", i))
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w))
                .h(px(r.h))
                .rounded(px(if r.w > 14. && r.h > 14. { 4. } else { 1.5 }))
                .overflow_hidden()
                .bg(base)
                // every tile has its 1 px border, clear when it shows none: one added only under the pointer moved the text by a pixel
                // (a Discord report)
                .when(!head, |d| {
                    d.border_1().border_color(if lit {
                        p.text_secondary
                    } else if is_dir && !nested {
                        p.border
                    } else {
                        gpui_kit::transparent_black()
                    })
                })
                .cursor_pointer()
                .on_hover(cx.listener(move |v, on: &bool, _, cx| {
                    let want = on.then_some(id);
                    if *on && v.hover != want || !*on && v.hover == Some(id) {
                        v.hover = want;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                    v.focus.focus(window, cx);
                    let idx = v.kids.iter().position(|&k| k == id);
                    v.click_row(idx, id, ev.click_count(), ev.modifiers().control, ev.modifiers().shift, cx);
                }))
                .on_mouse_down(MouseButton::Right, cx.listener(move |v, _, window, cx| v.context_menu(id, window, cx)))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |v, _, _, cx| v.open_in_new_tab(id, cx)));
            // a folder's body sits behind its children: only its strip and the empty part take
            // clicks, which is the same folder either way
            let label_color = if is_dir { p.text } else { gpui::white() };
            let weight = t.weight(id, metric);
            let share = t.parent(id).map(|up| t.weight(up, metric)).and_then(|whole| share_text(weight, whole));
            // a folder shows its size and share after its name as far as they fit, the share first to go (issue 1217); the strip is
            // semibold, measured in the regular weight, hence the slack
            let fits = |room: f32| {
                let (name, size) = (measure(t.name(id)), measure(&format::size(weight)));
                label_parts(name + 4., size, share.as_deref().map_or(f32::INFINITY, measure), 6., room)
            };
            if head {
                let (_, with_share) = fits(r.w - 12.);
                cell = cell.px_1p5().flex().items_center().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(label_color).whitespace_nowrap().child(div().min_w_0().overflow_hidden().text_ellipsis().child(t.name(id).to_string()))
                    // (the size keeps its room: in a narrow column it was the part cut off, issue 1217)
                    .child(div().flex_shrink_0().ml_1p5().child(format::size(weight)))
                    .when_some(share.clone().filter(|_| with_share), |d, s| d.child(div().flex_shrink_0().ml_1p5().opacity(0.7).child(s)));
            } else if !is_dir && r.w > 44. && r.h > 20. {
                // the size first and the name under it when there is room: a small tile showed a cut name and no size (issue 1217)
                let two = r.h > 36.;
                cell = cell
                    .p_1()
                    .text_xs()
                    .text_color(label_color)
                    .child(div().overflow_hidden().whitespace_nowrap().child(format::size(t.weight(id, metric))))
                    .when(two, |d| d.child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().opacity(0.85).child(t.name(id).to_string())));
            } else if is_dir && !head && !cells.iter().any(|&(i2, _, h2, _)| h2 && i2 == id) && r.w > 44. && r.h > 20. {
                // a folder without room for its children (or one inside another folder): its name, and its size and share when they fit
                // (issue 1217: a 40 px high folder read just "z")
                let (with_size, with_share) = fits(r.w - 10.);
                cell = cell
                    .p_1()
                    .flex()
                    .items_start()
                    .text_xs()
                    .text_color(label_color)
                    .whitespace_nowrap()
                    .child(div().min_w_0().overflow_hidden().text_ellipsis().child(t.name(id).to_string()))
                    .when(with_size, |d| d.child(div().flex_shrink_0().ml_1p5().child(format::size(weight))))
                    .when_some(share.clone().filter(|_| with_share), |d, s| d.child(div().flex_shrink_0().ml_1p5().opacity(0.7).child(s)));
            }
            // every tile tells its name, size and share of its folder under the pointer, however small it is (issue 1217)
            let tip = match share {
                Some(share) => format!("{}\n{}  ·  {share}", t.name(id), format::size(weight)),
                None => format!("{}\n{}", t.name(id), format::size(weight)),
            };
            cell = cell.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx));
            map = map.child(cell);
        }
        let this = cx.entity();
        let probe = canvas(
            move |bounds, window, cx| {
                let changed = this.update(cx, |v, cx| {
                    let ch = v.area != bounds.size;
                    if ch {
                        v.area = bounds.size;
                        cx.notify();
                    }
                    ch
                });
                if changed {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        // ---- footer: what is under the pointer, or the active selection summary
        let foot = if hover.is_none() && selected.len() > 1 {
            let total_sel: u64 = selected.iter().filter(|&&id| id != 0).map(|&id| t.weight(id, metric)).sum();
            format!("{} {}  ·  {}", selected.len(), t!("öğe"), format::size(total_sel))
        } else {
            let focus = hover.or_else(|| selected.iter().copied().next()).unwrap_or(cur);
            let path = t.path(focus);
            let mut s = format!("{}  ·  {}", path.to_string_lossy(), format::size(t.weight(focus, metric)));
            if t.is_dir(focus) {
                s.push_str(&format!("  ·  {}", format!("{} {}", count(t.files(focus) as u64), t!("dosya"))));
            }
            if t.skipped() > 0 && focus == 0 {
                s.push_str(&format!("  ·  {} {}", t.skipped(), t!("klasör okunamadı")));
            }
            s
        };

        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(on_key)
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), cx.listener(|v, _: &MouseDownEvent, _, cx| v.back(cx)))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), cx.listener(|v, _: &MouseDownEvent, _, cx| v.forward(cx)))
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(v_flex().w(px(430.)).flex_shrink_0().h_full().border_r_1().border_color(p.divider).child(list))
                    .child(div().relative().flex_1().min_w_0().h_full().p_2().child(div().relative().size_full().child(probe).child(map))),
            )
            .child(
                div()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(p.divider)
                    .text_xs()
                    .text_color(p.text_secondary)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(foot),
            )
            .into_any_element()
    }
}

impl DiskUsageView {
    fn render_scanning(&self, p: &Palette) -> impl IntoElement {
        let (entries, bytes) = self.progress;
        let secs = self.started.elapsed().as_secs();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(Icon::new(L::ChartPie).size(px(40.)).text_color(p.accent))
            .child(div().text_color(p.text).child(t!("Disk kullanımı hesaplanıyor…")))
            .child(div().text_sm().text_color(p.text_secondary).child(format!("{} {} · {} · {} s", count(entries), t!("öğe"), format::size(bytes), secs)))
            .child(div().text_xs().text_color(p.text_tertiary).child(t!("Sekmeyi kapatmak taramayı durdurur")))
    }
}

/// Which of a folder label's size and share fit in `room` px after its name (widths in px, `gap` before each): the size when the
/// name and it fit, the share only when all three do; a label too short for the size keeps just the name (issue 1217). Pure.
fn label_parts(name: f32, size: f32, share: f32, gap: f32, room: f32) -> (bool, bool) {
    let with_size = name + gap + size;
    let size_fits = with_size <= room;
    (size_fits, size_fits && with_size + gap + share <= room)
}

/// The share `part` has of `whole`, for a tile's tooltip: whole percents written as the list beside writes them (`i18n::pct`), and
/// "<1%" for a sliver that would read 0%.
fn share_text(part: u64, whole: u64) -> Option<String> {
    if whole == 0 {
        return None;
    }
    let pct = part as f64 * 100.0 / whole as f64;
    Some(if part > 0 && pct < 1.0 { format!("<{}", crate::i18n::pct(1.0)) } else { crate::i18n::pct(pct.round() as f32) })
}

/// Applies plain, Ctrl (toggle), Shift (range from anchor), and Ctrl+Shift (add range) selection on `kids`.
fn click_select(selected: &mut HashSet<u32>, anchor: &mut Option<usize>, kids: &[u32], index: usize, id: u32, ctrl: bool, shift: bool) {
    if shift && ctrl {
        let a = (*anchor).unwrap_or(index).min(kids.len().saturating_sub(1));
        let (lo, hi) = if a <= index { (a, index) } else { (index, a) };
        if lo < kids.len() {
            for &k in &kids[lo..=hi] {
                selected.insert(k);
            }
        }
        *anchor = Some(a);
    } else if shift {
        let a = (*anchor).unwrap_or(index).min(kids.len().saturating_sub(1));
        let (lo, hi) = if a <= index { (a, index) } else { (index, a) };
        selected.clear();
        if lo < kids.len() {
            for &k in &kids[lo..=hi] {
                selected.insert(k);
            }
        }
        *anchor = Some(a);
    } else if ctrl {
        if !selected.remove(&id) {
            selected.insert(id);
        }
        *anchor = Some(index);
    } else {
        selected.clear();
        selected.insert(id);
        *anchor = Some(index);
    }
}

#[cfg(test)]
mod multi_select_tests {
    use super::click_select;
    use std::collections::HashSet;

    #[test]
    fn shift_and_ctrl_selection_behaves_like_explorer() {
        let kids = [10, 20, 30, 40, 50];
        let mut sel = HashSet::new();
        let mut anchor = None;

        // Plain click item 1 (id 20)
        click_select(&mut sel, &mut anchor, &kids, 1, 20, false, false);
        assert_eq!(sel, HashSet::from([20]));
        assert_eq!(anchor, Some(1));

        // Shift+click item 3 (id 40) -> selects 20, 30, 40, anchor stays 1
        click_select(&mut sel, &mut anchor, &kids, 3, 40, false, true);
        assert_eq!(sel, HashSet::from([20, 30, 40]));
        assert_eq!(anchor, Some(1));

        // Ctrl+click item 4 (id 50) -> toggles 50 on, anchor becomes 4
        click_select(&mut sel, &mut anchor, &kids, 4, 50, true, false);
        assert_eq!(sel, HashSet::from([20, 30, 40, 50]));
        assert_eq!(anchor, Some(4));

        // Ctrl+click item 2 (id 30) -> toggles 30 off, keeps rest
        click_select(&mut sel, &mut anchor, &kids, 2, 30, true, false);
        assert_eq!(sel, HashSet::from([20, 40, 50]));
        assert_eq!(anchor, Some(2));

        // Ctrl+Shift+click item 0 (id 10) -> adds range 0..=2 while keeping 40, 50
        click_select(&mut sel, &mut anchor, &kids, 0, 10, true, true);
        assert_eq!(sel, HashSet::from([10, 20, 30, 40, 50]));
    }
}

#[cfg(test)]
mod share_tests {
    #[test]
    fn a_tile_share_is_in_whole_percents_and_a_sliver_is_not_zero() {
        use super::share_text;
        use crate::i18n::pct;
        assert_eq!(share_text(9, 100), Some(pct(9.0)));
        assert_eq!(share_text(1, 1000), Some(format!("<{}", pct(1.0))));
        assert_eq!(share_text(0, 1000), Some(pct(0.0)));
        assert_eq!(share_text(5, 5), Some(pct(100.0)));
        assert_eq!(share_text(994, 1000), Some(pct(99.0)), "rounded, not cut");
        assert_eq!(share_text(5, 0), None);
    }

    #[test]
    fn a_folder_label_drops_the_share_then_the_size_and_keeps_the_name() {
        use super::label_parts;
        // name 20, size 40, share 20, gaps 6: name+size needs 66, all three 92
        assert_eq!(label_parts(20., 40., 20., 6., 200.), (true, true));
        assert_eq!(label_parts(20., 40., 20., 6., 92.), (true, true), "exactly enough");
        assert_eq!(label_parts(20., 40., 20., 6., 91.), (true, false));
        assert_eq!(label_parts(20., 40., 20., 6., 66.), (true, false));
        assert_eq!(label_parts(20., 40., 20., 6., 65.), (false, false), "too short for both keeps the name");
        assert_eq!(label_parts(20., 40., f32::INFINITY, 6., 1000.), (true, false), "no share to show");
    }
}
