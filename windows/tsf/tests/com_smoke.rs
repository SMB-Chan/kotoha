//! Integration smoke tests verifying COM class factory, TSF interfaces, display attributes,
//! language bar icon generation, and zero COM reference leaks in `kotoha_tsf`.

#![cfg(windows)]

use std::ffi::c_void;

use kotoha_tsf::guids::{
    CLSID_KOTOHA_TEXT_SERVICE, GUID_KOTOHA_ATTR_CONVERTED, GUID_KOTOHA_ATTR_INPUT,
    GUID_KOTOHA_ATTR_TARGET_CONVERTED,
};
use kotoha_tsf::client::parse_daemon_status;
use kotoha_tsf::langbar::create_mode_icon;
use kotoha_tsf::ui_config::{ThemeMode, create_kotoha_brand_icon};
use kotoha_tsf::{DllCanUnloadNow, DllGetClassObject};
use windows::Win32::Foundation::{S_FALSE, S_OK};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::UI::TextServices::{
    ITfCompositionSink, ITfDisplayAttributeInfo, ITfDisplayAttributeProvider, ITfKeyEventSink,
    ITfTextInputProcessor, ITfTextInputProcessorEx, ITfThreadMgrEventSink, TF_DISPLAYATTRIBUTE,
    TF_LS_DOT, TF_LS_SOLID,
};
use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
use windows_core::{IUnknown, Interface};

#[test]
fn com_factory_creates_service_supports_all_tsf_interfaces_and_unloads_cleanly() {
    unsafe {
        assert_eq!(DllCanUnloadNow(), S_OK);

        let mut raw_factory: *mut c_void = std::ptr::null_mut();
        let hr = DllGetClassObject(
            &CLSID_KOTOHA_TEXT_SERVICE,
            &IClassFactory::IID,
            &mut raw_factory,
        );
        assert_eq!(hr, S_OK, "DllGetClassObject must succeed for Kotoha CLSID");
        assert!(!raw_factory.is_null());
        let factory = IClassFactory::from_raw(raw_factory);

        let tip_ex: ITfTextInputProcessorEx = factory
            .CreateInstance(None)
            .expect("CreateInstance(ITfTextInputProcessorEx)");
        assert_eq!(
            DllCanUnloadNow(),
            S_FALSE,
            "DLL must stay loaded while KotohaTextService is alive"
        );

        // Verify every required TSF COM interface responds to QueryInterface.
        let _tip: ITfTextInputProcessor = tip_ex.cast().expect("QI ITfTextInputProcessor");
        let _tm_sink: ITfThreadMgrEventSink = tip_ex.cast().expect("QI ITfThreadMgrEventSink");
        let _key_sink: ITfKeyEventSink = tip_ex.cast().expect("QI ITfKeyEventSink");
        let _comp_sink: ITfCompositionSink = tip_ex.cast().expect("QI ITfCompositionSink");
        let dap: ITfDisplayAttributeProvider =
            tip_ex.cast().expect("QI ITfDisplayAttributeProvider");

        // Verify all 3 display attributes (dotted composing, bold target clause, thin converted).
        let enum_da = dap
            .EnumDisplayAttributeInfo()
            .expect("EnumDisplayAttributeInfo");
        let mut items: [Option<ITfDisplayAttributeInfo>; 4] = Default::default();
        let mut fetched = 0u32;
        let _ = enum_da.Next(&mut items, &mut fetched);
        assert_eq!(fetched, 3);

        let info_input = dap
            .GetDisplayAttributeInfo(&GUID_KOTOHA_ATTR_INPUT)
            .expect("Input display attr");
        let mut da = TF_DISPLAYATTRIBUTE::default();
        info_input.GetAttributeInfo(&mut da).unwrap();
        assert_eq!(da.lsStyle, TF_LS_DOT);
        assert!(!da.fBoldLine.as_bool());

        let info_target = dap
            .GetDisplayAttributeInfo(&GUID_KOTOHA_ATTR_TARGET_CONVERTED)
            .expect("TargetConverted display attr");
        info_target.GetAttributeInfo(&mut da).unwrap();
        assert_eq!(da.lsStyle, TF_LS_SOLID);
        assert!(da.fBoldLine.as_bool());

        let info_conv = dap
            .GetDisplayAttributeInfo(&GUID_KOTOHA_ATTR_CONVERTED)
            .expect("Converted display attr");
        info_conv.GetAttributeInfo(&mut da).unwrap();
        assert_eq!(da.lsStyle, TF_LS_SOLID);
        assert!(!da.fBoldLine.as_bool());

        // Drop all COM references and verify zero refcount leaks.
        drop(info_conv);
        drop(info_target);
        drop(info_input);
        drop(items);
        drop(enum_da);
        drop(dap);
        drop(_comp_sink);
        drop(_key_sink);
        drop(_tm_sink);
        drop(_tip);
        drop(tip_ex);
        drop(factory);

        let _check_unk: fn(IUnknown) = drop;
        assert_eq!(
            DllCanUnloadNow(),
            S_OK,
            "DLL refcount must return to 0 after releasing COM objects"
        );
    }
}

#[test]
fn generates_crisp_taskbar_mode_icons_for_hiragana_and_direct() {
    let icon_ja = create_mode_icon(false).expect("create あ HICON");
    assert!(!icon_ja.0.is_null());
    let icon_en = create_mode_icon(true).expect("create A HICON");
    assert!(!icon_en.0.is_null());
    unsafe {
        let _ = DestroyIcon(icon_ja);
        let _ = DestroyIcon(icon_en);
    }

    let brand_on = create_kotoha_brand_icon(true).expect("create online Kotoha brand HICON");
    let brand_off = create_kotoha_brand_icon(false).expect("create offline Kotoha brand HICON");
    assert!(!brand_on.0.is_null());
    assert!(!brand_off.0.is_null());
    unsafe {
        let _ = DestroyIcon(brand_on);
        let _ = DestroyIcon(brand_off);
    }

    let st = parse_daemon_status(
        r#"{"ok":true,"entries":1261881,"corrections":3,"learned_readings":12,"sessions":2,"direct":false,"live":true,"cascade":true,"pid":4242,"config_rev":4,"ui_theme":"dark","ui_font_size":17,"ui_page_size":7,"ui_footer":false,"ui_mode_indicator":true}"#,
    );
    assert!(st.ok);
    assert_eq!(st.entries, 1_261_881);
    assert_eq!(st.pid, 4242);
    assert_eq!(st.config_rev, 4);
    assert!(st.has_ui_fields);
    assert_eq!(st.ui.theme, ThemeMode::Dark);
    assert_eq!(st.ui.font_size, 17);
    assert_eq!(st.ui.page_size, 7);
    assert!(!st.ui.show_footer);
    assert!(st.ui.show_mode_indicator);
}
