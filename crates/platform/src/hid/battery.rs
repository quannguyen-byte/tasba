//! Read only explicitly declared HID battery fields. Never send output reports.
use super::Descriptor;
use pilune_core::data::DeviceKind;
use windows::Win32::Devices::HumanInterfaceDevice::*;

const STRENGTH: (u16, u16) = (6, 0x20);
const RELATIVE: (u16, u16) = (0x85, 0x64);
const ABSOLUTE: (u16, u16) = (0x85, 0x65);
const CHARGING: (u16, u16) = (0x85, 0x44);

fn percent(field: (u16, u16), min: i32, max: i32, raw: u32) -> Option<u8> {
    let value = i32::try_from(raw).ok()?;
    if min < 0 || min >= max || !(min..=max).contains(&value) {
        return None;
    }
    if field == STRENGTH {
        let span = i64::from(max - min);
        return Some(((i64::from(value - min) * 100 + span / 2) / span) as u8);
    }
    (value <= 100).then_some(value as u8)
}

impl Descriptor {
    fn value(&self, ty: HIDP_REPORT_TYPE, (page, usage): (u16, u16)) -> Option<HIDP_VALUE_CAPS> {
        let mut cap = HIDP_VALUE_CAPS::default();
        let mut count = 1;
        // SAFETY: One entry is provided. Ambiguous fields fail with BUFFER_TOO_SMALL.
        let status = unsafe {
            HidP_GetSpecificValueCaps(
                ty,
                Some(page),
                None,
                Some(usage),
                &mut cap,
                &mut count,
                self.data,
            )
        };
        (status == HIDP_STATUS_SUCCESS && count == 1 && cap.IsAbsolute != 0 && cap.BitSize <= 32)
            .then_some(cap)
    }

    fn fields(&self) -> impl Iterator<Item = (HIDP_REPORT_TYPE, (u16, u16), HIDP_VALUE_CAPS)> + '_ {
        [HidP_Feature, HidP_Input].into_iter().flat_map(move |ty| {
            [RELATIVE, ABSOLUTE, STRENGTH]
                .into_iter()
                .filter_map(move |field| {
                    let cap = self.value(ty, field)?;
                    (cap.LogicalMin >= 0 && cap.LogicalMax > cap.LogicalMin)
                        .then_some((ty, field, cap))
                })
        })
    }

    pub(super) fn has_level(&self) -> bool {
        self.fields().next().is_some()
    }

    pub(super) fn battery_identity(&self) -> Option<(DeviceKind, String)> {
        let kind = match (self.caps.UsagePage, self.caps.Usage) {
            (1, 4 | 5 | 8) | (5, _) => return None,
            (1, 2) => DeviceKind::Mouse,
            (1, 6) => DeviceKind::Keyboard,
            _ => DeviceKind::Other,
        };
        if !self.has_level() { return None; }
        let product = self.product();
        let name = if product.is_empty() {
            pilune_core::t!("Thiết bị HID", "HID device").into()
        } else {
            product
        };
        Some((kind, name))
    }

    fn report(&self, ty: HIDP_REPORT_TYPE, id: u8) -> Option<Vec<u8>> {
        let len = if ty == HidP_Input {
            self.caps.InputReportByteLength
        } else {
            self.caps.FeatureReportByteLength
        };
        let mut report = vec![0u8; usize::from(len)];
        *report.first_mut()? = id;
        // SAFETY: The report ID and buffer size come from this open collection.
        let ok = unsafe {
            if ty == HidP_Input {
                HidD_GetInputReport(self.file.0, report.as_mut_ptr().cast(), u32::from(len))
            } else {
                HidD_GetFeature(self.file.0, report.as_mut_ptr().cast(), u32::from(len))
            }
        };
        (ok != 0 && report[0] == id).then_some(report)
    }

    fn raw(
        &self,
        ty: HIDP_REPORT_TYPE,
        field: (u16, u16),
        cap: HIDP_VALUE_CAPS,
        report: &[u8],
    ) -> Option<u32> {
        let mut raw = 0;
        // SAFETY: Windows parses the full report with its own descriptor.
        let status = unsafe {
            HidP_GetUsageValue(
                ty,
                field.0,
                Some(cap.LinkCollection),
                field.1,
                &mut raw,
                self.data,
                report,
            )
        };
        (status == HIDP_STATUS_SUCCESS).then_some(raw)
    }

    fn charging(&self, level_type: HIDP_REPORT_TYPE, level: &[u8]) -> Option<bool> {
        for ty in [
            level_type,
            if level_type == HidP_Input {
                HidP_Feature
            } else {
                HidP_Input
            },
        ] {
            let value = self.value(ty, CHARGING);
            let mut button = HIDP_BUTTON_CAPS::default();
            let mut count = 1;
            let id = if let Some(cap) = value {
                cap.ReportID
            } else {
                // SAFETY: The output buffer holds one button capability.
                let status = unsafe {
                    HidP_GetSpecificButtonCaps(
                        ty,
                        Some(CHARGING.0),
                        None,
                        Some(CHARGING.1),
                        &mut button,
                        &mut count,
                        self.data,
                    )
                };
                if status != HIDP_STATUS_SUCCESS || count != 1 {
                    continue;
                }
                button.ReportID
            };
            let other;
            let report = if ty == level_type && id == level[0] {
                level
            } else {
                other = self.report(ty, id)?;
                &other
            };
            if let Some(cap) = value {
                return Some(self.raw(ty, CHARGING, cap, report)? == 1);
            }
            // SAFETY: Allocate the maximum number of active usages for this report type.
            unsafe {
                let mut len = HidP_MaxUsageListLength(ty, None, self.data);
                if !(1..=65535).contains(&len) {
                    return None;
                }
                let mut buttons = vec![USAGE_AND_PAGE::default(); len as usize];
                if HidP_GetUsagesEx(
                    ty,
                    Some(button.LinkCollection),
                    buttons.as_mut_ptr(),
                    &mut len,
                    self.data,
                    report,
                ) == HIDP_STATUS_SUCCESS
                {
                    return Some(
                        buttons
                            .get(..len as usize)?
                            .iter()
                            .any(|u| (u.UsagePage, u.Usage) == CHARGING),
                    );
                }
            }
        }
        None
    }
}

pub fn read_battery(path: &str) -> Option<(u8, bool)> {
    let desc = Descriptor::open(path)?;
    desc.fields().find_map(|(ty, field, cap)| {
        let report = desc.report(ty, cap.ReportID)?;
        let raw = desc.raw(ty, field, cap, &report)?;
        let p = percent(field, cap.LogicalMin, cap.LogicalMax, raw)?;
        Some((p, desc.charging(ty, &report).unwrap_or(false)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strength_is_scaled_but_state_of_charge_is_already_percent() {
        assert_eq!(percent(STRENGTH, 0, 255, 128), Some(50));
        assert_eq!(percent(STRENGTH, 1, 5, 1), Some(0));
        assert_eq!(percent(STRENGTH, 1, 5, 5), Some(100));
        assert_eq!(percent(STRENGTH, 0, 0, 0), None);
        assert_eq!(percent(STRENGTH, 0, 100, 255), None);
        assert_eq!(percent(RELATIVE, 0, 255, 93), Some(93));
        assert_eq!(percent(ABSOLUTE, 0, 255, 101), None);
    }
}
