//! Lưu trữ nhị phân gọn và truy vấn lịch sử CPU, RAM, ổ đĩa, GPU trong tối đa 30 ngày.
//!
//! Chỉ lưu tên ngắn của app (bảng tên dùng chung) và số liệu; tuyệt đối không lưu tiêu đề cửa sổ,
//! đường dẫn hay dòng lệnh. Mẫu cũ hơn 24 giờ tự gộp thành từng khung 10 phút để 30 ngày gọn dưới 6 MB.

use std::collections::HashMap;

use crate::data::Unix;

pub const MAGIC: [u8; 4] = *b"PLNH";
pub const VERSION: u16 = 1;
pub const MAX_TOP_APPS: usize = 5;
pub const COMPACT_AFTER_SECS: i64 = 24 * 3_600;
pub const RETAIN_SECS: i64 = 30 * 86_400;
pub const BUCKET_SECS: i64 = 600;
pub const GAP_MARKER_SECS: i64 = 180;
pub const MAX_BACKWARD_TRIM_SECS: i64 = 24 * 3_600;
pub const MAX_FILE_BYTES: usize = 6 * 1024 * 1024;
const HEADER_LEN: usize = 12;
const MAX_NAME_CHARS: usize = 64;
const MAX_RECORDS_DECODE: usize = 100_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HistoryRange {
    #[default]
    Hour1,
    Hour24,
    Days7,
    Days30,
}

impl HistoryRange {
    pub const ALL: [HistoryRange; 4] = [
        HistoryRange::Hour1,
        HistoryRange::Hour24,
        HistoryRange::Days7,
        HistoryRange::Days30,
    ];

    pub fn label(self) -> &'static str {
        match self {
            HistoryRange::Hour1 => crate::t!("1 giờ", "1 hr"),
            HistoryRange::Hour24 => crate::t!("24 giờ", "24 hr"),
            HistoryRange::Days7 => crate::t!("7 ngày", "7 days"),
            HistoryRange::Days30 => crate::t!("30 ngày", "30 days"),
        }
    }

    pub fn secs(self) -> i64 {
        match self {
            HistoryRange::Hour1 => 3_600,
            HistoryRange::Hour24 => 24 * 3_600,
            HistoryRange::Days7 => 7 * 86_400,
            HistoryRange::Days30 => 30 * 86_400,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HistoryMetric {
    #[default]
    Cpu,
    Ram,
    Disk,
    Gpu,
}

impl HistoryMetric {
    pub const ALL: [HistoryMetric; 4] = [
        HistoryMetric::Cpu,
        HistoryMetric::Ram,
        HistoryMetric::Disk,
        HistoryMetric::Gpu,
    ];

    pub fn label(self) -> &'static str {
        match self {
            HistoryMetric::Cpu => "CPU",
            HistoryMetric::Ram => "RAM",
            HistoryMetric::Disk => crate::t!("Ổ đĩa", "Disk"),
            HistoryMetric::Gpu => "GPU",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SampleKind {
    #[default]
    Normal = 0,
    Sleep = 1,
    Shutdown = 2,
}

impl SampleKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Normal),
            1 => Some(Self::Sleep),
            2 => Some(Self::Shutdown),
            _ => None,
        }
    }
}

/// Một dòng app đứng đầu đã tham chiếu chỉ số vào bảng tên dùng chung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopAppRef {
    pub name_id: u16,
    /// CPU/GPU: phần mười phần trăm (`0..=1000`); RAM: KiB; Ổ đĩa: KB/s.
    pub value: u32,
}

/// Một dòng app đứng đầu đã giải tên để hiển thị hoặc nạp vào kho.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopApp {
    pub name: String,
    pub value: u32,
}

/// Mẫu đầu vào mỗi phút (chưa nén tên vào bảng dùng chung).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawHistorySample {
    pub ts: Unix,
    pub cpu_x10: u16,
    pub ram_pct_x10: u16,
    pub ram_used_mb: u32,
    pub ram_total_mb: u32,
    pub disk_kbs: u32,
    pub disk_busy_x10: u16,
    pub gpu_x10: Option<u16>,
    pub top_cpu: Vec<TopApp>,
    pub top_ram: Vec<TopApp>,
    pub top_disk: Vec<TopApp>,
    pub top_gpu: Vec<TopApp>,
}

/// Một bản ghi trong kho lịch sử.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRecord {
    pub ts: Unix,
    pub kind: SampleKind,
    /// Độ dài khoảng đại diện tính bằng phút (`1`, `10`, hoặc thời lượng ngủ/tắt).
    pub span_mins: u16,
    pub cpu_x10: u16,
    pub ram_pct_x10: u16,
    pub ram_used_mb: u32,
    pub ram_total_mb: u32,
    pub disk_kbs: u32,
    pub disk_busy_x10: u16,
    pub gpu_x10: Option<u16>,
    pub top_cpu: Vec<TopAppRef>,
    pub top_ram: Vec<TopAppRef>,
    pub top_disk: Vec<TopAppRef>,
    pub top_gpu: Vec<TopAppRef>,
}

