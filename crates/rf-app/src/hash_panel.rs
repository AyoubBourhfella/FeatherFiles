//! Hashes panel (Files' properties "Hashes" tab): MD5 / SHA-1 / SHA-256 / SHA-384 / SHA-512 / CRC32 computed
//! on a background thread with progress + cancel. Each row has a copy button and a compare input
//! (paste a hash: green check on match, red X otherwise). Laid out for a ~300 px side panel.
//!
//! Embed: `cx.new(|cx| HashPanel::new(path, cx))`; call `panel.update(cx, |p, cx| p.set_path(path, cx))`
//! to switch files (the running computation is cancelled). Dropping the entity cancels too.
#![allow(dead_code)]

use crate::t;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::assets::IconName as L;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::format;
use rf_win::hash::{Cancelled, Hashes};

use crate::theme::{self, Palette};

const ALGOS: [&str; 6] = ["MD5", "SHA-1", "SHA-256", "SHA-384", "SHA-512", "CRC32"];
const GREEN: u32 = 0x30D158;

#[derive(Clone, PartialEq)]
enum Phase {
    Running,
    Done,
    Cancelled,
    Failed(String),
}

enum Ev {
    Progress(u64, u64),
    Done(Result<Hashes, String>, bool),
}

pub struct HashPanel {
    path: PathBuf,
    phase: Phase,
    done: u64,
    total: u64,
    hashes: Option<Hashes>,
    cancel: Arc<AtomicBool>,
    quick_verify: Option<Entity<InputState>>,
    compare: Vec<Entity<InputState>>,
    copied: Option<usize>,
    _subs: Vec<Subscription>,
    _task: Option<Task<()>>,
    _copy_task: Option<Task<()>>,
}

impl Drop for HashPanel {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl HashPanel {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            path: PathBuf::new(),
            phase: Phase::Running,
            done: 0,
            total: 0,
            hashes: None,
            cancel: Arc::new(AtomicBool::new(false)),
            quick_verify: None,
            compare: Vec::new(),
            copied: None,
            _subs: Vec::new(),
            _task: None,
            _copy_task: None,
        };
        this.set_path(path, cx);
        this
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Cancels the running computation (if any) and starts hashing `path`.
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.path = path.clone();
        self.phase = Phase::Running;
        self.done = 0;
        self.total = 0; // filled in by the first progress event (no stat on the UI thread)
        self.hashes = None;
        self.copied = None;
        // Reset compare fields (created lazily on first render).
        self.compare.clear();
        self._subs.clear();

        let (tx, mut rx) = mpsc::unbounded::<Ev>();
        std::thread::Builder::new()
            .name("rf-hash".into())
            .spawn(move || {
                let last = std::cell::Cell::new(Instant::now() - Duration::from_secs(1));
                let ptx = tx.clone();
                let c2 = cancel.clone();
                let r = rf_win::hash::compute(
                    &path,
                    &mut |d, t| {
                        if last.get().elapsed() >= Duration::from_millis(80) || d >= t {
                            last.set(Instant::now());
                            let _ = ptx.unbounded_send(Ev::Progress(d, t));
                        }
                    },
                    &move || c2.load(Ordering::Relaxed),
                );
                let (res, cancelled) = match r {
                    Ok(h) => (Ok(h), false),
                    Err(e) if e.downcast_ref::<Cancelled>().is_some() => (Err(String::new()), true),
                    Err(e) => (Err(format!("{e:#}")), false),
                };
                let _ = tx.unbounded_send(Ev::Done(res, cancelled));
            })
            .ok();

