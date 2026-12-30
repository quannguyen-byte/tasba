//! Giao diện Sắp xếp file: trang `Page::Sort` trong bảng của pill (rộng 438 px)
//! và trang Cài đặt → "Sắp xếp file" để quản lý luật, kéo đổi thứ tự và xem trước trực tiếp.

use pilune_core::{t, tf};
use pilune_core::color::{BAD, BLACK, Color, MUTED, WARN, WHITE};
use pilune_core::msg::Action;
use pilune_core::settings::{self, Settings, Tab};
use pilune_core::sort::{
    Do, HistoryEntry, ICON_DIR, RunStatus, SortFileMenu, SortRow, UNMATCHED_GROUP, dest_filename,
    explain_tooltip, folder_label, is_renamed, normalize_path, sort_window,
};
use pilune_ui::node::{
    Align, Gesture, Key, Kind, Len, Motion, Node, Shape, TextStyle, col, icon, pic, row, shape,
    space, stack, text,
};

use super::cards::{blank, switch};
use super::panel::{PANEL_W, empty_state, short_ago, sub_header_with};
use super::{Cx, digits, ellipsis, icon_button, small_button};

type N = Node<Action>;

/// Nhóm kéo thả riêng của danh sách luật trong Cài đặt → Sắp xếp file.
pub const SORT_RULES_GROUP: u64 = 3;

const PAD_X: f32 = 18.0;
const INNER_W: f32 = PANEL_W - PAD_X * 2.0;
const ROW_H: f32 = 38.0;
const SCROLLBAR_W: f32 = 6.0;

fn act(what: Do) -> Action {
    Action::Sort(what)
}

/// Icon thật của thư mục từ Windows (fallback icon mảnh nếu đang nạp).
pub(crate) fn real_folder_icon(cx: &Cx, size: f32) -> N {
    match cx.app.sort.icon_for_key(ICON_DIR) {
        Some(p) => pic(p, size, size),
        None => icon("f-folder", size).color(MUTED),
    }
}

/// Icon thật của loại file từ Windows theo tên file (hoặc đường dẫn đầy đủ cho `.exe`/`.lnk`).
pub(crate) fn real_file_icon(
    cx: &Cx,
    full_path: Option<&str>,
    name: &str,
    is_dir: bool,
    size: f32,
) -> N {
    match cx.app.sort.icon_for_name(full_path, name, is_dir) {
        Some(p) => pic(p, size, size),
        None if is_dir => icon("f-folder", size).color(MUTED),
        None => icon("f-document", size).color(MUTED),
    }
}

/// Icon thật của loại file theo khoá đuôi (ví dụ `".pdf"`, `".jpg"`, `ICON_DIR`).
pub(crate) fn real_key_icon(cx: &Cx, key: &str, size: f32) -> N {
    match cx.app.sort.icon_for_key(key) {
        Some(p) => pic(p, size, size),
        None if key == ICON_DIR => icon("f-folder", size).color(MUTED),
        None => icon("f-document", size).color(MUTED),
    }
}

/// Ô đánh dấu (tất cả / một phần / bỏ chọn), vùng bấm tối thiểu 28×28 px.
fn check_box(accent: Color, checked: usize, total: usize, label: String, action: Action) -> N {
    let box_node = if total > 0 && checked == total {
        row([icon("f-checkmark", 12.0).color(BLACK)])
            .size(17.0, 17.0)
            .center()
            .radius(5.0)
            .bg(accent)
    } else if checked > 0 {
        row([icon("f-subtract", 11.0).color(BLACK)])
            .size(17.0, 17.0)
            .center()
            .radius(5.0)
            .bg(accent.alpha(0.75))
    } else {
        space().size(17.0, 17.0).radius(5.0).bg(WHITE.alpha(0.15))
    };
    row([box_node])
        .size(28.0, 28.0)
        .center()
        .radius(7.0)
        .hover(WHITE.alpha(0.08))
        .button(label, action)
}

/// Thanh cuộn mảnh cho danh sách ảo hoá.
fn virtual_scrollbar(list_h: f32, thumb_h: f32, thumb_y: f32, active: bool) -> N {
    if !active {
        return space().size(SCROLLBAR_W, list_h);
    }
    let track = blank(Len::Px(4.0), list_h)
        .bg(WHITE.alpha(0.06))
        .radius(2.0);
    let thumb = blank(Len::Px(4.0), thumb_h.min(list_h))
        .bg(WHITE.alpha(0.28))
        .radius(2.0);
    stack([
        row([track]).pad(1.0, 0.0, 1.0, 0.0),
        row([thumb]).pad(1.0, thumb_y.max(0.0), 1.0, 0.0),
    ])
    .size(SCROLLBAR_W, list_h)
}

// ============================================================================
// Trang "Sắp xếp" trong bảng của pill (`Page::Sort`, rộng 438 px)
// ============================================================================