impl HistoryRecord {
    pub fn value_for(&self, metric: HistoryMetric) -> f32 {
        match metric {
            HistoryMetric::Cpu => f32::from(self.cpu_x10) / 10.0,
            HistoryMetric::Ram => f32::from(self.ram_pct_x10) / 10.0,
            HistoryMetric::Disk => self.disk_kbs as f32,
            HistoryMetric::Gpu => self.gpu_x10.map_or(0.0, |v| f32::from(v) / 10.0),
        }
    }

    pub fn top_for(&self, metric: HistoryMetric) -> &[TopAppRef] {
        match metric {
            HistoryMetric::Cpu => &self.top_cpu,
            HistoryMetric::Ram => &self.top_ram,
            HistoryMetric::Disk => &self.top_disk,
            HistoryMetric::Gpu => &self.top_gpu,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryLoad {
    Loaded(HistoryStore),
    Reset,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryStore {
    pub names: Vec<String>,
    pub records: Vec<HistoryRecord>,
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Lọc bỏ đường dẫn, tham số dòng lệnh và ký tự điều khiển để bảo đảm chỉ lưu tên ngắn của app.
pub fn sanitize_app_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return crate::t!("Không rõ", "Unknown").into();
    }
    // Nếu chuỗi mang dấu phân cách đường dẫn, chỉ giữ tên file cuối và cắt bỏ tham số dòng lệnh sau đó.
    let base = if trimmed.contains(['\\', '/']) {
        let tail = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
        tail.split_whitespace().next().unwrap_or(tail)
    } else if let Some((before, _)) = trimmed.split_once(" --") {
        before.trim()
    } else {
        trimmed
    };
    let clean: String = base
        .trim_matches('"')
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() { crate::t!("Không rõ", "Unknown").into() } else { clean.to_string() }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Option<i64> {
        let b = self.take(8)?;
        Some(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn is_eof(&self) -> bool {
        self.pos == self.buf.len()
    }
}

fn write_top(out: &mut Vec<u8>, list: &[TopAppRef]) {
    let n = list.len().min(MAX_TOP_APPS);
    out.push(n as u8);
    for item in &list[..n] {
        out.extend_from_slice(&item.name_id.to_le_bytes());
        out.extend_from_slice(&item.value.to_le_bytes());
    }
}

fn read_top(r: &mut Reader<'_>, name_len: usize) -> Option<Vec<TopAppRef>> {
    let n = usize::from(r.u8()?);
    if n > MAX_TOP_APPS {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name_id = r.u16()?;
        let value = r.u32()?;
        if usize::from(name_id) >= name_len {
            return None;
        }
        out.push(TopAppRef { name_id, value });
    }
    Some(out)
}

fn merge_top(lists: impl Iterator<Item = impl AsRef<[TopAppRef]>>, sample_count: u64) -> Vec<TopAppRef> {
    let denom = sample_count.max(1);
    let mut sums: HashMap<u16, u64> = HashMap::new();
    for list in lists {
        for entry in list.as_ref() {
            *sums.entry(entry.name_id).or_default() += u64::from(entry.value);
        }
    }
    let mut merged: Vec<TopAppRef> = sums
        .into_iter()
        .map(|(name_id, total)| TopAppRef {
            name_id,
            value: ((total + denom / 2) / denom).min(u64::from(u32::MAX)) as u32,
        })
        .filter(|e| e.value > 0)
        .collect();
    merged.sort_by(|a, b| b.value.cmp(&a.value).then_with(|| a.name_id.cmp(&b.name_id)));
    merged.truncate(MAX_TOP_APPS);
    merged
}

fn merge_bucket(bucket_ts: Unix, group: &[HistoryRecord]) -> HistoryRecord {
    let n = group.len().max(1) as u64;
    let avg_u16 = |sum: u64| ((sum + n / 2) / n).min(1_000) as u16;
    let avg_u32 = |sum: u64| ((sum + n / 2) / n).min(u64::from(u32::MAX)) as u32;

    let cpu_sum: u64 = group.iter().map(|r| u64::from(r.cpu_x10)).sum();
    let ram_pct_sum: u64 = group.iter().map(|r| u64::from(r.ram_pct_x10)).sum();
    let ram_used_sum: u64 = group.iter().map(|r| u64::from(r.ram_used_mb)).sum();
    let ram_total_sum: u64 = group.iter().map(|r| u64::from(r.ram_total_mb)).sum();
    let disk_kbs_sum: u64 = group.iter().map(|r| u64::from(r.disk_kbs)).sum();
    let disk_busy_sum: u64 = group.iter().map(|r| u64::from(r.disk_busy_x10)).sum();

    let (gpu_sum, gpu_n) = group.iter().fold((0u64, 0u64), |(s, c), r| match r.gpu_x10 {
        Some(v) => (s + u64::from(v), c + 1),
        None => (s, c),
    });
    let gpu_x10 = (gpu_n > 0).then(|| ((gpu_sum + gpu_n / 2) / gpu_n).min(1_000) as u16);

    HistoryRecord {
        ts: bucket_ts,
        kind: SampleKind::Normal,
        span_mins: 10,
        cpu_x10: avg_u16(cpu_sum),
        ram_pct_x10: avg_u16(ram_pct_sum),
        ram_used_mb: avg_u32(ram_used_sum),
        ram_total_mb: avg_u32(ram_total_sum),
        disk_kbs: avg_u32(disk_kbs_sum),
        disk_busy_x10: avg_u16(disk_busy_sum),
        gpu_x10,
        top_cpu: merge_top(group.iter().map(|r| r.top_cpu.as_slice()), n),
        top_ram: merge_top(group.iter().map(|r| r.top_ram.as_slice()), n),
        top_disk: merge_top(group.iter().map(|r| r.top_disk.as_slice()), n),
        top_gpu: merge_top(group.iter().map(|r| r.top_gpu.as_slice()), n),
    }
}

impl HistoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn name_of(&self, id: u16) -> &str {
        self.names.get(usize::from(id)).map_or("", String::as_str)
    }

    pub fn clear(&mut self) {
        self.names.clear();
        self.records.clear();
    }

    fn intern(&mut self, raw: &str) -> u16 {
        let name = sanitize_app_name(raw);
        if let Some(pos) = self.names.iter().position(|n| n == &name) {
            return pos as u16;
        }
        if self.names.len() >= usize::from(u16::MAX) {
            return 0;
        }
        let id = self.names.len() as u16;
        self.names.push(name);
        id
    }

    fn intern_top(&mut self, list: Vec<TopApp>) -> Vec<TopAppRef> {
        let mut out = Vec::with_capacity(list.len().min(MAX_TOP_APPS));
        for item in list.into_iter().take(MAX_TOP_APPS) {
            let name_id = self.intern(&item.name);
            out.push(TopAppRef { name_id, value: item.value });
        }
        out
    }

    /// Đưa thêm một mẫu phút mới. `boot_unix` dùng để phân biệt khoảng trống do tắt máy hay ngủ máy.
    pub fn push_sample(&mut self, sample: RawHistorySample, boot_unix: Option<Unix>) {
        if sample.ts <= 0 {
            return;
        }
        if let Some(last) = self.records.last() {
            let last_ts = last.ts;
            if sample.ts < last_ts {
                let back = last_ts - sample.ts;
                // Nhảy lùi lớn (> 24h, lỗi đồng hồ hệ thống): giữ lịch sử cũ, bỏ mẫu lệch.
                if back > MAX_BACKWARD_TRIM_SECS {
                    return;
                }
                // Nhảy lùi nhỏ/vừa (NTP hoặc chỉnh tay): bỏ phần tương lai để trục thời gian luôn tăng đều.
                self.records.retain(|r| r.ts < sample.ts);
            } else if sample.ts == last_ts {
                if last.kind == SampleKind::Normal {
                    self.records.pop();
                } else {
                    return;
                }
            } else {
                let gap = sample.ts - last_ts;
                if last.kind == SampleKind::Normal && gap >= GAP_MARKER_SECS {
                    let span = ((gap + 30) / 60).clamp(1, i64::from(u16::MAX)) as u16;
                    let kind = if boot_unix.is_some_and(|b| b > last_ts && b <= sample.ts) {
                        SampleKind::Shutdown
                    } else {
                        SampleKind::Sleep
                    };
                    self.records.push(HistoryRecord {
                        ts: last_ts + 1,
                        kind,
                        span_mins: span,
                        cpu_x10: 0,
                        ram_pct_x10: 0,
                        ram_used_mb: 0,
                        ram_total_mb: 0,
                        disk_kbs: 0,
                        disk_busy_x10: 0,
                        gpu_x10: None,
                        top_cpu: Vec::new(),
                        top_ram: Vec::new(),
                        top_disk: Vec::new(),
                        top_gpu: Vec::new(),
                    });
                } else if last.kind != SampleKind::Normal && last.span_mins == 0 {
                    let span = ((gap + 30) / 60).clamp(1, i64::from(u16::MAX)) as u16;
                    if let Some(m) = self.records.last_mut() {
                        m.span_mins = span;
                    }
                }
            }
        }

        let top_cpu = self.intern_top(sample.top_cpu);
        let top_ram = self.intern_top(sample.top_ram);
        let top_disk = self.intern_top(sample.top_disk);
        let top_gpu = self.intern_top(sample.top_gpu);
        self.records.push(HistoryRecord {
            ts: sample.ts,
            kind: SampleKind::Normal,
            span_mins: 1,
            cpu_x10: sample.cpu_x10.min(1_000),
            ram_pct_x10: sample.ram_pct_x10.min(1_000),
            ram_used_mb: sample.ram_used_mb,
            ram_total_mb: sample.ram_total_mb,
            disk_kbs: sample.disk_kbs,
            disk_busy_x10: sample.disk_busy_x10.min(1_000),
            gpu_x10: sample.gpu_x10.map(|v| v.min(1_000)),
            top_cpu,
            top_ram,
            top_disk,
            top_gpu,
        });
    }

    /// Đánh dấu trực tiếp máy vừa ngủ hoặc tắt (ví dụ từ `PBT_APMSUSPEND`).
    pub fn mark_event(&mut self, ts: Unix, kind: SampleKind) {
        if kind == SampleKind::Normal || ts <= 0 {
            return;
        }
        if let Some(last) = self.records.last() {
            if last.kind == kind && (ts - last.ts).abs() <= 120 {
                return;
            }
            if ts <= last.ts {
                return;
            }
        }
        self.records.push(HistoryRecord {
            ts,
            kind,
            span_mins: 0,
            cpu_x10: 0,
            ram_pct_x10: 0,
            ram_used_mb: 0,
            ram_total_mb: 0,
            disk_kbs: 0,
            disk_busy_x10: 0,
            gpu_x10: None,
            top_cpu: Vec::new(),
            top_ram: Vec::new(),
            top_disk: Vec::new(),
            top_gpu: Vec::new(),
        });
    }

    /// Gộp các mẫu thường cũ hơn 24 giờ thành từng khung 10 phút và cắt bỏ dữ liệu quá 30 ngày.
    pub fn compact_and_prune(&mut self, now_unix: Unix) {
        if self.records.is_empty() || now_unix <= 0 {
            return;
        }
        let retain_cut = now_unix.saturating_sub(RETAIN_SECS);
        let compact_cut = now_unix.saturating_sub(COMPACT_AFTER_SECS);

        let old = std::mem::take(&mut self.records);
        let mut out = Vec::with_capacity(old.len());
        let mut cur_bucket: Option<Unix> = None;
        let mut group: Vec<HistoryRecord> = Vec::new();

        let flush = |cur: &mut Option<Unix>, grp: &mut Vec<HistoryRecord>, dst: &mut Vec<HistoryRecord>| {
            if let Some(bts) = cur.take()
                && !grp.is_empty()
            {
                dst.push(merge_bucket(bts, grp));
                grp.clear();
            }
        };

        for rec in old {
            if rec.ts < retain_cut {
                continue;
            }
            let eligible = rec.kind == SampleKind::Normal && rec.span_mins < 10 && rec.ts < compact_cut;
            if !eligible {
                flush(&mut cur_bucket, &mut group, &mut out);
                out.push(rec);
                continue;
            }
            let bts = rec.ts.div_euclid(BUCKET_SECS) * BUCKET_SECS;
            if cur_bucket != Some(bts) {
                flush(&mut cur_bucket, &mut group, &mut out);
                cur_bucket = Some(bts);
            }
            group.push(rec);
        }
        flush(&mut cur_bucket, &mut group, &mut out);
        self.records = out;
    }

    /// Dọn tên app không còn được bất kỳ bản ghi nào tham chiếu trước khi ghi xuống đĩa.
    fn gc_names(&mut self) {
        let mut remap: HashMap<u16, u16> = HashMap::new();
        let mut next_names: Vec<String> = Vec::new();
        let old_names = &self.names;

        let mut map_list = |list: &mut [TopAppRef]| {
            for entry in list {
                let new_id = *remap.entry(entry.name_id).or_insert_with(|| {
                    let s = old_names
                        .get(usize::from(entry.name_id))
                        .cloned()
                        .unwrap_or_else(|| crate::t!("Không rõ", "Unknown").into());
                    let id = next_names.len() as u16;
                    next_names.push(s);
                    id
                });
                entry.name_id = new_id;
            }
        };

        for rec in &mut self.records {
            map_list(&mut rec.top_cpu);
            map_list(&mut rec.top_ram);
            map_list(&mut rec.top_disk);
            map_list(&mut rec.top_gpu);
        }
        self.names = next_names;
    }

    /// Giải mã từ bộ đệm nhị phân; hỏng định dạng hoặc sai checksum trả về [`HistoryLoad::Reset`].
    pub fn decode(bytes: &[u8]) -> HistoryLoad {
        if bytes.len() < HEADER_LEN || bytes.len() > MAX_FILE_BYTES * 2 {
            return HistoryLoad::Reset;
        }
        if bytes[0..4] != MAGIC {
            return HistoryLoad::Reset;
        }
        let ver = u16::from_le_bytes([bytes[4], bytes[5]]);
        if ver != VERSION {
            return HistoryLoad::Reset;
        }
        let expected_crc = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let payload = &bytes[HEADER_LEN..];
        if crc32(payload) != expected_crc {
            return HistoryLoad::Reset;
        }

        let mut r = Reader::new(payload);
        let Some(name_count) = r.u32().map(|n| n as usize) else {
            return HistoryLoad::Reset;
        };
        if name_count > usize::from(u16::MAX) {
            return HistoryLoad::Reset;
        }
        let mut names = Vec::with_capacity(name_count);
        for _ in 0..name_count {
            let Some(len) = r.u16().map(usize::from) else {
                return HistoryLoad::Reset;
            };
            if len > 512 {
                return HistoryLoad::Reset;
            }
            let Some(raw) = r.take(len) else {
                return HistoryLoad::Reset;
            };
            let Ok(s) = std::str::from_utf8(raw) else {
                return HistoryLoad::Reset;
            };
            names.push(sanitize_app_name(s));
        }

        let Some(rec_count) = r.u32().map(|n| n as usize) else {
            return HistoryLoad::Reset;
        };
        if rec_count > MAX_RECORDS_DECODE {
            return HistoryLoad::Reset;
        }
        let mut records = Vec::with_capacity(rec_count);
        let mut prev_ts: Option<Unix> = None;
        for _ in 0..rec_count {
            let (
                Some(ts),
                Some(kind_raw),
                Some(span_mins),
                Some(cpu_x10),
                Some(ram_pct_x10),
                Some(ram_used_mb),
                Some(ram_total_mb),
                Some(disk_kbs),
                Some(disk_busy_x10),
                Some(gpu_raw),
            ) = (
                r.i64(),
                r.u8(),
                r.u16(),
                r.u16(),
                r.u16(),
                r.u32(),
                r.u32(),
                r.u32(),
                r.u16(),
                r.u16(),
            )
            else {
                return HistoryLoad::Reset;
            };
            let Some(kind) = SampleKind::from_u8(kind_raw) else {
                return HistoryLoad::Reset;
            };
            if ts <= 0 || prev_ts.is_some_and(|p| ts < p) {
                return HistoryLoad::Reset;
            }
            prev_ts = Some(ts);
            let (Some(top_cpu), Some(top_ram), Some(top_disk), Some(top_gpu)) = (
                read_top(&mut r, names.len()),
                read_top(&mut r, names.len()),
                read_top(&mut r, names.len()),
                read_top(&mut r, names.len()),
            ) else {
                return HistoryLoad::Reset;
            };
            records.push(HistoryRecord {
                ts,
                kind,
                span_mins,
                cpu_x10: cpu_x10.min(1_000),
                ram_pct_x10: ram_pct_x10.min(1_000),
                ram_used_mb,
                ram_total_mb,
                disk_kbs,
                disk_busy_x10: disk_busy_x10.min(1_000),
                gpu_x10: (gpu_raw != u16::MAX).then_some(gpu_raw.min(1_000)),
                top_cpu,
                top_ram,
                top_disk,
                top_gpu,
            });
        }
        if !r.is_eof() {
            return HistoryLoad::Reset;
        }
        HistoryLoad::Loaded(HistoryStore { names, records })
    }

    /// Mã hoá sang định dạng nhị phân gọn có bảng tên dùng chung và CRC32.
    pub fn encode(&mut self) -> Vec<u8> {
        self.gc_names();
        let mut payload = Vec::with_capacity(self.names.len() * 24 + self.records.len() * 140);
        payload.extend_from_slice(&(self.names.len() as u32).to_le_bytes());
        for name in &self.names {
            let b = name.as_bytes();
            let len = b.len().min(usize::from(u16::MAX));
            payload.extend_from_slice(&(len as u16).to_le_bytes());
            payload.extend_from_slice(&b[..len]);
        }
        payload.extend_from_slice(&(self.records.len() as u32).to_le_bytes());
        for rec in &self.records {
            payload.extend_from_slice(&rec.ts.to_le_bytes());
            payload.push(rec.kind as u8);
            payload.extend_from_slice(&rec.span_mins.to_le_bytes());
            payload.extend_from_slice(&rec.cpu_x10.to_le_bytes());
            payload.extend_from_slice(&rec.ram_pct_x10.to_le_bytes());
            payload.extend_from_slice(&rec.ram_used_mb.to_le_bytes());
            payload.extend_from_slice(&rec.ram_total_mb.to_le_bytes());
            payload.extend_from_slice(&rec.disk_kbs.to_le_bytes());
            payload.extend_from_slice(&rec.disk_busy_x10.to_le_bytes());
            payload.extend_from_slice(&rec.gpu_x10.unwrap_or(u16::MAX).to_le_bytes());
            write_top(&mut payload, &rec.top_cpu);
            write_top(&mut payload, &rec.top_ram);
            write_top(&mut payload, &rec.top_disk);
            write_top(&mut payload, &rec.top_gpu);
        }

        let sum = crc32(&payload);
        let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&sum.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    /// Lấy lát cắt bản ghi thuộc khoảng `range` kết thúc tại mốc `now_unix` (hoặc bản ghi mới nhất).
    pub fn slice_range(&self, range: HistoryRange, now_unix: Unix) -> Vec<&HistoryRecord> {
        let end = if now_unix > 0 {
            now_unix
        } else {
            self.records.last().map_or(0, |r| r.ts)
        };
        if end <= 0 {
            return Vec::new();
        }
        let start = end.saturating_sub(range.secs());
        self.records
            .iter()
            .filter(|r| r.ts >= start && r.ts <= end.saturating_add(60))
            .collect()
    }

    /// Giải tên danh sách 5 app đứng đầu tại một bản ghi cho `metric` (luôn xếp giảm dần).
    pub fn top_apps(&self, rec: &HistoryRecord, metric: HistoryMetric) -> Vec<TopApp> {
        let mut list: Vec<TopApp> = rec
            .top_for(metric)
            .iter()
            .map(|e| TopApp {
                name: self.name_of(e.name_id).to_string(),
                value: e.value,
            })
            .collect();
        list.sort_by(|a, b| b.value.cmp(&a.value).then_with(|| a.name.cmp(&b.name)));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sample(ts: Unix, cpu_x10: u16, app: &str, app_cpu_x10: u32) -> RawHistorySample {
        RawHistorySample {
            ts,
            cpu_x10,
            ram_pct_x10: 540,
            ram_used_mb: 17_200,
            ram_total_mb: 32_768,
            disk_kbs: 2_400,
            disk_busy_x10: 120,
            gpu_x10: Some(180),
            top_cpu: vec![
                TopApp { name: app.into(), value: app_cpu_x10 },
                TopApp { name: "msedge.exe".into(), value: 85 },
            ],
            top_ram: vec![
                TopApp { name: app.into(), value: 1_200_000 },
                TopApp { name: "msedge.exe".into(), value: 900_000 },
            ],
            top_disk: vec![TopApp { name: app.into(), value: 1_500 }],
            top_gpu: vec![TopApp { name: "msedge.exe".into(), value: 140 }],
        }
    }

    #[test]
    fn encode_decode_roundtrip_and_sanitizes_privacy() {
        let mut store = HistoryStore::new();
        let base = 1_750_000_000i64;
        // Truyền cả đường dẫn đầy đủ -> kho chỉ được giữ tên app ngắn, không lưu đường dẫn hay dòng lệnh.
        store.push_sample(
            mk_sample(base, 425, r"C:\Users\secret\AppData\Code.exe --token=abc", 240),
            None,
        );
        store.push_sample(mk_sample(base + 60, 310, "Code.exe", 190), None);

        let bytes = store.encode();
        assert!(bytes.starts_with(&MAGIC));
        let raw_text = String::from_utf8_lossy(&bytes);
        assert!(!raw_text.contains("secret"), "không được lưu đường dẫn người dùng");
        assert!(!raw_text.contains("token"), "không được lưu dòng lệnh");

        let HistoryLoad::Loaded(back) = HistoryStore::decode(&bytes) else {
            panic!("phải đọc lại được file vừa ghi");
        };
        assert_eq!(back.records.len(), 2);
        // Bảng tên app dùng chung: Code.exe chỉ xuất hiện 1 lần.
        assert_eq!(back.names.iter().filter(|n| n.as_str() == "Code.exe").count(), 1);
        assert_eq!(back.records[0].cpu_x10, 425);
        let top = back.top_apps(&back.records[0], HistoryMetric::Cpu);
        assert_eq!(top[0].name, "Code.exe");
        assert_eq!(top[0].value, 240);
    }

    #[test]
    fn compacts_older_than_24h_into_10min_buckets_and_averages_top_apps() {
        let mut store = HistoryStore::new();
        let start = 1_750_000_200i64; // chia hết cho 600 (mốc đầu khung 10 phút)
        // 10 mẫu mỗi phút trong cùng 1 khung 10 phút (t = start..start+540).
        for m in 0..10i64 {
            let cpu = if m < 5 { 200 } else { 600 }; // TB = 400 (40.0%)
            let app = if m < 8 { "rust-analyzer.exe" } else { "spike.exe" };
            let app_v = if m < 8 { 200 } else { 500 };
            // TB của rust-analyzer trong 10 phút = 8*200/10 = 160; spike = 2*500/10 = 100.
            store.push_sample(mk_sample(start + m * 60, cpu, app, app_v), None);
        }
        // Thêm mẫu sau 25 giờ -> 10 mẫu đầu phải bị gộp thành 1 mẫu 10 phút, mẫu mới giữ 1 phút.
        let later = start + 25 * 3_600;
        store.push_sample(mk_sample(later, 150, "Code.exe", 90), None);
        store.compact_and_prune(later);

        let normals: Vec<&HistoryRecord> =
            store.records.iter().filter(|r| r.kind == SampleKind::Normal).collect();
        assert_eq!(normals.len(), 2);
        assert_eq!(normals[0].span_mins, 10);
        assert_eq!(normals[0].cpu_x10, 400);
        let top = store.top_apps(normals[0], HistoryMetric::Cpu);
        assert_eq!(top[0].name, "rust-analyzer.exe");
        assert_eq!(top[0].value, 160);
        assert_eq!(top[1].name, "spike.exe");
        assert_eq!(top[1].value, 100);
        assert_eq!(normals[1].span_mins, 1);
    }

    #[test]
    fn retains_30_days_only_and_full_30_day_file_stays_under_6mb() {
        let mut store = HistoryStore::new();
        let now = 1_760_000_000i64;
        let old_ts = now - 31 * 86_400;
        store.push_sample(mk_sample(old_ts, 900, "ExpiredApp.exe", 800), None);

        // Nạp đủ 30 ngày: 29 ngày * 144 khung 10 phút (4.176 mẫu) + 24 giờ * 60 phút (1.440 mẫu) = 5.616 mẫu,
        // mỗi mẫu đủ 5 app mỗi loại CPU/RAM/Ổ đĩa/GPU.
        let five = |base: usize| -> Vec<TopApp> {
            (0..5)
                .map(|j| TopApp {
                    name: format!("app_{:02}.exe", (base + j) % 40),
                    value: 100 + j as u32 * 50,
                })
                .collect()
        };
        let day29_start = now - 30 * 86_400 + 600;
        let last24_start = now - 24 * 3_600;
        let mut t = day29_start;
        let mut k = 0usize;
        while t < last24_start {
            store.push_sample(
                RawHistorySample {
                    ts: t,
                    cpu_x10: 350,
                    ram_pct_x10: 610,
                    ram_used_mb: 19_000,
                    ram_total_mb: 32_768,
                    disk_kbs: 5_000,
                    disk_busy_x10: 140,
                    gpu_x10: Some(220),
                    top_cpu: five(k),
                    top_ram: five(k + 1),
                    top_disk: five(k + 2),
                    top_gpu: five(k + 3),
                },
                None,
            );
            t += 600;
            k += 1;
        }
        t = last24_start;
        while t <= now {
            store.push_sample(
                RawHistorySample {
                    ts: t,
                    cpu_x10: 280,
                    ram_pct_x10: 590,
                    ram_used_mb: 18_500,
                    ram_total_mb: 32_768,
                    disk_kbs: 1_200,
                    disk_busy_x10: 80,
                    gpu_x10: Some(150),
                    top_cpu: five(k),
                    top_ram: five(k + 1),
                    top_disk: five(k + 2),
                    top_gpu: five(k + 3),
                },
                None,
            );
            t += 60;
            k += 1;
        }
        store.compact_and_prune(now);

        // Mẫu 31 ngày trước và tên "ExpiredApp.exe" phải bị cắt bỏ.
        assert!(store.records.iter().all(|r| r.ts >= now - RETAIN_SECS));
        let bytes = store.encode();
        assert!(!store.names.iter().any(|n| n == "ExpiredApp.exe"));
        assert!(
            bytes.len() < MAX_FILE_BYTES,
            "file 30 ngày phải nhỏ hơn 6 MB, thực tế {} byte",
            bytes.len()
        );
        assert!(matches!(HistoryStore::decode(&bytes), HistoryLoad::Loaded(s) if s.records.len() >= 5_500));
    }

    #[test]
    fn corrupt_or_truncated_file_resets_cleanly_without_panic() {
        let mut store = HistoryStore::new();
        let t = 1_750_000_000i64;
        store.push_sample(mk_sample(t, 250, "Code.exe", 120), None);
        store.push_sample(mk_sample(t + 60, 300, "Code.exe", 150), None);
        let good = store.encode();
        assert!(matches!(HistoryStore::decode(&good), HistoryLoad::Loaded(_)));

        // Cắt cụt giữa chừng.
        assert_eq!(HistoryStore::decode(&good[..good.len() / 2]), HistoryLoad::Reset);
        // Lật 1 bit ở phần thân -> sai CRC32.
        let mut flipped = good.clone();
        let mid = flipped.len() - 5;
        flipped[mid] ^= 0x55;
        assert_eq!(HistoryStore::decode(&flipped), HistoryLoad::Reset);
        // Sai magic.
        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert_eq!(HistoryStore::decode(&bad_magic), HistoryLoad::Reset);
        // Rỗng hoặc rác.
        assert_eq!(HistoryStore::decode(b""), HistoryLoad::Reset);
        assert_eq!(HistoryStore::decode(b"PLNH\x01\x00\x00\x00garbage"), HistoryLoad::Reset);
    }

    #[test]
    fn handles_backward_system_clock_jumps_without_panic_or_fake_sleep() {
        let mut store = HistoryStore::new();
        let base = 1_750_000_000i64;
        for m in 0..5i64 {
            store.push_sample(mk_sample(base + m * 60, 200, "Code.exe", 100), None);
        }
        // Nhảy lùi 2 phút (ví dụ NTP chỉnh giờ) -> không đánh dấu ngủ, giữ thứ tự tăng dần.
        store.push_sample(mk_sample(base + 150, 500, "Code.exe", 350), None);
        assert!(store.records.iter().all(|r| r.kind == SampleKind::Normal));
        assert!(store.records.windows(2).all(|w| w[0].ts < w[1].ts));
        assert_eq!(store.records.last().unwrap().ts, base + 150);
        assert_eq!(store.records.last().unwrap().cpu_x10, 500);

        // Nhảy lùi quá lớn (> 24 giờ, lỗi đồng hồ BIOS) -> giữ lịch sử cũ, không xoá sạch hay panic.
        let before = store.records.len();
        store.push_sample(mk_sample(base - 10 * 86_400, 100, "BadClock.exe", 50), None);
        assert_eq!(store.records.len(), before);
        assert!(store.records.windows(2).all(|w| w[0].ts < w[1].ts));
    }

    #[test]
    fn marks_machine_sleep_and_shutdown_gaps_correctly() {
        let mut store = HistoryStore::new();
        let base = 1_750_000_000i64;
        store.push_sample(mk_sample(base, 220, "Code.exe", 110), Some(base - 3_600));
        // Khoảng trống 40 phút nhưng máy không khởi động lại (boot_unix vẫn trước `base`) -> Sleep.
        store.push_sample(mk_sample(base + 40 * 60, 180, "Code.exe", 90), Some(base - 3_600));
        assert!(store.records.iter().any(|r| r.kind == SampleKind::Sleep));

        // Khoảng trống 8 giờ và boot_unix nằm sau mẫu trước -> Shutdown.
        let after_off = base + 40 * 60 + 8 * 3_600;
        store.push_sample(mk_sample(after_off, 250, "Code.exe", 120), Some(after_off - 120));
        assert!(store.records.iter().any(|r| r.kind == SampleKind::Shutdown));

        // Gọi trực tiếp `mark_event` (từ PBT_APMSUSPEND) không làm trùng lặp marker.
        let prev_sleeps = store.records.iter().filter(|r| r.kind == SampleKind::Sleep).count();
        store.mark_event(after_off + 60, SampleKind::Sleep);
        store.mark_event(after_off + 70, SampleKind::Sleep);
        assert_eq!(
            store.records.iter().filter(|r| r.kind == SampleKind::Sleep).count(),
            prev_sleeps + 1
        );
    }

    #[test]
    fn slice_range_filters_1h_24h_7d_30d() {
        let mut store = HistoryStore::new();
        let now = 1_755_000_000i64;
        for delta in [20 * 86_400, 5 * 86_400, 12 * 3_600, 30 * 60, 0] {
            store.push_sample(mk_sample(now - delta, 200, "Code.exe", 100), None);
        }
        let normals = |r: HistoryRange| {
            store
                .slice_range(r, now)
                .into_iter()
                .filter(|x| x.kind == SampleKind::Normal)
                .count()
        };
        assert_eq!(normals(HistoryRange::Hour1), 2);
        assert_eq!(normals(HistoryRange::Hour24), 3);
        assert_eq!(normals(HistoryRange::Days7), 4);
        assert_eq!(normals(HistoryRange::Days30), 5);
    }
}
