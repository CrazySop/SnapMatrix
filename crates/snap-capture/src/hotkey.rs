//! Normalization uses Win32 virtual keys on every platform.
use crate::SnapError;
use snap_types::OutputProfile;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub win: bool,
}

impl Modifiers {
    /// MOD_ALT, MOD_CONTROL, MOD_SHIFT and MOD_WIN for RegisterHotKey.
    pub fn bits(self) -> u32 {
        u32::from(self.alt)
            | (u32::from(self.ctrl) << 1)
            | (u32::from(self.shift) << 2)
            | (u32::from(self.win) << 3)
    }
}

pub type Hotkey = (Modifiers, u32);

pub fn parse_hotkey(input: &str) -> Result<Hotkey, SnapError> {
    let invalid = || SnapError::CaptureFailed(format!("invalid hotkey: {input}"));
    let mut modifiers = Modifiers::default();
    let mut key = None;
    for part in input.split('+') {
        let token = part.trim().to_ascii_uppercase();
        let flag = match token.as_str() {
            "ALT" => &mut modifiers.alt,
            "CTRL" | "CONTROL" => &mut modifiers.ctrl,
            "SHIFT" => &mut modifiers.shift,
            "WIN" | "WINDOWS" => &mut modifiers.win,
            s => {
                if key.is_some() {
                    return Err(invalid());
                }
                key = Some(match s {
                    "PRTSC" | "PRTSCN" | "PRINTSCREEN" => 0x2c,
                    _ if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
                        u32::from(s.as_bytes()[0])
                    }
                    _ if s.starts_with('F') => {
                        let n = &s[1..];
                        let number = n.parse::<u32>().map_err(|_| invalid())?;
                        if !(1..=24).contains(&number) || n.starts_with('0') {
                            return Err(invalid());
                        }
                        0x70 + number - 1
                    }
                    _ => return Err(invalid()),
                });
                continue;
            }
        };
        if *flag {
            return Err(invalid());
        }
        *flag = true;
    }
    Ok((modifiers, key.ok_or_else(invalid)?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyConflict {
    pub hotkey: Hotkey,
    pub profile_ids: Vec<String>,
}

/// Group colliding profiles in configuration order. Blank bindings are unassigned.
/// Report malformed non-empty bindings instead of silently treating them as conflict-free.
pub fn detect_hotkey_conflicts(
    profiles: &[OutputProfile],
) -> Result<Vec<HotkeyConflict>, SnapError> {
    let mut groups: Vec<HotkeyConflict> = Vec::new();
    for profile in profiles.iter().filter(|p| !p.hotkey.trim().is_empty()) {
        let hotkey = parse_hotkey(&profile.hotkey)?;
        if let Some(group) = groups.iter_mut().find(|g| g.hotkey == hotkey) {
            group.profile_ids.push(profile.profile_id.clone());
        } else {
            groups.push(HotkeyConflict {
                hotkey,
                profile_ids: vec![profile.profile_id.clone()],
            });
        }
    }
    groups.retain(|g| g.profile_ids.len() > 1);
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CaptureMode;

    #[test]
    fn required_bindings_match_win32_codes() {
        for (s, flags, vk) in [
            ("F1", 0, 0x70),
            ("Alt+PrtSc", 1, 0x2c),
            ("Ctrl+Shift+W", 6, 0x57),
            ("Ctrl+Shift+E", 6, 0x45),
            ("Ctrl+Shift+R", 6, 0x52),
            ("Win+F24", 8, 0x87),
        ] {
            let (mods, key) = parse_hotkey(s).unwrap();
            assert_eq!((mods.bits(), key), (flags, vk));
        }
    }

    #[test]
    fn ambiguous_or_invalid_input_fails() {
        for s in [
            "",
            "Ctrl+",
            "Shift",
            "A+B",
            "Ctrl+Control+a",
            "Alt++1",
            "F25",
            "F0",
            "Foo",
            "Ｆ１",
        ] {
            assert!(parse_hotkey(s).is_err(), "{s}");
        }
    }

    #[test]
    fn conflict_groups_normalize_aliases_order_case_and_spaces() {
        let profiles = [
            "Ctrl+Shift+W",
            "Alt+PrtSc",
            " shift + Control + w",
            "Ctrl+W",
            "",
            "CTRL+SHIFT+w",
            "alt+printscreen",
        ]
        .iter()
        .enumerate()
        .map(|(i, &s)| OutputProfile {
            profile_id: i.to_string(),
            hotkey: s.into(),
            mode: CaptureMode::RegionInteractive,
            copy_to_clipboard: true,
            file_sink: None,
            word_sink: None,
            excel_sink: None,
        })
        .collect::<Vec<_>>();
        let conflicts = detect_hotkey_conflicts(&profiles).unwrap();
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].profile_ids, ["0", "2", "5"]);
        assert_eq!(conflicts[1].profile_ids, ["1", "6"]);
    }
}