pub fn page_sort(cx: &Cx, max_h: f32) -> N {
    let sort = &cx.app.sort;
    let accent = cx.theme().accent;

    let rules_btn = small_button(t!("Luật", "Rules"), Action::Settings(settings::Do::Open(Tab::Sort)));
    let header = sub_header_with(t!("Sắp xếp", "Sort"), Some(rules_btn));

    let (folder_bar, folder_bar_h) = folder_strip(cx, PAD_X);

    let mut top_cards: Vec<N> = Vec::new();
    let mut top_h = 0.0_f32;

    // Lần dở dang sau khi mất điện luôn hiện trên cùng.
    if let Some(inter) = sort.interrupted.first() {
        top_cards.push(interrupted_banner(accent, inter));
        top_h += 98.0;
    }

    // Cảnh báo theo dõi của thư mục đang xem (ví dụ ổ rời, ổ mạng).
    if let Some(folder) = sort.current_folder() {
        let key = normalize_path(&folder.path);
        if let Some((_, msg)) = sort
            .notices
            .iter()
            .find(|(k, _)| normalize_path(k).eq_ignore_ascii_case(&key))
        {
            top_cards.push(watch_notice_banner(msg));
            top_h += 42.0;
        }
    }

    // Chân trang đứng yên: công tắc Tự xếp file mới + nút Chuyển N file.
    let (footer, footer_h) = sort_footer(cx);

    // Chiều cao khả dụng cho phần thân chính (đầu trang 62 px + hàng thư mục + thông báo + chân trang).
    let body_h = (max_h.min(620.0) - 62.0 - folder_bar_h - top_h - footer_h).max(76.0);

    let main_body = if let Some(err) = &sort.error {
        let path = sort.current_folder().map_or("", |f| f.path.as_str());
        unsortable_view(err, path, body_h)
    } else if sort.busy {
        busy_view(cx, accent, &sort.progress, body_h)
    } else if sort.plan.is_none()
        && let Some(done) = &sort.just_done
    {
        done_view(cx, accent, done, body_h)
    } else if let Some(plan) = &sort.plan {
        if plan.items.is_empty() && plan.unmatched.is_empty() && plan.skipped.is_empty() {
            empty_with_recent(cx, body_h)
        } else {
            virtual_plan_list(cx, body_h)
        }
    } else if sort.config.folders.is_empty() {
        col([empty_state(t!("Chưa có thư mục nào, bấm + để thêm", "No folders. Click + to add one"))])
            .pad(PAD_X, 6.0, PAD_X, 6.0)
            .w(Len::Px(PANEL_W))
            .h(Len::Px(body_h))
    } else {
        empty_with_recent(cx, body_h)
    };

    let mut page_kids = vec![header, folder_bar];
    if !top_cards.is_empty() {
        page_kids.push(
            col(top_cards)
                .gap(8.0)
                .pad(PAD_X, 0.0, PAD_X, 8.0)
                .w(Len::Px(PANEL_W)),
        );
    }
    page_kids.push(main_body);
    page_kids.push(footer);

    let base = col(page_kids).w(Len::Px(PANEL_W));

    if let Some(menu) = &sort.file_menu {
        let overlay = file_context_menu(cx, menu, max_h);
        stack([base, overlay]).w(Len::Px(PANEL_W))
    } else {
        base
    }
}

/// Hàng chọn thư mục (Tải xuống, Màn hình nền, các thư mục đã thêm) kèm số file chờ + nút `+`.
fn folder_strip(cx: &Cx, pad: f32) -> (N, f32) {
    let sort = &cx.app.sort;
    let accent = cx.theme().accent;

    let mut chips: Vec<(N, f32)> = Vec::with_capacity(sort.config.folders.len() + 1);
    for (idx, f) in sort.config.folders.iter().enumerate() {
        let active = idx == sort.selected;
        let name = folder_label(&f.path);
        let count = if active && let Some(p) = &sort.plan {
            p.items.len()
        } else {
            sort.pending_for(&f.path)
        };
        let label_w = (name.chars().count() as f32 * 7.6 + 22.0).clamp(64.0, 150.0);
        let badge_w = if count > 0 {
            8.0 * count.to_string().len() as f32 + 10.0
        } else {
            0.0
        };
        let est_w = label_w + badge_w;

        let mut parts = vec![
            ellipsis(&name, 13.0, if active { 600 } else { 500 })
                .max_w(label_w - 20.)
                .color(if active { WHITE } else { MUTED }),
        ];
        if count > 0 {
            let num_col = if active { accent } else { MUTED };
            parts.push(digits(
                &format!("sort-fc-{idx}"),
                &count.to_string(),
                12.0,
                600,
                num_col,
            ));
        }
        let bg = if active {
            accent.alpha(0.22)
        } else {
            WHITE.alpha(0.08)
        };
        let chip = row(parts)
            .gap(6.0)
            .align(Align::Center)
            .h(Len::Px(28.0))
            .pad(10.0, 0.0, 10.0, 0.0)
            .bg(bg)
            .hover(WHITE.alpha(0.15))
            .radius(9.0)
            .key(Key::at("sort-folder", idx), Motion::Slide)
            .button(tf!("Thư mục {name}", "Folder {name}"), act(Do::SelectFolder(idx)))
            .tip(&f.path);
        chips.push((chip, est_w));
    }

    let add_btn =
        icon_button("f-add", 14.0, t!("Thêm thư mục", "Add folder"), act(Do::PickFolder)).tip(t!("Thêm thư mục", "Add folder"));
    chips.push((add_btn, 28.0));

    // Tự xuống hàng nếu nhiều thư mục để không bao giờ tràn chiều ngang 438 px.
    let gap = 6.0;
    let mut rows: Vec<Vec<N>> = vec![Vec::new()];
    let mut used = 0.0_f32;
    for (chip, w) in chips {
        if !rows.last().unwrap().is_empty() && used + gap + w > INNER_W {
            rows.push(Vec::new());
            used = 0.0;
        }
        used += if used > 0.0 { gap + w } else { w };
        rows.last_mut().unwrap().push(chip);
    }
    let row_count = rows.len().max(1);
    let total_h = row_count as f32 * 28.0 + (row_count.saturating_sub(1)) as f32 * 6.0 + 10.0;
    let node = col(rows
        .into_iter()
        .map(|r| row(r).gap(gap))
        .collect::<Vec<_>>())
    .gap(6.0)
    .pad(pad, 0.0, pad, 10.0)
    .w(Len::Px(PANEL_W));
    if row_count > 2 {
        (node.h(Len::Px(72.)).scroll(), 72.)
    } else {
        (node, total_h)
    }
}

fn interrupted_banner(accent: Color, run: &HistoryEntry) -> N {
    let fname = folder_label(&run.folder);
    let moved = run.moves.len();
    let title_row = row([
        icon("f-warning", 16.0).color(WARN),
        col([
            ellipsis(t!("Lần xếp trước bị ngắt giữa chừng", "Last sort was interrupted"), 13.5, 600).color(WHITE),
            ellipsis(tf!("{fname} · {moved} file đã chuyển", "{fname} · {moved} files moved"), 12.0, 500).color(MUTED),
        ])
        .gap(1.0)
        .grow(),
    ])
    .gap(9.0)
    .align(Align::Center);

    let rollback = row([text(t!("Trả về chỗ cũ", "Restore"), 12.5, 600).color(BLACK)])
        .h(Len::Px(28.0))
        .pad(11.0, 0.0, 11.0, 0.0)
        .center()
        .bg(accent)
        .hover(WHITE.alpha(0.15))
        .radius(8.0)
        .button(t!("Trả về chỗ cũ", "Restore"), act(Do::RecoverUndo(run.id.clone())));

    let keep = row([text(t!("Để nguyên", "Keep"), 12.5, 600).color(WHITE)])
        .h(Len::Px(28.0))
        .pad(11.0, 0.0, 11.0, 0.0)
        .center()
        .bg(WHITE.alpha(0.12))
        .hover(WHITE.alpha(0.18))
        .radius(8.0)
        .button(t!("Để nguyên", "Keep"), act(Do::RecoverKeep(run.id.clone())));

    col([title_row, row([rollback, keep]).gap(8.0)])
        .gap(8.0)
        .pad(12.0, 10.0, 12.0, 10.0)
        .w(Len::Px(INNER_W))
        .bg(WARN.alpha(0.14))
        .radius(13.0)
        .key(Key::at("sort-recover", &run.id), Motion::Slide)
}

