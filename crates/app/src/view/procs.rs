//! Giao diện trang Tiến trình trong thẻ Máy tính:
//! ô tìm, chọn cột xếp (CPU/RAM/GPU), 3 nhóm Ứng dụng / Chạy nền / Windows, gộp con,
//! khung chi tiết ngay dưới dòng đã bấm, và chế độ xem "File đang bị giữ".

use pilune_core::{t, tf};
use pilune_core::color::{BAD, BLACK, Color, MUTED, OK, TILE, TILE2, WARN, WHITE};
use pilune_core::data::Unix;
use pilune_core::fmt;
use pilune_core::msg::Action;
use pilune_core::procs::{
    Do, FileLockState, ProcEntry, ProcRow, ProcSort, shorten_home,
};
use pilune_ui::node::{
    Align, Gesture, Key, Kind, Len, Live, Motion, Node, TextStyle, col, icon, pic, row, space,
    stack, text,
};

use super::cards::{blank, note};
use super::{Cx, ellipsis};

const INNER_W: f32 = 350.0;
const HOVER: Color = WHITE.alpha(0.07);
const CHIP: Color = WHITE.alpha(0.11);

/// Gắn theo dõi con trỏ vào danh sách để giữ nguyên thứ tự khi người dùng đang trỏ vào.
fn track_list(n: Node<Action>) -> Node<Action> {
    n.on(Gesture::Enter, Action::Procs(Do::Hover(true)))
        .on(Gesture::Leave, Action::Procs(Do::Hover(false)))
}

fn decimal1(v: f32) -> String {
    if v < 0.05 {
        return "0%".into();
    }
    let s = format!("{v:.1}");
    let clean = s.strip_suffix(".0").map_or_else(|| s.replace('.', t!(",", ".")), str::to_string);
    format!("{clean}%")
}

fn metric_text(cpu: f32, ram: u64, gpu: f32, sort: ProcSort) -> String {
    match sort {
        ProcSort::Cpu => decimal1(cpu),
        ProcSort::Ram => fmt::bytes(ram),
        ProcSort::Gpu => decimal1(gpu),
    }
}

