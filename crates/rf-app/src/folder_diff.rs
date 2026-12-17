//! Built-in recursive Folder Diff & Sync window ("Compare two folders").
//!
//! Powered by pure [`rf_core::folder_diff`] on a background worker thread; never touches files
//! unless explicitly confirmed by the user via Sync or per-row copy.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::folder_diff::{DiffOptions, DiffResult, DiffRow, DiffStatus, SyncDir, compare_trees, sync_candidates};
use rf_core::format;

use crate::t;
use crate::theme::{self, Palette};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffFilter {
    Diffs,
    All,
    OnlyLeft,
    OnlyRight,
    Changed,
    Identical,
}

impl DiffFilter {
    pub fn matches(self, s: DiffStatus) -> bool {
        match self {
            Self::Diffs => s != DiffStatus::Identical,
            Self::All => true,
            Self::OnlyLeft => s == DiffStatus::OnlyLeft,
            Self::OnlyRight => s == DiffStatus::OnlyRight,
            Self::Changed => matches!(s, DiffStatus::NewerLeft | DiffStatus::NewerRight | DiffStatus::DifferentSize | DiffStatus::KindMismatch),
            Self::Identical => s == DiffStatus::Identical,
        }
    }
}

/// Opens the recursive Folder Diff window, optionally pre-populated with left/right folder paths.
pub fn open(left: Option<PathBuf>, right: Option<PathBuf>, cx: &mut App) {
    let bounds = WindowBounds::centered(size(px(940.), px(640.)), cx);
    let opts = WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(680.), px(420.))),
        window_background: crate::theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop),
        ..TitleBar::window_options()
    };
    if let Err(e) = cx.open_window(opts, move |window, cx| {
        window.set_window_title(t!("Klasörleri karşılaştır"));
        cx.new(|cx| FolderDiffView::new(left, right, window, cx))
    }) {
        log::warn!("folder_diff: open window failed: {e:#}");
    }
}

pub struct FolderDiffView {
    left: Option<PathBuf>,
    right: Option<PathBuf>,
    scanning: bool,
    syncing: bool,
    error: Option<String>,
    result: Option<DiffResult>,
    filter: DiffFilter,
    cancel: Arc<AtomicBool>,
    focus: FocusHandle,
    _task: Option<Task<()>>,
}