fn watch_notice_banner(msg: &str) -> N {
    row([
        icon("f-warning", 14.0).color(WARN),
        ellipsis(msg, 12.0, 500).color(WHITE).grow().tip(msg),
    ])
    .gap(8.0)
    .align(Align::Center)
    .h(Len::Px(34.0))
    .w(Len::Px(INNER_W))
    .pad(10.0, 0.0, 10.0, 0.0)
    .bg(WARN.alpha(0.12))
    .radius(10.0)
}

fn unsortable_view(err: &str, path: &str, body_h: f32) -> N {
    let reason_style = TextStyle {
        lines: 4,
        line: 1.35,
        ..TextStyle::new(13.0, 500)
    };
    let mut kids = vec![
        row([
            icon("f-warning", 18.0).color(BAD),
            ellipsis(t!("Không thể sắp xếp thư mục này", "Cannot sort this folder"), 14.0, 600)
                .color(WHITE)
                .grow(),
        ])
        .gap(8.0)
        .align(Align::Center),
        Node::new(Kind::Text(err.to_string(), reason_style)).color(WHITE.alpha(0.88)),
    ];
    if !path.is_empty() {
        kids.push(ellipsis(path, 12.0, 500).color(MUTED).tip(path));
    }
    kids.push(row([small_button(t!("Thử lại", "Retry"), act(Do::Scan))]).pad(0.0, 4.0, 0.0, 0.0));
    let card = col(kids)
        .gap(7.0)
        .pad(14.0, 13.0, 14.0, 13.0)
        .w(Len::Px(INNER_W))
        .bg(BAD.alpha(0.12))
        .radius(14.0);
    col([card])
        .pad(PAD_X, 2.0, PAD_X, 6.0)
        .w(Len::Px(PANEL_W))
        .h(Len::Px(body_h))
        .scroll()
        .key(Key::of("sort-err"), Motion::Slide)
}

fn busy_view(cx: &Cx, accent: Color, progress: &str, body_h: f32) -> N {
    let label = if progress.is_empty() {
        t!("Đang quét thư mục…", "Scanning folder…")
    } else {
        progress
    };
    let card = col([row([
        icon("f-layer", 16.0).color(accent),
        ellipsis(label, 14.0, 600).color(WHITE).grow(),
    ])
    .gap(8.0)
    .align(Align::Center)])
    .gap(10.0)
    .pad(14.0, 14.0, 14.0, 14.0)
    .w(Len::Px(INNER_W))
    .bg(cx.theme().accent_light.alpha(0.085))
    .radius(14.0);
    col([card])
        .pad(PAD_X, 4.0, PAD_X, 6.0)
        .w(Len::Px(PANEL_W))
        .h(Len::Px(body_h))
}

fn done_view(cx: &Cx, accent: Color, done: &HistoryEntry, body_h: f32) -> N {
    let is_undo =
        done.undo_of.is_some() || matches!(done.status, RunStatus::Pending | RunStatus::RolledBack);
    let count = done.moves.len();
    let incomplete = !done.skipped.is_empty();
    let headline = if incomplete && count == 0 {
        if is_undo {
            t!("Chưa thể hoàn tác", "Cannot undo yet").into()
        } else {
            t!("Chưa chuyển được file nào", "No files moved").into()
        }
    } else if is_undo {
        tf!("Đã hoàn tác {count} file", "Restored {count} files")
    } else {
        tf!("Đã chuyển {count} file", "Moved {count} files")
    };
    let mut head_kids = vec![
        if incomplete {
            icon("f-warning", 18.0).color(WARN)
        } else {
            icon("f-checkmark-circle", 18.0).color(accent)
        },
        ellipsis(&headline, 15.0, 600).color(accent).grow(),
    ];
    if !is_undo && count > 0 {
        head_kids.push(small_button(t!("Hoàn tác", "Undo"), act(Do::Undo(done.id.clone()))));
    }
    let mut card_kids = vec![row(head_kids).gap(8.0).align(Align::Center)];
    if !done.skipped.is_empty() {
        card_kids.push(text(tf!("Bỏ qua {} file:", "Skipped {} files:", done.skipped.len()), 12.5, 600).color(WARN));
        let mut reasons = std::collections::BTreeMap::new();
        for sk in &done.skipped {
            let group = reasons.entry(&sk.reason).or_insert((0, &sk.name));
            group.0 += 1;
        }
        for (reason, (n, name)) in reasons {
            let label = if n == 1 {
                name.clone()
            } else {
                tf!("{n} file", "{n} files")
            };
            let msg = format!("{label} · {reason}");
            card_kids.push(ellipsis(&msg, 12., 500).color(MUTED).tip(&msg));
        }
    }
    card_kids.push(row([small_button(t!("Quét lại", "Rescan"), act(Do::Scan))]).pad(0.0, 4.0, 0.0, 0.0));

    let done_card = col(card_kids)
        .gap(6.0)
        .pad(14.0, 13.0, 14.0, 13.0)
        .w(Len::Px(INNER_W))
        .bg(cx.theme().accent_light.alpha(0.085))
        .radius(14.0)
        .key(Key::at("sort-done", &done.id), Motion::Slide);

    let mut items = vec![done_card];
    append_recent_nodes(cx, &mut items, INNER_W);
    col(items)
        .gap(6.0)
        .pad(PAD_X, 2.0, PAD_X, 6.0)
        .w(Len::Px(PANEL_W))
        .h(Len::Px(body_h))
        .scroll()
        .key(Key::of("sort-done-scroll"), Motion::Slide)
}

fn empty_with_recent(cx: &Cx, body_h: f32) -> N {
    let mut items = vec![empty_state(t!("Thư mục gọn rồi, chưa có file cần xếp", "All tidy. No files to sort"))];
    append_recent_nodes(cx, &mut items, INNER_W);
    col(items)
        .gap(4.0)
        .pad(PAD_X, 2.0, PAD_X, 6.0)
        .w(Len::Px(PANEL_W))
        .h(Len::Px(body_h))
        .scroll()
        .key(Key::of("sort-empty-scroll"), Motion::Slide)
}