fn uptime_text(now_unix: Unix, started_unix: Unix) -> String {
    if started_unix <= 0 || now_unix <= 0 {
        return t!("Không rõ", "Unknown").into();
    }
    let secs = now_unix.saturating_sub(started_unix);
    if secs < 60 {
        return tf!("{secs} giây", "{secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        return tf!("{mins} phút", "{mins} min");
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if hours < 24 {
        return if rem_m == 0 {
            tf!("{hours} giờ", "{hours}h")
        } else {
            tf!("{hours} giờ {rem_m} phút", "{hours}h {rem_m}m")
        };
    }
    let days = hours / 24;
    let rem_h = hours % 24;
    if rem_h == 0 {
        tf!("{days} ngày", "{days}d")
    } else {
        tf!("{days} ngày {rem_h} giờ", "{days}d {rem_h}h")
    }
}

/// Phần nội dung của tab Tiến trình trong thẻ Máy tính (bề ngang khớp CPU/GPU/RAM: 350 px).
pub(super) fn body(cx: &Cx) -> Node<Action> {
    let p = &cx.app.procs;
    let mut kids = vec![search_bar(cx)];
    if p.dragging {
        kids.push(
            row([
                icon("f-document", 15.0).color(cx.theme().accent),
                text(t!("Thả file vào đây để xem app đang giữ", "Drop a file to see which app holds it"), 13.0, 600),
            ])
            .h(Len::Px(34.0))
            .gap(8.0)
            .pad(10.0, 0.0, 10.0, 0.0)
            .bg(cx.theme().accent.alpha(0.16))
            .radius(10.0),
        );
    }

    if !matches!(p.file_lock, FileLockState::Idle) {
        kids.push(file_lock_view(cx));
    } else {
        kids.push(sort_bar(cx));
        kids.push(process_list(cx));
    }

    col(kids).gap(10.0).pad(0.0, 12.0, 0.0, 0.0)
}

fn search_bar(cx: &Cx) -> Node<Action> {
    let p = &cx.app.procs;
    let field = Node::new(Kind::Input {
        hint: t!("Tìm tên hoặc dán đường dẫn file", "Find a name or paste a path").into(),
        style: TextStyle::new(13.5, 500),
        make: |s| Action::Procs(Do::Query(s)),
        live: Some(Live {
            value: p.query.clone(),
            turn: p.query_turn,
            typed: |s| Action::Procs(Do::Query(s)),
            nav: |_| None,
        }),
        secret: false,
    })
    .key(Key::of("procs-input"), Motion::Slide)
    .grow()
    .h(Len::Px(34.0))
    .align(Align::Center);

    let mut items = vec![icon("f-search", 15.0).color(MUTED), field];
    if !p.query.is_empty() || !matches!(p.file_lock, FileLockState::Idle) {
        items.push(
            row([icon("f-dismiss", 13.0).color(MUTED)])
                .size(28.0, 28.0)
                .center()
                .radius(8.0)
                .hover(HOVER)
                .button(t!("Xoá ô tìm", "Clear search"), Action::Procs(Do::ClearQuery)),
        );
    }
    let bar = row(items)
        .h(Len::Px(36.0))
        .gap(8.0)
        .pad(10.0, 0.0, 4.0, 0.0)
        .bg(if p.dragging { cx.theme().accent.alpha(0.18) } else { TILE2 })
        .radius(11.0)
        .grow();
    let expand_btn = row([icon("f-open", 15.0).color(WHITE)])
        .size(36.0, 36.0)
        .center()
        .bg(TILE2)
        .hover(WHITE.alpha(0.12))
        .radius(11.0)
        .button(t!("Mở rộng", "Extend"), Action::TaskMgr(pilune_core::taskmgr::Do::OpenFromCard))
        .tip(t!("Mở cửa sổ Trình quản lý tác vụ", "Open task manager"));
    row([bar, expand_btn]).gap(6.0)
}

fn sort_bar(cx: &Cx) -> Node<Action> {
    const TABS: [(ProcSort, &str); 3] = [
        (ProcSort::Cpu, "CPU"),
        (ProcSort::Ram, "RAM"),
        (ProcSort::Gpu, "GPU"),
    ];
    let current = cx.app.procs.sort;
    let picked = TABS.iter().position(|(s, _)| *s == current).unwrap_or(0);
    let btn_w = (INNER_W - 4.0 - 4.0) / 3.0;
    let mark = blank(Len::Px(btn_w), 28.0)
        .bg(WHITE.alpha(0.18))
        .radius(8.0)
        .key(Key::of("procs-sort"), Motion::Stretch);
    let buttons: Vec<Node<Action>> = TABS
        .iter()
        .enumerate()
        .map(|(i, &(sort, label))| {
            row([text(label, 13.0, 600).color(if i == picked { WHITE } else { MUTED })])
                .center()
                .size(btn_w, 28.0)
                .radius(8.0)
                .button(label, Action::Procs(Do::Sort(sort)))
        })
        .collect();

    stack([
        row([mark]).pad(2.0 + picked as f32 * (btn_w + 2.0), 2.0, 0.0, 0.0),
        row(buttons).gap(2.0).pad(2.0, 2.0, 2.0, 2.0),
    ])
    .size(INNER_W, 32.0)
    .bg(BLACK.alpha(0.28))
    .radius(10.0)
}

fn list_max_h(cx: &Cx) -> f32 {
    // Chừa phần đầu đề, 4 ô tab, ô tìm và thanh xếp cột để cả thẻ nằm gọn trên màn hình và chỉ danh sách cuộn.
    (cx.screen_h() - 52.0 - 14.0 - 28.0 - 220.0).clamp(180.0, 440.0)
}

fn process_list(cx: &Cx) -> Node<Action> {
    let p = &cx.app.procs;
    let mut rows_ui: Vec<Node<Action>> = Vec::new();
    if !p.loaded {
        rows_ui.push(note(t!("Đang đọc danh sách tiến trình…", "Loading processes…")).pad(4.0, 12.0, 0.0, 12.0));
    } else {
        let groups = p.visible_groups();
        let any = groups.iter().any(|(_, list)| !list.is_empty());
        if !any {
            rows_ui.push(note(t!("Không có tiến trình phù hợp", "No matching processes")).pad(4.0, 12.0, 0.0, 12.0));
        } else {
            let mut first_group = true;
            for (group, list) in groups {
                if list.is_empty() {
                    continue;
                }
                let top_pad = if first_group { 2.0 } else { 10.0 };
                first_group = false;
                rows_ui.push(
                    row([
                        text(group.label(), 13.0, 600).color(MUTED),
                        text(format!("({})", list.len()), 12.5, 500).color(MUTED),
                    ])
                    .gap(5.0)
                    .pad(2.0, top_pad, 2.0, 4.0),
                );
                for proc_row in list {
                    push_proc_row(cx, proc_row, &mut rows_ui);
                }
            }
        }
    }

    let list = col(rows_ui)
        .gap(2.0)
        .max_h(list_max_h(cx))
        .key(Key::of("procs-list"), Motion::Slide)
        .scroll();
    track_list(list)
}

fn push_proc_row(cx: &Cx, r: &ProcRow, out: &mut Vec<Node<Action>>) {
    let p = &cx.app.procs;
    let key = r.key();
    let expanded = p.expanded.contains(&key);
    let selected = p.selected == Some(key);
    let has_kids = !r.children.is_empty();

    let img = match &r.root.icon {
        Some(pic_data) => pic(pic_data, 18.0, 18.0),
        None => blank(Len::Px(18.0), 18.0),
    };
    let mut left_parts = vec![img, ellipsis(&r.root.name, 13.5, 500).grow()];
    if r.any_eco {
        left_parts.push(icon("f-leaf-two", 13.0).color(OK));
    }

    let left_btn = track_list(
        row(left_parts)
            .h(Len::Px(34.0))
            .gap(8.0)
            .pad(6.0, 0.0, 4.0, 0.0)
            .radius(10.0)
            .hover(HOVER)
            .button(&r.root.name, Action::Procs(Do::Select(Some(key))))
            .grow(),
    );

    let mut line_items = vec![left_btn];
    if has_kids {
        let chev = if expanded { "f-chevron-down" } else { "f-chevron-right" };
        line_items.push(
            track_list(
                row([
                    text(r.count().to_string(), 12.0, 600).color(MUTED),
                    icon(chev, 11.5).color(MUTED),
                ])
                .h(Len::Px(28.0))
                .gap(3.0)
                .pad(7.0, 0.0, 6.0, 0.0)
                .center()
                .bg(WHITE.alpha(0.08))
                .hover(WHITE.alpha(0.15))
                .radius(8.0)
                .button(t!("Mở tiến trình con", "Show child processes"), Action::Procs(Do::ToggleExpand(key))),
            ),
        );
    }

    let metric = metric_text(r.total_cpu, r.total_ram, r.total_gpu, p.sort);
    let metric_btn = track_list(
        row([text(&metric, 13.0, 600).w(Len::Fill(1.0)).justify(Align::End)])
            .size(64.0, 34.0)
            .pad(0.0, 0.0, 6.0, 0.0)
            .radius(10.0)
            .hover(HOVER)
            .button(format!("{} {metric}", r.root.name), Action::Procs(Do::Select(Some(key)))),
    );
    line_items.push(metric_btn);

    out.push(
        row(line_items)
            .h(Len::Px(34.0))
            .gap(2.0)
            .radius(10.0)
            .bg(if selected { WHITE.alpha(0.11) } else { WHITE.alpha(0.0) })
            .key(Key::at("proc-row", format!("{}-{}", key.pid, key.start)), Motion::Slide),
    );

    if selected {
        out.push(detail_box(cx, &r.root, r.count(), r.total_ram, r.total_threads));
    }

    if expanded {
        for child in &r.children {
            push_child_row(cx, child, out);
        }
    }
}

fn push_child_row(cx: &Cx, child: &ProcEntry, out: &mut Vec<Node<Action>>) {
    let p = &cx.app.procs;
    let key = child.key;
    let selected = p.selected == Some(key);
    let img = match &child.icon {
        Some(pic_data) => pic(pic_data, 16.0, 16.0),
        None => blank(Len::Px(16.0), 16.0),
    };
    let mut parts = vec![
        img,
        ellipsis(&child.name, 13.0, 500).color(WHITE.alpha(0.88)).grow(),
        text(format!("PID {}", key.pid), 12.0, 500).color(MUTED),
    ];
    if child.eco {
        parts.push(icon("f-leaf-two", 12.5).color(OK));
    }
    parts.push(
        text(metric_text(child.cpu, child.ram, child.gpu, p.sort), 13.0, 500)
            .color(MUTED)
            .w(Len::Px(60.0))
            .justify(Align::End),
    );

    out.push(
        track_list(
            row(parts)
                .h(Len::Px(30.0))
                .gap(6.0)
                .pad(26.0, 0.0, 6.0, 0.0)
                .radius(9.0)
                .bg(if selected { WHITE.alpha(0.10) } else { WHITE.alpha(0.0) })
                .hover(HOVER)
                .button(format!("{} PID {}", child.name, key.pid), Action::Procs(Do::Select(Some(key))))
                .key(Key::at("proc-child", format!("{}-{}", key.pid, key.start)), Motion::Slide),
        ),
    );

    if selected {
        out.push(detail_box(cx, child, 1, child.ram, child.threads));
    }
}

fn detail_box(cx: &Cx, entry: &ProcEntry, group_count: usize, ram: u64, threads: u32) -> Node<Action> {
    let p = &cx.app.procs;
    let key = entry.key;
    let uptime = uptime_text(cx.app.unix(), entry.started_unix);
    let short_path = if entry.path.is_empty() {
        t!("Không đọc được đường dẫn", "Path unavailable").to_string()
    } else {
        shorten_home(&entry.path, Some(&cx.app.home_dir))
    };

    let kv = |k: &str, v: String| {
        row([text(k, 13.0, 500).color(MUTED), space(), text(v, 13.0, 600)]).gap(6.0)
    };
    let ram_label = if group_count > 1 {
        tf!("{} ({group_count} tiến trình)", "{} ({group_count} processes)", fmt::bytes(ram))
    } else {
        fmt::bytes(ram)
    };

    let mut actions: Vec<Node<Action>> = Vec::new();
    if entry.can_kill {
        let confirming = p.is_confirming(key);
        let label = if confirming { t!("Bấm lần nữa", "Press again") } else { t!("Kết thúc", "End") };
        let (bg, fg) = if confirming { (BAD, WHITE) } else { (BAD.alpha(0.16), BAD) };
        actions.push(
            track_list(
                row([text(label, 13.0, 600).color(fg)])
                    .h(Len::Px(30.0))
                    .pad(10.0, 0.0, 10.0, 0.0)
                    .center()
                    .bg(bg)
                    .hover(BAD.alpha(0.28))
                    .radius(9.0)
                    .button(label, Action::Procs(Do::Kill(key))),
            ),
        );
    }

    if key.pid > 4 && !entry.critical {
        let eco_on = entry.eco;
        let (bg, fg) = if eco_on { (OK.alpha(0.18), OK) } else { (CHIP, WHITE) };
        actions.push(
            track_list(
                row([
                    icon("f-leaf-two", 13.0).color(if eco_on { OK } else { MUTED }),
                    text(t!("Tiết kiệm", "Saver"), 13.0, 600).color(fg),
                ])
                .h(Len::Px(30.0))
                .gap(5.0)
                .pad(9.0, 0.0, 9.0, 0.0)
                .center()
                .bg(bg)
                .hover(WHITE.alpha(0.16))
                .radius(9.0)
                .button(t!("Tiết kiệm", "Saver"), Action::Procs(Do::Eco(key, !eco_on))),
            ),
        );
    }

    if !entry.path.is_empty() {
        actions.push(
            track_list(
                row([
                    icon("f-folder-open", 13.0).color(MUTED),
                    text(t!("Mở vị trí file", "Open file location"), 13.0, 600),
                ])
                .h(Len::Px(30.0))
                .gap(5.0)
                .pad(9.0, 0.0, 9.0, 0.0)
                .center()
                .bg(CHIP)
                .hover(WHITE.alpha(0.16))
                .radius(9.0)
                .button(t!("Mở vị trí file", "Open file location"), Action::Procs(Do::Reveal(entry.path.clone()))),
            ),
        );
    }

    let path_node = Node::new(Kind::Text(
        short_path,
        TextStyle { lines: 2, ..TextStyle::new(13.0, 500) },
    ))
    .color(MUTED);

    let mut kids = vec![
        kv("PID", key.pid.to_string()),
        kv(t!("Thời gian chạy", "Uptime"), uptime),
        kv("RAM", ram_label),
        kv(t!("Số luồng", "Threads"), threads.to_string()),
        path_node.pad(0.0, 2.0, 0.0, 2.0),
    ];
    if !actions.is_empty() {
        kids.push(row(actions).gap(6.0).pad(0.0, 4.0, 0.0, 0.0));
    }

    track_list(
        col(kids)
            .gap(4.0)
            .pad(11.0, 10.0, 11.0, 10.0)
            .bg(TILE)
            .radius(12.0)
            .key(Key::at("proc-detail", format!("{}-{}", key.pid, key.start)), Motion::Slide),
    )
}

fn file_lock_view(cx: &Cx) -> Node<Action> {
    let p = &cx.app.procs;
    let path = match &p.file_lock {
        FileLockState::Loading(path)
        | FileLockState::Done { path, .. }
        | FileLockState::NotFound(path)
        | FileLockState::TimedOut(path)
        | FileLockState::Error { path, .. } => path.as_str(),
        FileLockState::Idle => "",
    };
    let short = shorten_home(path, Some(&cx.app.home_dir));
    let header = row([
        icon("f-lock-closed", 15.0).color(cx.theme().accent),
        col([
            text(t!("File đang bị giữ", "Locked file"), 13.5, 600),
            ellipsis(short, 13.0, 500).color(MUTED),
        ])
        .gap(2.0)
        .grow(),
        row([icon("f-dismiss", 13.0).color(MUTED)])
            .size(28.0, 28.0)
            .center()
            .radius(8.0)
            .hover(HOVER)
            .button(t!("Đóng", "Close"), Action::Procs(Do::CloseLock)),
    ])
    .gap(8.0)
    .pad(10.0, 8.0, 6.0, 8.0)
    .bg(TILE)
    .radius(12.0);

    let mut body_items = vec![header];
    match &p.file_lock {
        FileLockState::Idle => {}
        FileLockState::Loading(_) => {
            body_items.push(note(t!("Đang kiểm tra app nào đang giữ file…", "Checking which app holds this file…")).pad(4.0, 6.0, 0.0, 6.0));
        }
        FileLockState::NotFound(_) => {
            body_items.push(note(t!("Không tìm thấy file tại đường dẫn này", "File not found at this path")).pad(4.0, 6.0, 0.0, 6.0));
        }
        FileLockState::TimedOut(_) => {
            body_items.push(
                text(t!("Quá thời gian kiểm tra đường dẫn mạng", "Network path check timed out"), 13.0, 500)
                    .color(WARN)
                    .pad(4.0, 6.0, 0.0, 6.0),
            );
        }
        FileLockState::Error { message, .. } => {
            body_items.push(text(message, 13.0, 500).color(WARN).pad(4.0, 6.0, 0.0, 6.0));
        }
        FileLockState::Done { lockers, .. } => {
            if lockers.is_empty() {
                body_items.push(note(t!("Không có app nào đang giữ file này", "No app holds this file")).pad(4.0, 6.0, 0.0, 6.0));
            } else {
                let mut rows_ui = Vec::new();
                for entry in lockers {
                    let key = entry.key;
                    let selected = p.selected == Some(key);
                    let img = match &entry.icon {
                        Some(pic_data) => pic(pic_data, 18.0, 18.0),
                        None => blank(Len::Px(18.0), 18.0),
                    };
                    let mut parts = vec![img, ellipsis(&entry.name, 13.5, 500).grow()];
                    if entry.eco {
                        parts.push(icon("f-leaf-two", 13.0).color(OK));
                    }
                    parts.push(text(format!("PID {}", key.pid), 13.0, 500).color(MUTED));

                    rows_ui.push(
                        row(parts)
                            .h(Len::Px(34.0))
                            .gap(7.0)
                            .pad(6.0, 0.0, 6.0, 0.0)
                            .radius(10.0)
                            .bg(if selected { WHITE.alpha(0.11) } else { WHITE.alpha(0.0) })
                            .hover(HOVER)
                            .button(&entry.name, Action::Procs(Do::Select(Some(key))))
                            .key(Key::at("lock-row", format!("{}-{}", key.pid, key.start)), Motion::Slide),
                    );
                    if selected {
                        rows_ui.push(detail_box(cx, entry, 1, entry.ram, entry.threads));
                    }
                }
                body_items.push(
                    col(rows_ui)
                        .gap(2.0)
                        .max_h(list_max_h(cx))
                        .key(Key::of("procs-lock-list"), Motion::Slide)
                        .scroll(),
                );
            }
        }
    }

    col(body_items).gap(8.0)
}
