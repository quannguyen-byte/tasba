//! Dọn ổ đĩa bằng các trình dọn có sẵn của Windows qua COM.
use super::guard::{Cancel, stopped};
use windows::{
    Win32::{
        Foundation::E_ABORT,
        System::{Com::*, Registry::*},
        UI::LegacyWindowsEnvironmentFeatures::*,
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, Result, implement},
};
#[implement(IEmptyVolumeCacheCallBack)]
struct Progress(Cancel);
impl IEmptyVolumeCacheCallBack_Impl for Progress_Impl {
    fn ScanProgress(&self, _: u64, _: u32, _: &PCWSTR) -> Result<()> {
        if stopped(&self.0) {
            Err(E_ABORT.into())
        } else {
            Ok(())
        }
    }
    fn PurgeProgress(&self, _: u64, _: u64, _: u32, _: &PCWSTR) -> Result<()> {
        self.ScanProgress(0, 0, &PCWSTR::null())
    }
}
/// Hỏi dung lượng, `purge` thì dọn luôn và trả về phần đã lấy lại.
pub fn run(name: &'static str, purge: bool, cancel: &Cancel) -> u64 {
    if stopped(cancel) {
        return 0;
    }
    let path = HSTRING::from(format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches\{name}"
    ));
    let drive = HSTRING::from(format!("{}\\", crate::widgets::disks::system_drive()));
    // SAFETY: STA dùng riêng trên luồng nền. Tên lấy từ bảng cố định, giữ khoá và callback tới Deactivate.
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return 0;
        }
        let mut key = HKEY::default();
        let bytes = (|| {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                &path,
                None,
                KEY_READ | KEY_WOW64_64KEY,
                &mut key,
            )
            .ok()
            .ok()?;
            let mut buf = [0u16; 128];
            let mut size = size_of_val(&buf) as u32;
            RegGetValueW(
                key,
                PCWSTR::null(),
                PCWSTR::null(),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
            .ok()
            .ok()?;
            let cls = CLSIDFromString(PCWSTR(buf.as_ptr())).ok()?;
            let cache: IEmptyVolumeCache =
                CoCreateInstance(&cls, None, CLSCTX_INPROC_SERVER).ok()?;
            let cb: IEmptyVolumeCacheCallBack = Progress(cancel.clone()).into();
            let mut flags = EMPTY_VOLUME_CACHE_FLAGS::default();
            let (mut title, mut desc, mut btn) = (PWSTR::null(), PWSTR::null(), PWSTR::null());
            let initialized = match cache.cast::<IEmptyVolumeCache2>() {
                Ok(v) => v.InitializeEx(
                    key,
                    &drive,
                    &HSTRING::from(name),
                    &mut title,
                    &mut desc,
                    &mut btn,
                    &mut flags,
                ),
                Err(_) => cache.Initialize(key, &drive, &mut title, &mut desc, &mut flags),
            };
            for ptr in [title, desc, btn] {
                if !ptr.is_null() {
                    CoTaskMemFree(Some(ptr.0.cast()))
                }
            }
            let result = (|| {
                initialized.ok()?;
                let mut used = 0;
                cache.GetSpaceUsed(&mut used, &cb).ok()?;
                if purge {
                    if used == 0 || stopped(cancel) {
                        return None;
                    }
                    cache.Purge(used, &cb).ok()?;
                    let mut left = 0;
                    cache.GetSpaceUsed(&mut left, &cb).ok()?;
                    return Some(used.saturating_sub(left));
                }
                Some(used)
            })();
            let _ = cache.Deactivate();
            result
        })();
        if !key.is_invalid() {
            let _ = RegCloseKey(key);
        }
        CoUninitialize();
        bytes.unwrap_or_default()
    }
}