fn append_recent_nodes(cx: &Cx, out: &mut Vec<N>, row_w: f32) {
    let recent = cx.app.sort.recent_runs();
    if recent.is_empty() {
        return;
    }
    out.push(recent_head_node(row_w));
    for run in recent {
        out.push(recent_run_row(cx, run, row_w));
    }
}

fn recent_head_node(row_w: f32) -> N {
    row([
        icon("f-history", 14.0).color(MUTED),
        text(t!("Gần đây", "Recent"), 12.5, 600).color(MUTED),
    ])
    .gap(6.0)
    .align(Align::Center)
    .h(Len::Px(ROW_H))
    .w(Len::Px(row_w))
    .pad(4.0, 6.0, 4.0, 0.0)
}

/// Chữ đứng sau số file.
fn files(n: usize) -> &'static str {
    if n == 1 { "file" } else { t!("file", "files") }
}

fn recent_run_row(cx: &Cx, run: &HistoryEntry, row_w: f32) -> N {
    let fname = folder_label(&run.folder);
    let count = run.moves.len();
    let ago = short_ago(run.at, cx.app.unix());
    let all_undone = run.moves.iter().all(|m| m.undone);
    let title = format!("{fname} · {count} {}", files(count));
    let sub = if ago.is_empty() { String::new() } else { ago };

    let right = if all_undone {
        row([text(t!("Đã hoàn tác", "Undone"), 12.0, 500).color(MUTED)])
            .h(Len::Px(28.0))
            .center()
            .pad(6.0, 0.0, 6.0, 0.0)
    } else {
        small_button(t!("Hoàn tác", "Undo"), act(Do::Undo(run.id.clone())))
    };

    let info = if sub.is_empty() {
        ellipsis(&title, 13.0, 500).color(WHITE).grow()
    } else {
        row([
            ellipsis(&title, 13.0, 500).color(WHITE),
            text(format!("· {sub}"), 12.0, 500).color(MUTED),
        ])
        .gap(5.0)
        .align(Align::Center)
        .grow()
    };

    row([info, right])
        .gap(8.0)
        .align(Align::Center)
        .h(Len::Px(ROW_H))
        .w(Len::Px(row_w))
        .pad(6.0, 0.0, 2.0, 0.0)
        .radius(9.0)
        .hover(WHITE.alpha(0.06))
        .key(Key::at("sort-recent", &run.id), Motion::Slide)
}

