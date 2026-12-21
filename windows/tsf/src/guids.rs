//! Stable COM/TSF GUIDs for Kotoha (ことは) Windows IME.

use windows_core::GUID;

/// Primary COM Class ID for `KotohaTextService`.
pub const CLSID_KOTOHA_TEXT_SERVICE: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1001);

/// TSF Language Profile GUID (Japanese 0x0411).
pub const GUID_KOTOHA_PROFILE: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1002);

/// TSF Display Attribute: Active composing input (dotted underline).
pub const GUID_KOTOHA_ATTR_INPUT: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1010);

/// TSF Display Attribute: Focused conversion clause (thick/bold solid underline).
pub const GUID_KOTOHA_ATTR_TARGET_CONVERTED: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1011);

/// TSF Display Attribute: Unfocused conversion clause (thin solid underline).
pub const GUID_KOTOHA_ATTR_CONVERTED: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1012);

/// Preserved Key: `Alt+~` (US keyboard Japanese IME toggle).
pub const GUID_KOTOHA_PRESERVED_ALT_TILDE: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1020);

/// Preserved Key: `Ctrl+Space` (Kotoha cross-platform Hiragana/Direct toggle).
pub const GUID_KOTOHA_PRESERVED_CTRL_SPACE: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1021);

/// Preserved Key: `Ctrl+L` (Kotoha Live Conversion toggle).
pub const GUID_KOTOHA_PRESERVED_CTRL_L: GUID =
    GUID::from_u128(0x6e8d4f10_4a3b_4b9e_9a21_7c4e5d2f1022);

/// Standard Windows Taskbar Input Mode Language Bar Item GUID (`GUID_LBI_INPUTMODE`).
pub const GUID_LBI_INPUTMODE_STANDARD: GUID =
    GUID::from_u128(0x2c77a81e_41cc_4178_a3a7_5f8a987568e6);

/// Windows 8/10/11 TSF Category: Immersive / UWP / WinUI 3 support.
pub const GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT: GUID =
    GUID::from_u128(0x13a016df_560b_46cd_947a_4c3af1e0e35d);

/// Windows 8/10/11 TSF Category: System tray input mode indicator support.
pub const GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT: GUID =
    GUID::from_u128(0x25504fb4_7bab_4bc1_9c69_cf81890f0ef5);

/// Japanese LCID (`MAKELANGID(LANG_JAPANESE, SUBLANG_DEFAULT)`).
pub const LANGID_JAPANESE: u16 = 0x0411;

/// Format a GUID as `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` for Windows Registry keys.
pub fn format_guid_braced(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_clsid_registry_string() {
        assert_eq!(
            format_guid_braced(&CLSID_KOTOHA_TEXT_SERVICE),
            "{6E8D4F10-4A3B-4B9E-9A21-7C4E5D2F1001}"
        );
    }
}