impl Drop for FolderDiffView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl FolderDiffView {
    fn new(left: Option<PathBuf>, right: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            left,
            right,
            scanning: false,
            syncing: false,
            error: None,
            result: None,
            filter: DiffFilter::Diffs,
            cancel: Arc::new(AtomicBool::new(false)),
            focus,
            _task: None,
        };
        if this.left.is_some() && this.right.is_some() {
            this.scan(cx);
        }
        this
    }

    fn pick_side(&mut self, is_left: bool, cx: &mut Context<Self>) {
        let (tx, rx) = futures::channel::oneshot::channel::<Option<PathBuf>>();
        let title = if is_left { t!("Sol klasörü seç") } else { t!("Sağ klasörü seç") }.to_string();
        rf_win::sta::run(move |owner| {
            let _ = tx.send(rf_win::dialogs::pick(owner, &title, rf_win::dialogs::Pick::Folder));
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(dir)) = rx.await else { return };
            let _ = this.update(cx, |v, cx| {
                if is_left {
                    v.left = Some(dir);
                } else {
                    v.right = Some(dir);
                }
                if v.left.is_some() && v.right.is_some() {
                    v.scan(cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        let (Some(left), Some(right)) = (self.left.clone(), self.right.clone()) else {
            return;
        };
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.scanning = true;
        self.error = None;
        cx.notify();

        let (tx, rx) = futures::channel::oneshot::channel();
        let spawned = std::thread::Builder::new().name("rf-folder-diff".into()).spawn(move || {
            let res = compare_trees(&left, &right, &DiffOptions::default(), &|| cancel.load(Ordering::Relaxed));
            let _ = tx.send(res.map_err(|e| e.to_string()));
        });
        if let Err(e) = spawned {
            self.scanning = false;
            self.error = Some(e.to_string());
            cx.notify();
            return;
        }
        self._task = Some(cx.spawn(async move |this, cx| {
            let res = rx.await.unwrap_or_else(|_| Err("diff thread stopped".into()));
            let _ = this.update(cx, |v, cx| {
                v.scanning = false;
                match res {
                    Ok(r) => {
                        v.result = Some(r);
                        v.error = None;
                    }
                    Err(e) => v.error = Some(e),
                }
                cx.notify();
            });
        }));
    }

    fn copy_items(&mut self, items: Vec<(String, bool)>, dir: SyncDir, cx: &mut Context<Self>) {
        let (Some(left), Some(right)) = (self.left.clone(), self.right.clone()) else { return };
        if items.is_empty() || self.syncing {
            return;
        }
        self.syncing = true;
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::Builder::new()
            .name("rf-folder-sync".into())
            .spawn(move || {
                let (src_root, dst_root) = match dir {
                    SyncDir::LeftToRight => (&left, &right),
                    SyncDir::RightToLeft => (&right, &left),
                };
                let mut errors = 0usize;
                for (rel, is_dir) in items {
                    let src = src_root.join(rel.replace('/', "\\"));
                    let dst = dst_root.join(rel.replace('/', "\\"));
                    if is_dir {
                        if std::fs::create_dir_all(&dst).is_err() {
                            errors += 1;
                        }
                    } else {
                        if let Some(par) = dst.parent()
                            && std::fs::create_dir_all(par).is_err()
                        {
                            errors += 1;
                            continue;
                        }
                        if std::fs::copy(&src, &dst).is_err() {
                            errors += 1;
                        }
                    }
                }
                let _ = tx.send(errors);
            })
            .ok();
        cx.spawn(async move |this, cx| {
            let errors = rx.await.unwrap_or(0);
            let _ = this.update(cx, |v, cx| {
                v.syncing = false;
                if errors > 0 {
                    v.error = Some(format!("{errors} {}", t!("öğe kopyalanamadı")));
                }
                v.scan(cx);
            });
        })
        .detach();
    }

    fn sync_all(&mut self, dir: SyncDir, window: &mut Window, cx: &mut Context<Self>) {
        let Some(res) = &self.result else { return };
        let items: Vec<(String, bool)> = sync_candidates(&res.rows, dir)
            .into_iter()
            .map(|r| (r.rel_path.clone(), r.is_dir))
            .collect();
        if items.is_empty() {
            return;
        }
        let count = items.len();
        let title = match dir {
            SyncDir::LeftToRight => t!("Soldan sağa eşitlensin mi?"),
            SyncDir::RightToLeft => t!("Sağdan sola eşitlensin mi?"),
        };
        let msg = format!("{count} {}", t!("öğe hedef klasöre kopyalanacak veya üzerine yazılacak."));
        let me = cx.entity().downgrade();
        crate::prompt::show(
            title,
            Some(msg),
            None,
            vec![
                crate::prompt::Button::new(t!("Eşitle"), crate::prompt::Kind::Primary, move |_, _, cx| {
                    let items = items.clone();
                    let _ = me.update(cx, |v, cx| v.copy_items(items, dir, cx));
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }
}

fn status_badge<'a>(s: DiffStatus, p: &Palette) -> (&'static str, Hsla) {
    match s {
        DiffStatus::OnlyLeft => (t!("Yalnızca sol"), p.accent),
        DiffStatus::OnlyRight => (t!("Yalnızca sağ"), rgb(0x30D158).into()),
        DiffStatus::NewerLeft => (t!("Sol daha yeni"), rgb(0xF59E0B).into()),
        DiffStatus::NewerRight => (t!("Sağ daha yeni"), rgb(0x06B6D4).into()),
        DiffStatus::DifferentSize => (t!("Farklı boyut"), rgb(0xF97316).into()),
        DiffStatus::KindMismatch => (t!("Tür farklı"), p.danger),
        DiffStatus::Identical => (t!("Aynı"), p.text_tertiary),
    }
}

impl Render for FolderDiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let left_text = self.left.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|| t!("Sol klasörü seçin…").to_string());
        let right_text = self.right.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|| t!("Sağ klasörü seçin…").to_string());

        let picker_btn = |id: &'static str, text: String, is_left: bool, cx: &mut Context<Self>| {
            h_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .h(px(32.))
                .px(px(10.))
                .gap_2()
                .items_center()
                .rounded(theme::RADIUS_SM)
                .bg(p.hover)
                .border_1()
                .border_color(p.border)
                .cursor_pointer()
                .hover(|s| s.bg(p.pressed))
                .text_xs()
                .child(Icon::new(L::FolderOpen).size(px(14.)).text_color(p.accent))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_side(is_left, cx)))
        };

        let mut header = v_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(p.divider)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(picker_btn("fd-pick-left", left_text, true, cx))
                    .child(Icon::new(L::ArrowLeftRight).size(px(15.)).text_color(p.text_secondary))
                    .child(picker_btn("fd-pick-right", right_text, false, cx))
                    .child(
                        h_flex()
                            .id("fd-rescan")
                            .h(px(32.))
                            .px(px(10.))
                            .gap(px(5.))
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.accent)
                            .text_color(p.accent_text)
                            .text_xs()
                            .when(self.left.is_some() && self.right.is_some() && !self.scanning, |d| {
                                d.cursor_pointer()
                            })
                            .when(self.left.is_none() || self.right.is_none() || self.scanning, |d| d.opacity(0.45))
                            .child(Icon::new(L::RefreshCw).size(px(13.)))
                            .child(t!("Karşılaştır"))
                            .on_click(cx.listener(|this, _, _, cx| this.scan(cx))),
                    ),
            );

        if let Some(res) = &self.result {
            let s = res.summary;
            let chips = [
                (DiffFilter::Diffs, format!("{} ({})", t!("Farklılar"), s.differences())),
                (DiffFilter::All, format!("{} ({})", t!("Tümü"), s.total())),
                (DiffFilter::OnlyLeft, format!("{} ({})", t!("Yalnızca sol"), s.only_left)),
                (DiffFilter::OnlyRight, format!("{} ({})", t!("Yalnızca sağ"), s.only_right)),
                (DiffFilter::Changed, format!("{} ({})", t!("Değişenler"), s.newer_left + s.newer_right + s.different)),
                (DiffFilter::Identical, format!("{} ({})", t!("Aynı"), s.identical)),
            ];
            let mut bar = h_flex().gap_1p5().items_center().flex_wrap();
            for (i, (f, label)) in chips.into_iter().enumerate() {
                let on = self.filter == f;
                bar = bar.child(
                    div()
                        .id(("fd-filter", i))
                        .px_2()
                        .py_0p5()
                        .rounded(theme::RADIUS_SM)
                        .text_xs()
                        .cursor_pointer()
                        .when(on, |d| d.bg(p.selection).text_color(p.text))
                        .when(!on, |d| d.bg(p.hover).text_color(p.text_secondary).hover(|st| st.bg(p.pressed)))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.filter = f;
                            cx.notify();
                        })),
                );
            }
            let ltr_n = sync_candidates(&res.rows, SyncDir::LeftToRight).len();
            let rtl_n = sync_candidates(&res.rows, SyncDir::RightToLeft).len();
            bar = bar
                .child(div().flex_1())
                .when(ltr_n > 0, |b| {
                    b.child(
                        h_flex()
                            .id("fd-sync-ltr")
                            .px_2()
                            .py_0p5()
                            .gap_1()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.hover)
                            .hover(|st| st.bg(p.pressed))
                            .cursor_pointer()
                            .text_xs()
                            .child(Icon::new(L::ArrowRight).size(px(12.)))
                            .child(format!("{} ({ltr_n})", t!("Soldan sağa eşitle")))
                            .on_click(cx.listener(|this, _, window, cx| this.sync_all(SyncDir::LeftToRight, window, cx))),
                    )
                })
                .when(rtl_n > 0, |b| {
                    b.child(
                        h_flex()
                            .id("fd-sync-rtl")
                            .px_2()
                            .py_0p5()
                            .gap_1()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.hover)
                            .hover(|st| st.bg(p.pressed))
                            .cursor_pointer()
                            .text_xs()
                            .child(Icon::new(L::ArrowLeft).size(px(12.)))
                            .child(format!("{} ({rtl_n})", t!("Sağdan sola eşitle")))
                            .on_click(cx.listener(|this, _, window, cx| this.sync_all(SyncDir::RightToLeft, window, cx))),
                    )
                });
            header = header.child(bar);
        }

        let body: AnyElement = if self.scanning {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Icon::new(L::GitCompareArrows).size(px(36.)).text_color(p.accent))
                .child(t!("Klasörler karşılaştırılıyor…"))
                .into_any_element()
        } else if let Some(err) = &self.error {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .text_color(p.danger)
                .child(err.clone())
                .into_any_element()
        } else if let Some(res) = &self.result {
            let visible: Vec<&DiffRow> = res.rows.iter().filter(|r| self.filter.matches(r.status)).take(2_000).collect();
            if visible.is_empty() {
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_color(p.text_secondary)
                    .child(t!("Bu filtreyle eşleşen fark yok."))
                    .into_any_element()
            } else {
                let mut list = v_flex().id("fd-list").flex_1().min_h_0().overflow_y_scroll().p_2().gap_0p5();
                for (i, row) in visible.into_iter().enumerate() {
                    let (badge, col) = status_badge(row.status, &p);
                    let l_size = row.left_size.map(format::size).unwrap_or_else(|| if row.is_dir && row.status != DiffStatus::OnlyRight { t!("Klasör").into() } else { "—".into() });
                    let r_size = row.right_size.map(format::size).unwrap_or_else(|| if row.is_dir && row.status != DiffStatus::OnlyLeft { t!("Klasör").into() } else { "—".into() });
                    let rel = row.rel_path.clone();
                    let is_dir = row.is_dir;
                    let can_ltr = matches!(row.status, DiffStatus::OnlyLeft | DiffStatus::NewerLeft | DiffStatus::DifferentSize);
                    let can_rtl = matches!(row.status, DiffStatus::OnlyRight | DiffStatus::NewerRight | DiffStatus::DifferentSize);
                    list = list.child(
                        h_flex()
                            .id(("fd-row", i))
                            .h(px(30.))
                            .px_2()
                            .gap_2()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .hover(|st| st.bg(p.hover))
                            .text_xs()
                            .child(Icon::new(if is_dir { L::Folder } else { L::File }).size(px(14.)).text_color(p.text_secondary))
                            .child(div().flex_1().min_w_0().truncate().child(row.rel_path.clone()))
                            .child(div().w(px(108.)).text_color(col).child(badge))
                            .child(div().w(px(82.)).text_color(p.text_secondary).child(l_size))
                            .child(div().w(px(82.)).text_color(p.text_secondary).child(r_size))
                            .child(
                                h_flex().w(px(56.)).justify_end().gap_1()
                                    .when(can_ltr, |d| {
                                        let rel = rel.clone();
                                        d.child(
                                            div()
                                                .id(("fd-row-ltr", i))
                                                .size(px(22.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(theme::RADIUS_SM)
                                                .bg(p.hover)
                                                .hover(|st| st.bg(p.pressed))
                                                .cursor_pointer()
                                                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Sağa kopyala")).build(w, cx))
                                                .child(Icon::new(L::ArrowRight).size(px(12.)))
                                                .on_click(cx.listener(move |this, _, _, cx| this.copy_items(vec![(rel.clone(), is_dir)], SyncDir::LeftToRight, cx))),
                                        )
                                    })
                                    .when(can_rtl, |d| {
                                        let rel = rel.clone();
                                        d.child(
                                            div()
                                                .id(("fd-row-rtl", i))
                                                .size(px(22.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(theme::RADIUS_SM)
                                                .bg(p.hover)
                                                .hover(|st| st.bg(p.pressed))
                                                .cursor_pointer()
                                                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Sola kopyala")).build(w, cx))
                                                .child(Icon::new(L::ArrowLeft).size(px(12.)))
                                                .on_click(cx.listener(move |this, _, _, cx| this.copy_items(vec![(rel.clone(), is_dir)], SyncDir::RightToLeft, cx))),
                                        )
                                    }),
                            ),
                    );
                }
                list.into_any_element()
            }
        } else {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(p.text_secondary)
                .child(Icon::new(L::GitCompareArrows).size(px(36.)).text_color(p.text_tertiary))
                .child(t!("Alt klasörlerle karşılaştırmak için iki klasör seçin."))
                .into_any_element()
        };

        v_flex()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .bg(p.content_bg)
            .text_color(p.text)
            .child(
                TitleBar::new()
                    .h(theme::TITLEBAR_H)
                    .bg(p.titlebar_bg)
                    .border_color(transparent_black())
                    .child(div().text_xs().text_color(p.text_secondary).child(t!("Klasörleri karşılaştır"))),
            )
            .child(header)
            .child(body)
            .children(crate::prompt::current(window, cx))
    }
}