/// Danh sách đích + file đang mở + "Chưa có luật" + "Gần đây", ảo hoá để danh sách dài chỉ dựng dòng đang thấy.
fn virtual_plan_list(cx: &Cx, body_h: f32) -> N {
    let sort = &cx.app.sort;
    let accent = cx.theme().accent;
    let rows = sort.visible_rows();
    let vw = sort_window(rows.len(), sort.scroll_top, body_h, ROW_H);
    let has_scroll = vw.max_top > 0;
    let row_w = if has_scroll {
        INNER_W - SCROLLBAR_W - 2.0
    } else {
        INNER_W
    };

    let plan = sort.plan.as_ref().unwrap();
    let folder = sort.current_folder();
    let now_unix = cx.app.unix();

    let mut nodes: Vec<N> = Vec::with_capacity(vw.end.saturating_sub(vw.start));
    for r in &rows[vw.start..vw.end] {
        match r {
            SortRow::Group(g) => {
                let expanded = sort.expanded.contains(&g.group);
                let cb = check_box(
                    accent,
                    g.checked,
                    g.total,
                    tf!("Chọn nhóm {}", "Select group {}", g.group),
                    act(Do::ToggleGroup(g.group.clone())),
                );
                let ic = if g.trash {
                    icon("f-delete", 17.0).color(BAD)
                } else {
                    real_folder_icon(cx, 18.0)
                };
                let chev = icon(
                    if expanded {
                        "f-chevron-up"
                    } else {
                        "f-chevron-down"
                    },
                    13.0,
                )
                .color(MUTED);
                let toggle_main = row([
                    ic,
                    ellipsis(&g.group, 14.0, 600).color(WHITE).grow(),
                    digits(
                        &format!("sort-gc-{}", g.group),
                        &g.total.to_string(),
                        12.5,
                        500,
                        MUTED,
                    ),
                    text(files(g.total), 12.5, 500).color(MUTED),
                    row([chev]).size(24.0, 28.0).center(),
                ])
                .gap(7.0)
                .align(Align::Center)
                .h(Len::Px(ROW_H))
                .grow()
                .pad(4.0, 0.0, 4.0, 0.0)
                .radius(9.0)
                .hover(WHITE.alpha(0.07))
                .button(
                    tf!("Mở nhóm {}", "Open group {}", g.group),
                    act(Do::ToggleExpand(g.group.clone())),
                );

                nodes.push(
                    row([cb, toggle_main])
                        .gap(4.0)
                        .align(Align::Center)
                        .h(Len::Px(ROW_H))
                        .w(Len::Px(row_w))
                        .key(Key::at("sort-grp", &g.group), Motion::Slide),
                );
            }
            SortRow::File(idx) => {
                let item = &plan.items[*idx];
                let ticked = !sort.unticked.contains(&item.id);
                let cb = check_box(
                    accent,
                    usize::from(ticked),
                    1,
                    tf!("Chọn {}", "Select {}", item.source),
                    act(Do::ToggleFile(item.id.clone())),
                );
                let ic = real_file_icon(cx, Some(&item.from), &item.source, item.is_dir, 17.0);
                let display = if is_renamed(item) {
                    format!("{} → {}", item.source, dest_filename(item))
                } else {
                    item.source.clone()
                };
                let tip = folder
                    .and_then(|f| {
                        sort.entries
                            .iter()
                            .find(|e| e.name == item.source)
                            .map(|e| explain_tooltip(&f.rules, e, now_unix))
                    })
                    .unwrap_or_else(|| tf!("Nhận bởi luật \"{}\"", "Rule \"{}\"", item.rule_name));

                let file_btn = row([
                    ic,
                    ellipsis(&display, 13.0, if ticked { 500 } else { 400 })
                        .color(if ticked { WHITE } else { MUTED })
                        .grow(),
                ])
                .gap(8.0)
                .align(Align::Center)
                .h(Len::Px(ROW_H))
                .grow()
                .pad(4.0, 0.0, 6.0, 0.0)
                .radius(8.0)
                .hover(WHITE.alpha(0.07))
                .tip(tip)
                .button(item.source.clone(), act(Do::ToggleFile(item.id.clone())))
                .on(
                    Gesture::Right,
                    act(Do::OpenFileMenu {
                        path: item.from.clone(),
                        name: item.source.clone(),
                        unmatched: false,
                    }),
                );

                nodes.push(
                    row([cb, file_btn])
                        .gap(4.0)
                        .align(Align::Center)
                        .h(Len::Px(ROW_H))
                        .w(Len::Px(row_w))
                        .pad(18.0, 0.0, 0.0, 0.0)
                        .key(Key::at("sort-item", &item.id), Motion::Slide),
                );
            }
            SortRow::UnmatchedHead { count, expanded } => {
                let chev = icon(
                    if *expanded {
                        "f-chevron-up"
                    } else {
                        "f-chevron-down"
                    },
                    13.0,
                )
                .color(MUTED);
                nodes.push(
                    row([
                        icon("f-document-multiple", 16.0).color(MUTED),
                        ellipsis(t!("Chưa có luật", "No rules"), 13.5, 600).color(MUTED).grow(),
                        digits("sort-unmatched-c", &count.to_string(), 12.5, 500, MUTED),
                        text(files(*count), 12.5, 500).color(MUTED),
                        row([chev]).size(24.0, 28.0).center(),
                    ])
                    .gap(7.0)
                    .align(Align::Center)
                    .h(Len::Px(ROW_H))
                    .w(Len::Px(row_w))
                    .pad(6.0, 0.0, 4.0, 0.0)
                    .radius(9.0)
                    .hover(WHITE.alpha(0.07))
                    .button(
                        t!("Chưa có luật", "No rules"),
                        act(Do::ToggleExpand(UNMATCHED_GROUP.into())),
                    )
                    .key(Key::of("sort-unmatched-head"), Motion::Slide),
                );
            }
            SortRow::UnmatchedFile(name) => {
                let full_path = format!("{}\\{name}", plan.folder);
                let ic = real_file_icon(cx, Some(&full_path), name, false, 17.0);
                let tip = folder
                    .and_then(|f| {
                        sort.entries
                            .iter()
                            .find(|e| e.name == *name)
                            .map(|e| explain_tooltip(&f.rules, e, now_unix))
                    })
                    .unwrap_or_else(|| t!("Chưa có luật nào khớp file này", "No rules match this file").into());

                let info = row([ic, ellipsis(name, 13.0, 500).color(MUTED).grow()])
                    .gap(8.0)
                    .align(Align::Center)
                    .h(Len::Px(ROW_H))
                    .grow()
                    .pad(4.0, 0.0, 4.0, 0.0)
                    .radius(8.0)
                    .hover(WHITE.alpha(0.06))
                    .tip(tip)
                    .on(
                        Gesture::Right,
                        act(Do::OpenFileMenu {
                            path: full_path,
                            name: name.clone(),
                            unmatched: true,
                        }),
                    );

                let mk = row([text(t!("Tạo luật", "New rule"), 12.5, 600).color(WHITE)])
                    .h(Len::Px(28.0))
                    .pad(10.0, 0.0, 10.0, 0.0)
                    .center()
                    .bg(WHITE.alpha(0.11))
                    .hover(WHITE.alpha(0.18))
                    .radius(8.0)
                    .button(
                        tf!("Tạo luật cho {name}", "New rule for {name}"),
                        act(Do::CreateRuleFromFile(name.clone())),
                    );

                nodes.push(
                    row([info, mk])
                        .gap(6.0)
                        .align(Align::Center)
                        .h(Len::Px(ROW_H))
                        .w(Len::Px(row_w))
                        .pad(14.0, 0.0, 2.0, 0.0)
                        .key(Key::at("sort-unmatched", name), Motion::Slide),
                );
            }
            SortRow::SkippedNote {
                count,
                first_reason,
            } => {
                nodes.push(
                    row([
                        icon("f-warning", 14.0).color(WARN),
                        ellipsis(tf!("Bỏ qua {count} file: {first_reason}", "Skipped {count} files: {first_reason}"), 12.0, 500)
                            .color(WARN)
                            .grow()
                            .tip(first_reason),
                    ])
                    .gap(7.0)
                    .align(Align::Center)
                    .h(Len::Px(ROW_H))
                    .w(Len::Px(row_w))
                    .pad(6.0, 0.0, 6.0, 0.0)
                    .key(Key::of("sort-skipped-note"), Motion::Slide),
                );
            }
            SortRow::RecentHead => {
                nodes.push(recent_head_node(row_w).key(Key::of("sort-recent-head"), Motion::Slide));
            }
            SortRow::Recent(idx) => {
                if let Some(run) = sort.history.get(*idx) {
                    nodes.push(recent_run_row(cx, run, row_w));
                }
            }
        }
    }

    let list_col = col(nodes)
        .w(Len::Px(row_w))
        .h(Len::Px(body_h))
        .wheel(|steps| act(Do::ScrollSteps(steps)))
        .key(Key::of("sort-vlist"), Motion::Jump);

    if has_scroll {
        let sb = virtual_scrollbar(body_h, vw.thumb_h, vw.thumb_y, true);
        row([list_col, sb])
            .gap(2.0)
            .align(Align::Start)
            .pad(PAD_X, 0.0, PAD_X, 0.0)
            .w(Len::Px(PANEL_W))
            .h(Len::Px(body_h))
    } else {
        row([list_col])
            .align(Align::Start)
            .pad(PAD_X, 0.0, PAD_X, 0.0)
            .w(Len::Px(PANEL_W))
            .h(Len::Px(body_h))
    }
}