        self._task = Some(cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut evs = vec![first];
                while let Ok(e) = rx.try_recv() {
                    evs.push(e);
                }
                let mut finished = false;
                let alive = this
                    .update(cx, |v, cx| {
                        for e in evs {
                            match e {
                                Ev::Progress(d, t) => {
                                    v.done = d;
                                    v.total = t;
                                }
                                Ev::Done(r, cancelled) => {
                                    finished = true;
                                    match r {
                                        Ok(h) => {
                                            v.done = h.size;
                                            v.total = h.size;
                                            v.hashes = Some(h);
                                            v.phase = Phase::Done;
                                        }
                                        Err(_) if cancelled => v.phase = Phase::Cancelled,
                                        Err(m) => v.phase = Phase::Failed(m),
                                    }
                                }
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if finished || !alive {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Stops the running computation.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        cx.notify();
    }

    fn values(&self) -> Option<[&str; 6]> {
        self.hashes.as_ref().map(|h| [&*h.md5, &*h.sha1, &*h.sha256, &*h.sha384, &*h.sha512, &*h.crc32])
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_verify.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::t!("Beklenen hash'i yapıştır (tüm algoritmalarda ara)")));
            self._subs.push(cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            self.quick_verify = Some(input);
        }
        if !self.compare.is_empty() {
            return;
        }
        for _ in 0..ALGOS.len() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::t!("Karşılaştır: hash yapıştır")));
            self._subs.push(cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            self.compare.push(input);
        }
    }

    fn paste_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        if let Some(q) = &self.quick_verify {
            q.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        cx.notify();
    }

    fn copy(&mut self, i: usize, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(i);
        self._copy_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update(cx, |v, cx| {
                v.copied = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

/// How a pasted hash differs from the computed one, character by character, for showing it: each place holds the pasted character
/// (or `None` where the paste is shorter) and whether it differs from the computed one there. A pasted hash longer than the computed
/// one has its extra characters marked as different. (A Discord request: say WHERE it differs, not only that it does.)
fn diff_marks(computed: &str, typed: &str) -> Vec<(Option<char>, bool)> {
    let (a, b): (Vec<char>, Vec<char>) = (computed.chars().collect(), typed.chars().collect());
    (0..a.len().max(b.len())).map(|i| (b.get(i).copied(), a.get(i) != b.get(i))).collect()
}

/// Lowercases and strips whitespace / `0x` so pasted hashes compare cleanly.
fn normalize(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    t.strip_prefix("0x").map(str::to_string).unwrap_or(t)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickMatch {
    Matched(&'static str),
    Mismatch(Option<&'static str>),
}

/// Strips optional `sha256:` / `md5:` / etc. prefixes and matches a pasted hash against all computed algorithms.
pub(crate) fn match_any_hash(computed: &[(&'static str, &str)], pasted: &str) -> Option<QuickMatch> {
    let mut s = pasted.trim();
    if let Some((prefix, rest)) = s.split_once(':') {
        let p = prefix.trim().to_ascii_lowercase();
        if matches!(p.as_str(), "md5" | "sha1" | "sha-1" | "sha256" | "sha-256" | "sha384" | "sha-384" | "sha512" | "sha-512" | "crc32") {
            s = rest;
        }
    }
    let norm = normalize(s);
    if norm.is_empty() {
        return None;
    }
    for &(algo, val) in computed {
        if normalize(val) == norm {
            return Some(QuickMatch::Matched(algo));
        }
    }
    let guess = match norm.len() {
        8 => Some("CRC32"),
        32 => Some("MD5"),
        40 => Some("SHA-1"),
        64 => Some("SHA-256"),
        96 => Some("SHA-384"),
        128 => Some("SHA-512"),
        _ => None,
    };
    Some(QuickMatch::Mismatch(guess))
}

impl Render for HashPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let p = Palette::for_window(window);
        let green: Hsla = rgb(GREEN).into();
        let name = rf_core::history::display_name(&self.path);

        let frac = if self.total > 0 { (self.done as f32 / self.total as f32).clamp(0., 1.) } else { 0. };
        let running = self.phase == Phase::Running;

        let header = v_flex()
            .gap_0p5()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(name),
            )
            .child(div().text_xs().text_color(p.text_secondary).child(format::size(self.total)));

        let status: AnyElement = match &self.phase {
            Phase::Running => v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .h(px(6.))
                                .rounded_full()
                                .bg(p.hover)
                                .overflow_hidden()
                                .child(div().h_full().w(relative(frac)).rounded_full().bg(p.accent)),
                        )
                        .child(div().w(px(36.)).text_xs().text_color(p.text_secondary).child(crate::i18n::pct(frac * 100.)))
                        .child(
                            div()
                                .id("hp-cancel")
                                .px_2()
                                .py_0p5()
                                .rounded(theme::RADIUS_SM)
                                .text_xs()
                                .bg(p.hover)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.pressed))
                                .child(t!("İptal"))
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(format!("{} / {}", format::size(self.done), format::size(self.total))),
                )
                .into_any_element(),
            Phase::Cancelled => div()
                .id("hp-retry")
                .text_xs()
                .text_color(p.text_secondary)
                .child(t!("İptal edildi. Yeniden hesaplamak için tıklayın."))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    let path = this.path.clone();
                    this.set_path(path, cx);
                }))
                .into_any_element(),
            Phase::Failed(m) => h_flex()
                .gap_1()
                .items_start()
                .text_xs()
                .text_color(p.danger)
                .child(Icon::new(L::TriangleAlert).size(px(13.)))
                .child(div().flex_1().min_w_0().child(crate::i18n::td(m)))
                .into_any_element(),
            Phase::Done => div().into_any_element(),
        };

        let values = self.values();
        let quick_raw = self.quick_verify.as_ref().map(|q| q.read(cx).value().to_string()).unwrap_or_default();
        let quick_match = values.and_then(|v| {
            let pairs: Vec<(&'static str, &str)> = ALGOS.iter().copied().zip(v).collect();
            match_any_hash(&pairs, &quick_raw)
        });
        let quick_bar = self.quick_verify.as_ref().map(|qv| {
            v_flex()
                .gap_1()
                .p_2()
                .rounded(theme::RADIUS)
                .bg(p.hover)
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(div().flex_1().min_w_0().child(crate::text_menu::input(qv)))
                        .child(
                            h_flex()
                                .id("hp-quick-paste")
                                .h(px(26.))
                                .px_2()
                                .gap_1()
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .bg(p.pressed)
                                .cursor_pointer()
                                .text_xs()
                                .child(Icon::new(L::ClipboardPaste).size(px(13.)))
                                .child(t!("Yapıştır"))
                                .on_click(cx.listener(|this, _, window, cx| this.paste_quick(window, cx))),
                        ),
                )
                .when_some(quick_match, |d, qm| {
                    let (icon, color, text) = match qm {
                        QuickMatch::Matched(algo) => (L::CircleCheck, green, format!("{algo} {}", t!("eşleşiyor"))),
                        QuickMatch::Mismatch(Some(algo)) => (L::CircleX, p.danger, format!("{} ({algo})", t!("Eşleşmiyor"))),
                        QuickMatch::Mismatch(None) => (L::CircleX, p.danger, t!("Eşleşmiyor").to_string()),
                    };
                    d.child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .text_xs()
                            .text_color(color)
                            .child(Icon::new(icon).size(px(14.)))
                            .child(text),
                    )
                })
        });
        let mut rows = v_flex().gap_2();
        for (i, algo) in ALGOS.iter().enumerate() {
            let value = values.map(|v| v[i].to_string());
            let typed = normalize(&self.compare[i].read(cx).value());
            let verdict: Option<bool> = match (&value, typed.is_empty()) {
                (Some(v), false) => Some(*v == typed),
                _ => None,
            };
            let copied = self.copied == Some(i);
            let copy_val = value.clone();
            rows = rows.child(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded(theme::RADIUS)
                    .bg(p.hover)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_secondary).child(*algo))
                            .child(
                                div()
                                    .id(("hp-copy", i))
                                    .size(px(24.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(theme::RADIUS_SM)
                                    .when(value.is_some(), |d| d.cursor_pointer().hover(|s| s.bg(p.pressed)))
                                    .when(value.is_none(), |d| d.opacity(0.4))
                                    .child(if copied {
                                        Icon::new(L::Check).size(px(14.)).text_color(green)
                                    } else {
                                        Icon::new(L::Copy).size(px(14.)).text_color(p.text_secondary)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(v) = copy_val.clone() {
                                            this.copy(i, v, cx);
                                        }
                                    })),
                            ),
                    )
                    .child(match &value {
                        Some(v) => div()
                            .w_full()
                            .text_xs()
                            .font_family("Consolas")
                            .text_color(p.text)
                            .child(v.clone())
                            .into_any_element(),
                        None => div()
                            .text_xs()
                            .text_color(p.text_tertiary)
                            .child(if running { t!("Hesaplanıyor…") } else { "—" })
                            .into_any_element(),
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(div().flex_1().min_w_0().child(crate::text_menu::input(&self.compare[i])))
                            .children(verdict.map(|ok| {
                                Icon::new(if ok { L::CircleCheck } else { L::CircleX })
                                    .size(px(18.))
                                    .text_color(if ok { green } else { p.danger })
                            })),
                    )
                    // where a pasted hash differs: its characters, the different ones in red, missing ones as a faint dot
                    .when(verdict == Some(false), |c| {
                        let marks = diff_marks(value.as_deref().unwrap_or_default(), &typed);
                        c.child(h_flex().flex_wrap().text_xs().font_family("Consolas").children(marks.into_iter().map(|(ch, differs)| {
                            let shown = ch.map_or_else(|| "·".to_string(), |c| c.to_string());
                            div().child(shown).text_color(match (ch, differs) {
                                (None, _) => p.text_tertiary,
                                (Some(_), true) => p.danger,
                                (Some(_), false) => p.text_secondary,
                            })
                        })))
                    }),
            );
        }

