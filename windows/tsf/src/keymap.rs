//! Pure Windows Virtual-Key classification and UTF-16 <-> Unicode scalar / UTF-8 mapping.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_CONVERT, VK_DBE_ALPHANUMERIC, VK_DBE_DBCSCHAR, VK_DBE_HIRAGANA, VK_DBE_KATAKANA,
    VK_DBE_SBCSCHAR, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10,
    VK_HOME, VK_KANJI, VK_LEFT, VK_NEXT, VK_NONCONVERT, VK_OEM_3, VK_OEM_AUTO, VK_OEM_ENLW,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct LocalImeMirror {
    pub direct: bool,
    pub live: bool,
    pub has_preedit: bool,
    pub in_conversion: bool,
    pub just_committed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Pass,
    Special(&'static str),
    Char(char),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

/// Mirror of `linuxime-core`'s `is_composing_trigger` so `OnTestKeyDown` decides accurately
/// without touching the daemon.
pub fn is_composing_trigger(ch: char) -> bool {
    ch.is_ascii_lowercase()
        || matches!(
            ch,
            '-' | ',' | '.' | '[' | ']' | '/' | '?' | '!' | '=' | ';' | ':' | '(' | ')' | '~'
        )
}

/// Classify a Windows WM_KEYDOWN / TSF key event into a Kotoha action.
/// Used identically by both `OnTestKeyDown` (to decide `eaten`) and `OnKeyDown`.
pub fn classify_key(
    vk: u16,
    mods: Modifiers,
    state: LocalImeMirror,
    unicode_char: Option<char>,
) -> KeyAction {
    // Never steal Win+... system shortcuts.
    if mods.win {
        return KeyAction::Pass;
    }

    // Alt+` / Alt+~ toggles Hiragana <-> Direct on US keyboards (standard Windows Japanese IME).
    if mods.alt && !mods.ctrl {
        if vk == VK_OEM_3.0 || vk == VK_KANJI.0 {
            return KeyAction::Special("ToggleMode");
        }
        return KeyAction::Pass;
    }

    // Dedicated Japanese keyboard mode keys (work regardless of Ctrl/Shift).
    if vk == VK_KANJI.0
        || vk == VK_OEM_AUTO.0
        || vk == VK_OEM_ENLW.0
        || vk == VK_DBE_SBCSCHAR.0
        || vk == VK_DBE_DBCSCHAR.0
    {
        return KeyAction::Special("ToggleMode");
    }
    if vk == VK_NONCONVERT.0 || vk == VK_DBE_ALPHANUMERIC.0 {
        return KeyAction::Special("SetDirect");
    }
    if vk == VK_CONVERT.0 || vk == VK_DBE_HIRAGANA.0 || vk == VK_DBE_KATAKANA.0 {
        return KeyAction::Special("SetHiragana");
    }

    // Ctrl shortcuts.
    if mods.ctrl && !mods.alt {
        if vk == VK_SPACE.0 {
            return KeyAction::Special("ToggleMode");
        }
        if vk == b'L' as u16 && !mods.shift {
            return KeyAction::Special("ToggleLive");
        }
        if !state.direct {
            if vk == b'R' as u16 && !mods.shift && !state.has_preedit {
                return KeyAction::Special("Reconvert");
            }
            if state.has_preedit && !mods.shift {
                return match vk {
                    x if x == b'H' as u16 => KeyAction::Special("Backspace"),
                    x if x == b'D' as u16 => KeyAction::Special("Delete"),
                    x if x == b'A' as u16 => KeyAction::Special("Home"),
                    x if x == b'E' as u16 => KeyAction::Special("End"),
                    x if x == b'M' as u16 => KeyAction::Special("Enter"),
                    x if x == b'G' as u16 => KeyAction::Special("Escape"),
                    x if x == b'N' as u16 => KeyAction::Special("Down"),
                    x if x == b'P' as u16 => KeyAction::Special("Up"),
                    x if x == b'F' as u16 => KeyAction::Special("Right"),
                    x if x == b'B' as u16 => KeyAction::Special("Left"),
                    _ => KeyAction::Pass,
                };
            }
        }
        return KeyAction::Pass;
    }

    if mods.alt {
        return KeyAction::Pass;
    }

    // Direct (ASCII passthrough) mode ignores all non-mode keys.
    if state.direct {
        return KeyAction::Pass;
    }

    // Active composition / conversion keys.
    if state.has_preedit {
        if mods.shift {
            if vk == VK_LEFT.0 {
                return KeyAction::Special("ShiftLeft");
            }
            if vk == VK_RIGHT.0 {
                return KeyAction::Special("ShiftRight");
            }
        }
        match vk {
            x if x == VK_SPACE.0 => return KeyAction::Special("Space"),
            x if x == VK_RETURN.0 => return KeyAction::Special("Enter"),
            x if x == VK_BACK.0 => return KeyAction::Special("Backspace"),
            x if x == VK_DELETE.0 => return KeyAction::Special("Delete"),
            x if x == VK_HOME.0 => return KeyAction::Special("Home"),
            x if x == VK_END.0 => return KeyAction::Special("End"),
            x if x == VK_ESCAPE.0 => return KeyAction::Special("Escape"),
            x if x == VK_TAB.0 => return KeyAction::Special("Tab"),
            x if x == VK_UP.0 => return KeyAction::Special("Up"),
            x if x == VK_DOWN.0 => return KeyAction::Special("Down"),
            x if x == VK_PRIOR.0 => return KeyAction::Special("PageUp"),
            x if x == VK_NEXT.0 => return KeyAction::Special("PageDown"),
            x if x == VK_LEFT.0 => return KeyAction::Special("Left"),
            x if x == VK_RIGHT.0 => return KeyAction::Special("Right"),
            x if x == VK_F6.0 => return KeyAction::Special("F6"),
            x if x == VK_F7.0 => return KeyAction::Special("F7"),
            x if x == VK_F8.0 => return KeyAction::Special("F8"),
            x if x == VK_F9.0 => return KeyAction::Special("F9"),
            x if x == VK_F10.0 => return KeyAction::Special("F10"),
            _ => {}
        }
        if let Some(ch) = unicode_char {
            if !ch.is_control() {
                return KeyAction::Char(ch);
            }
        }
        return KeyAction::Pass;
    }

    // Empty Hiragana state: trigger composition on romaji/punctuation or Shift+Letter English word.
    if let Some(ch) = unicode_char {
        if is_composing_trigger(ch) || ch.is_ascii_uppercase() {
            return KeyAction::Char(ch);
        }
    }

    KeyAction::Pass
}

/// Convert a Unicode scalar (`char`) index in `s` into a UTF-16 code unit offset for Windows TSF.
pub fn char_idx_to_utf16(s: &str, char_idx: usize) -> i32 {
    s.chars()
        .take(char_idx)
        .map(|c| c.len_utf16() as i32)
        .sum()
}

/// Convert a UTF-16 code unit offset in `s` into a valid UTF-8 byte offset for `linuxime-daemon`.
pub fn utf16_offset_to_utf8_byte(s: &str, utf16_offset: usize) -> usize {
    let mut u16_acc = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_acc >= utf16_offset {
            return byte_idx;
        }
        u16_acc += ch.len_utf16();
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_utf16_and_scalar_offsets_with_surrogate_pairs() {
        let text = "完了✅🚀です";
        // '完'(1) + '了'(1) + '✅'(1) + '🚀'(2 UTF-16 units) + 'で'(1) + 'す'(1)
        assert_eq!(char_idx_to_utf16(text, 0), 0);
        assert_eq!(char_idx_to_utf16(text, 3), 3);
        assert_eq!(char_idx_to_utf16(text, 4), 5);
        assert_eq!(char_idx_to_utf16(text, 6), 7);

        let rocket_byte = text.find('で').unwrap();
        assert_eq!(utf16_offset_to_utf8_byte(text, 5), rocket_byte);
        assert_eq!(utf16_offset_to_utf8_byte(text, 99), text.len());
    }

    #[test]
    fn classifies_japanese_and_emacs_shortcuts() {
        let empty_hira = LocalImeMirror {
            direct: false,
            live: true,
            has_preedit: false,
            in_conversion: false,
            just_committed: false,
        };
        assert_eq!(
            classify_key(
                VK_SPACE.0,
                Modifiers { ctrl: true, ..Default::default() },
                empty_hira,
                Some(' ')
            ),
            KeyAction::Special("ToggleMode")
        );
        assert_eq!(
            classify_key(
                VK_OEM_3.0,
                Modifiers { alt: true, ..Default::default() },
                empty_hira,
                Some('`')
            ),
            KeyAction::Special("ToggleMode")
        );
        assert_eq!(
            classify_key(
                b'C' as u16,
                Modifiers { ctrl: true, ..Default::default() },
                empty_hira,
                None
            ),
            KeyAction::Pass
        );
        assert_eq!(
            classify_key(b'K' as u16, Modifiers::default(), empty_hira, Some('k')),
            KeyAction::Char('k')
        );
        assert_eq!(
            classify_key(
                b'R' as u16,
                Modifiers { shift: true, ..Default::default() },
                empty_hira,
                Some('R')
            ),
            KeyAction::Char('R')
        );

        let composing = LocalImeMirror {
            has_preedit: true,
            ..empty_hira
        };
        assert_eq!(
            classify_key(
                b'H' as u16,
                Modifiers { ctrl: true, ..Default::default() },
                composing,
                None
            ),
            KeyAction::Special("Backspace")
        );
        assert_eq!(
            classify_key(
                VK_LEFT.0,
                Modifiers { shift: true, ..Default::default() },
                composing,
                None
            ),
            KeyAction::Special("ShiftLeft")
        );
    }
}