/// Chân trang đứng yên: công tắc Tự xếp file mới + nút Chuyển N file.
fn sort_footer(cx: &Cx) -> (N, f32) {
    let sort = &cx.app.sort;
    let accent = cx.theme().accent;
    let checked = sort.checked_count();
    let watch = sort.current_folder().is_some_and(|f| f.watch);
    let can_watch = sort.current_folder().is_some();

    let watch_row = if can_watch {
        row([
            ellipsis(t!("Tự xếp file mới", "Auto-sort new files"), 13.5, 500).color(WHITE).grow(),
            switch(cx, "sort-watch", watch),
        ])
        .align(Align::Center)
        .h(Len::Px(34.0))
        .w(Len::Px(INNER_W))
        .pad(4.0, 0.0, 2.0, 0.0)
        .radius(9.0)
        .hover(WHITE.alpha(0.06))
        .button(t!("Tự xếp file mới", "Auto-sort new files"), act(Do::SetWatch(sort.selected, !watch)))
    } else {
        space().size(INNER_W, 8.0)
    };

    let active = checked > 0 && !sort.busy && sort.error.is_none();
    let btn_label = if sort.busy {
        t!("Đang xử lý…", "Working…").into()
    } else {
        tf!("Chuyển {checked} file", "Move {checked} files")
    };
    let mut btn = row([text(&btn_label, 14.0, 600).color(if active { BLACK } else { MUTED })])
        .w(Len::Px(INNER_W))
        .h(Len::Px(38.0))
        .center()
        .radius(12.0)
        .key(Key::of("sort-apply-btn"), Motion::Jump);
    btn = if active {
        btn.bg(accent)
            .hover(WHITE.alpha(0.15))
            .button(btn_label, act(Do::Apply))
    } else {
        btn.bg(cx.theme().accent_light.alpha(0.085))
    };

    let total_h = if can_watch {
        34.0 + 8.0 + 38.0 + 22.0
    } else {
        8.0 + 8.0 + 38.0 + 22.0
    };
    let node = col([watch_row, btn])
        .gap(8.0)
        .pad(PAD_X, 6.0, PAD_X, 16.0)
        .w(Len::Px(PANEL_W));
    (node, total_h)
}

/// Menu chuột phải trên một file trong danh sách (Mở, Mở vị trí file, Để yên file này, Tạo luật từ file này).
fn file_context_menu(cx: &Cx, menu: &SortFileMenu, max_h: f32) -> N {
    let menu_bg = cx.theme().surface.menu;
    let menu_w = 224.0;
    let item = |ic: &'static str, label: &'static str, action: Action| {
        row([
            icon(ic, 15.0).color(MUTED),
            text(label, 13.5, 600).color(WHITE),
        ])
        .gap(10.0)
        .align(Align::Center)
        .h(Len::Px(32.0))
        .pad(10.0, 0.0, 10.0, 0.0)
        .radius(9.0)
        .hover(WHITE.alpha(0.10))
        .button(label, action)
    };
    let sep = row([blank(Len::Fill(1.0), 1.0).bg(WHITE.alpha(0.10))]).pad(8.0, 4.0, 8.0, 4.0);
    let card = col([
        row([
            real_file_icon(cx, Some(&menu.path), &menu.name, false, 16.0),
            ellipsis(&menu.name, 12.5, 600).color(MUTED).grow(),
        ])
        .gap(8.0)
        .align(Align::Center)
        .h(Len::Px(28.0))
        .pad(10.0, 0.0, 10.0, 0.0),
        sep,
        item("f-open", t!("Mở", "Open"), act(Do::OpenFile(menu.path.clone()))),
        item(
            "f-folder-open",
            t!("Mở vị trí file", "Open file location"),
            act(Do::RevealFile(menu.path.clone())),
        ),
        item(
            "f-eye-off",
            t!("Để yên file này", "Skip this file"),
            act(Do::IgnoreFile(menu.name.clone())),
        ),
        item(
            "f-sparkle",
            t!("Tạo luật từ file này", "Make rule from file"),
            act(Do::CreateRuleFromFile(menu.name.clone())),
        ),
    ])
    .pad(6.0, 6.0, 6.0, 6.0)
    .w(Len::Px(menu_w))
    .bg(menu_bg)
    .radius(14.0);

    let border = shape(
        Shape::Edge {
            width: 1.0,
            value: 1.0,
            color: WHITE.alpha(0.10),
        },
        Len::Fill(1.0),
        Len::Fill(1.0),
    )
    .radius(14.0);

    let framed = stack([card, border]).w(Len::Px(menu_w)).radius(14.0);
    let backdrop = blank(Len::Px(PANEL_W), max_h.min(620.0))
        .bg(cx.theme().deep.alpha(0.4))
        .on(Gesture::Click, act(Do::CloseFileMenu))
        .on(Gesture::Right, act(Do::CloseFileMenu));
    let x = ((PANEL_W - menu_w) * 0.5).max(16.0);
    let y = 136.0_f32.min((max_h - 210.0).max(64.0));
    stack([backdrop, row([framed]).pad(x, y, 0.0, 0.0)])
        .w(Len::Px(PANEL_W))
        .key(Key::of("sort-file-menu"), Motion::Jump)
        .over()
}

use pilune_core::sort::{
    CondField, Kind as FileKind, Preset, RuleEditor, To, rule_lead_icon_key, rule_summary,
};
use pilune_ui::node::Live;

fn field(cx: &Cx, key: Key, value: &str, hint: &str, turn: u32, typed: fn(String) -> Action) -> N {
    let input = Node::new(Kind::Input {
        hint: hint.into(),
        style: TextStyle::new(13., 500),
        make: typed,
        live: Some(Live {
            value: value.into(),
            turn,
            typed,
            nav: |_| None,
        }),
        secret: false,
    })
    .grow()
    .key(key, Motion::Jump);
    row([input])
        .grow()
        .pad(9., 0., 9., 0.)
        .h(Len::Px(32.))
        .bg(cx.theme().deep.alpha(0.65))
        .radius(9.)
}

fn option(cx: &Cx, label: &str, selected: bool, what: Do) -> N {
    let bg = if selected {
        cx.theme().accent.alpha(0.22)
    } else {
        cx.theme().accent_light.alpha(0.085)
    };
    row([ellipsis(label, 12.5, 600)
        .color(if selected {
            cx.theme().accent_light
        } else {
            WHITE
        })
        .grow()])
    .pad(9., 0., 9., 0.)
    .h(Len::Px(28.))
    .grow()
    .radius(8.)
    .bg(bg)
    .hover(WHITE.alpha(0.1))
    .button(label, act(what))
}