        v_flex().w_full().gap_3().p_3().child(header).child(status).children(quick_bar).child(rows)
    }
}

#[cfg(test)]
mod diff_tests {
    use super::{QuickMatch, diff_marks, match_any_hash};

    #[test]
    fn the_places_that_differ_are_marked_and_missing_ones_are_empty() {
        let m = diff_marks("abcd", "abxd");
        assert_eq!(m, vec![(Some('a'), false), (Some('b'), false), (Some('x'), true), (Some('d'), false)]);
        let short = diff_marks("abcd", "ab");
        assert_eq!(short, vec![(Some('a'), false), (Some('b'), false), (None, true), (None, true)]);
        let long = diff_marks("ab", "abz");
        assert_eq!(long, vec![(Some('a'), false), (Some('b'), false), (Some('z'), true)]);
    }

    #[test]
    fn quick_verify_auto_detects_algorithm_and_strips_prefix() {
        let pairs = [
            ("MD5", "d41d8cd98f00b204e9800998ecf8427e"),
            ("SHA-256", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            ("CRC32", "00000000"),
        ];
        assert_eq!(match_any_hash(&pairs, "   "), None);
        assert_eq!(match_any_hash(&pairs, "sha256:E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"), Some(QuickMatch::Matched("SHA-256")));
        assert_eq!(match_any_hash(&pairs, "0x00000000"), Some(QuickMatch::Matched("CRC32")));
        assert_eq!(match_any_hash(&pairs, "ffffffff"), Some(QuickMatch::Mismatch(Some("CRC32"))));
        assert_eq!(match_any_hash(&pairs, "abc"), Some(QuickMatch::Mismatch(None)));
    }
}