fn rules(cx: &Cx, ed: Option<&RuleEditor>, height: f32) -> N {
    let s = &cx.app.sort;
    let folder = s.selected;
    let mut items = vec![text(t!("Luật ở trên được xét trước", "Top rules run first"), 12.5, 500).color(MUTED)];
    if let Some(f) = s.current_folder() {
        for (index, r) in f.rules.iter().enumerate() {
            let id = s.rule_id_at(index);
            let chosen = ed.is_some_and(|e| e.index == Some(index));
            let summary = rule_summary(r);
            let dest = match &r.to {
                To::Folder(path) => real_folder_icon(cx, 16.).tip(path),
                To::Trash => icon("f-delete", 16.).color(WARN),
            };
            let edit = row([
                real_key_icon(cx, &rule_lead_icon_key(r), 16.),
                text("→", 12., 500).color(MUTED),
                dest,
                col([
                    ellipsis(&r.name, 13.5, 600),
                    ellipsis(&summary, 12., 500).color(MUTED),
                ])
                .gap(2.)
                .grow(),
            ])
            .gap(5.)
            .grow()
            .h(Len::Px(52.))
            .align(Align::Center)
            .tip(&summary)
            .button(
                &r.name,
                act(Do::EditRule {
                    folder,
                    index: Some(index),
                }),
            );
            let toggle = row([switch(cx, &format!("sort-rule-{id}"), r.on)])
                .center()
                .size(40., 36.)
                .button(
                    tf!("Bật tắt {}", "Toggle {}", r.name),
                    act(Do::ToggleRule { folder, index }),
                );
            items.push(
                row([edit, toggle])
                    .gap(4.)
                    .pad(9., 0., 7., 0.)
                    .align(Align::Center)
                    .bg(if chosen {
                        cx.theme().accent.alpha(0.17)
                    } else {
                        cx.theme().accent_light.alpha(0.085)
                    })
                    .radius(11.)
                    .hover(WHITE.alpha(0.08))
                    .key(Key::at("sort-rule", id), Motion::Slide)
                    .sort_in(
                        SORT_RULES_GROUP,
                        id,
                        Some(|id, step| act(Do::DragRule(id, step))),
                    ),
            );
        }
    }
    col(items)
        .gap(6.)
        .w(Len::Px(if ed.is_some() { 242. } else { 326. }))
        .h(Len::Px(height))
        .scroll()
        .key(Key::of("sort-rules"), Motion::Slide)
}

fn defaults(cx: &Cx) -> Vec<N> {
    let s = &cx.app.sort;
    let folder = s.selected;
    let mut items = vec![text(t!("Bộ luật có sẵn", "Presets"), 14., 600)];
    for (label, desc, what) in [
        (
            t!("Theo loại", "By type"),
            t!("Chia file vào 6 thư mục theo loại", "Sort into 6 folders by type"),
            Do::ApplyPreset {
                folder,
                preset: Preset::ByKind,
            },
        ),
        (
            t!("Theo tháng", "By month"),
            t!("Mỗi tháng một thư mục, ví dụ 2026-12", "One folder per month, e.g. 2026-12"),
            Do::ApplyPreset {
                folder,
                preset: Preset::ByMonth,
            },
        ),
        (
            t!("Bắt đầu lại", "Reset"),
            t!("Xoá các luật của thư mục này", "Clear rules for this folder"),
            Do::ResetRules(folder),
        ),
    ] {
        items.push(
            row([
                real_folder_icon(cx, 18.),
                col([text(label, 13., 600), ellipsis(desc, 12., 500).color(MUTED)])
                    .grow()
                    .gap(2.),
                icon("f-chevron-right", 12.).color(MUTED),
            ])
            .gap(8.)
            .pad(10., 0., 10., 0.)
            .h(Len::Px(52.))
            .align(Align::Center)
            .bg(cx.theme().accent_light.alpha(0.085))
            .radius(11.)
            .hover(WHITE.alpha(0.08))
            .button(label, act(what))
            .tip(desc),
        );
    }
    items.push(text(t!("Không đụng tới", "Exclude"), 14., 600).pad(0., 12., 0., 0.));
    items.push(
        row([
            field(
                cx,
                Key::of("sort-ignore"),
                &s.ignore_draft,
                t!("Ví dụ *.bak", "E.g. *.bak"),
                s.ignore_turn,
                |t| act(Do::IgnoreDraft(t)),
            ),
            small_button(t!("Thêm", "Add"), act(Do::AddIgnore)),
        ])
        .gap(6.),
    );
    for pattern in &s.config.ignore {
        items.push(
            row([
                ellipsis(pattern, 13., 500).grow().tip(pattern),
                icon_button(
                    "f-dismiss",
                    13.,
                    t!("Bỏ mẫu", "Remove"),
                    act(Do::RemoveIgnore(pattern.clone())),
                ),
            ])
            .gap(6.),
        );
    }
    items
}

fn editor(cx: &Cx, ed: &RuleEditor) -> Vec<N> {
    let s = &cx.app.sort;
    let key = |name: &str| Key::at(name, format!("{}-{:?}", ed.folder, ed.index));
    let mut out = vec![
        row([
            field(
                cx,
                key("sort-name"),
                &ed.name,
                t!("Tên luật", "Rule name"),
                ed.turn,
                |t| act(Do::EditorName(t)),
            ),
            small_button(t!("Thôi", "Cancel"), act(Do::CloseEditor)),
            small_button(t!("Lưu", "Save"), act(Do::EditorSave)),
        ])
        .gap(6.),
        row([
            option(cx, t!("Khớp tất cả", "Match all"), !ed.any, Do::EditorAny(false)),
            option(cx, t!("Khớp một", "Match any"), ed.any, Do::EditorAny(true)),
        ])
        .gap(6.),
    ];
    for (i, c) in ed.conds.iter().enumerate() {
        let remove = icon_button(
            "f-dismiss",
            13.,
            t!("Bỏ điều kiện", "Remove condition"),
            act(Do::EditorRemoveCond(i)),
        );
        if c.preserved.is_some() {
            out.push(
                row([
                    ellipsis(&c.value, 13., 500).grow().tip(&c.value),
                    small_button(t!("Mở file", "Open file"), act(Do::OpenConfigFile)),
                    remove,
                ])
                .gap(5.),
            );
            continue;
        }
        let selector = small_button(c.field.label(), act(Do::EditorCondField(i, c.field.next())))
            .tip(t!("Đổi loại điều kiện", "Change condition"));
        let op = small_button(
            c.op.label(),
            act(Do::EditorCondOp(i, c.op.next_for(c.field))),
        )
        .tip(t!("Đổi phép so sánh", "Change operator"));
        if c.field == CondField::Kind {
            let choices = FileKind::ALL.map(|k| {
                option(
                    cx,
                    k.label(),
                    c.kinds.contains(&k),
                    Do::EditorCondToggleKind(i, k),
                )
            });
            out.push(row([selector, op, space().grow(), remove]).gap(5.));
            for chunk in choices.chunks(4) {
                out.push(row(chunk.to_vec()).gap(4.));
            }
        } else {
            let hint = match c.field {
                CondField::Age => t!("Số ngày", "Days"),
                CondField::Size => "10 MB",
                CondField::From => t!("Tên miền", "Domain"),
                _ => t!("Từ, cụm từ", "Phrase"),
            };
            let value = if i == s.active_condition {
                field(
                    cx,
                    key(&format!("sort-condition-{i}")),
                    &c.value,
                    hint,
                    ed.turn,
                    |t| act(Do::TypeCondition(t)),
                )
            } else {
                option(
                    cx,
                    if c.value.is_empty() { hint } else { &c.value },
                    false,
                    Do::FocusCondition(i),
                )
            };
            out.push(row([selector, op, value, remove]).gap(5.));
        }
    }
    out.push(row([small_button(
        t!("Thêm điều kiện", "Add condition"),
        act(Do::EditorAddCond),
    )]));
    out.push(
        row([
            text(t!("Nơi đến", "Destination"), 13., 600),
            option(cx, t!("Thư mục", "Folder"), !ed.trash, Do::EditorDestTrash(false)),
            option(cx, t!("Thùng rác", "Recycle bin"), ed.trash, Do::EditorDestTrash(true)),
        ])
        .gap(6.),
    );
    if !ed.trash {
        out.push(
            row([
                field(
                    cx,
                    key("sort-dest"),
                    &ed.dest,
                    t!("Tên hoặc đường dẫn", "Name or path"),
                    ed.turn,
                    |t| act(Do::EditorDestText(t)),
                ),
                icon_button(
                    "f-folder-open",
                    15.,
                    t!("Chọn thư mục", "Pick folder"),
                    act(Do::PickDestFolder),
                ),
            ])
            .gap(6.),
        );
        let mut tokens = vec![
            small_button(t!("Năm", "Year"), act(Do::EditorInsertToken("{year}"))),
            small_button(t!("Tháng", "Month"), act(Do::EditorInsertToken("{month}"))),
        ];
        let prefix = ed.dest.to_lowercase();
        for d in s
            .subdirs
            .iter()
            .filter(|d| d.to_lowercase().starts_with(&prefix) && **d != ed.dest)
            .take(2)
        {
            tokens.push(option(cx, d, false, Do::EditorDestText(d.clone())).tip(d));
        }
        out.push(row(tokens).gap(5.));
    }
    let live = s.live_preview(cx.app.unix());
    if let Some(e) = ed.error.as_ref().or(live.error.as_ref()) {
        out.push(ellipsis(e, 13., 500).color(WARN).tip(e));
    } else {
        out.push(
            ellipsis(
                tf!("{} file trong {} khớp", "{} files match in {}",
                    live.matches.len(),
                    live.folder_name
                ),
                13.5,
                600,
            )
            .color(cx.theme().accent_light)
            .pad(0., 6., 0., 0.),
        );
        if live.shadowed > 0 {
            out.push(
                text(
                    tf!("{} file đã khớp luật phía trên", "{} matched earlier rules", live.shadowed),
                    12.,
                    500,
                )
                .color(MUTED),
            );
        }
        for m in live.matches.iter().take(20) {
            out.push(
                row([
                    real_file_icon(cx, None, &m.source, false, 16.),
                    ellipsis(&m.source, 12.5, 500).grow().tip(&m.source),
                    text("→", 13., 500).color(MUTED),
                    ellipsis(&m.to_display, 12.5, 500)
                        .w(Len::Fill(1.6))
                        .color(MUTED)
                        .tip(&m.to_display),
                ])
                .gap(7.)
                .h(Len::Px(23.))
                .key(Key::at("sort-match", &m.source), Motion::Jump),
            );
        }
        if live.matches.len() > 20 {
            out.push(
                text(
                    tf!("Và {} file khác", "And {} more", live.matches.len() - 20),
                    12.,
                    500,
                )
                .color(MUTED),
            );
        }
    }
    if let Some(index) = ed.index {
        out.push(
            row([small_button(
                t!("Xoá luật", "Delete rule"),
                act(Do::RemoveRule {
                    folder: ed.folder,
                    index,
                }),
            )])
            .pad(0., 2., 0., 0.),
        );
    }
    out
}

pub fn settings_page(cx: &Cx, _s: &Settings, body_h: f32) -> N {
    let s = &cx.app.sort;
    let (strip, h) = folder_strip(cx, 0.);
    let mut nodes = vec![
        row([
            strip,
            space().grow(),
            small_button(
                t!("Luật mới", "New rule"),
                act(Do::EditRule {
                    folder: s.selected,
                    index: None,
                }),
            ),
        ])
        .align(Align::Start),
    ];
    let mut room = body_h - h - 24.;
    if let Some(b) = s.config.broken.first() {
        let msg = tf!("Dòng {} · {}", "Row {} · {}", b.line, b.reason);
        nodes.push(
            row([
                ellipsis(&msg, 13., 500).color(WARN).grow().tip(&msg),
                small_button(t!("Mở file", "Open file"), act(Do::OpenConfigFile)),
            ])
            .gap(6.)
            .h(Len::Px(38.)),
        );
        room -= 38.;
    }
    if let Some(err) = &s.error {
        nodes.push(ellipsis(err, 13., 500).color(WARN).tip(err).h(Len::Px(28.)));
        room -= 28.;
    }
    if s.current_folder().is_some() {
        let ed = s.editor.as_ref();
        let right = col(ed.map_or_else(|| defaults(cx), |e| editor(cx, e)))
            .gap(if ed.is_some() { 7. } else { 8. })
            .grow()
            .h(Len::Px(room))
            .scroll()
            .key(
                Key::at(
                    "sort-options",
                    format!("{}-{:?}", s.selected, ed.map(|e| e.index)),
                ),
                Motion::Jump,
            );
        nodes.push(
            row([rules(cx, ed, room), right])
                .align(Align::Start)
                .gap(18.),
        );
    } else {
        nodes.push(text(t!("Bấm + để chọn thư mục, sau đó thêm luật sắp xếp.", "Choose a folder with +, then add a sorting rule."), 14., 500)
            .color(MUTED).pad(0., 18., 0., 0.));
    }
    col(nodes)
        .pad(26., 4., 26., 20.)
        .w(Len::Px(684.))
        .h(Len::Px(body_h))
}
