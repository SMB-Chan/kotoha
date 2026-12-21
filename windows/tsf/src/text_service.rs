//! Main COM Text Service (`KotohaTextService`) bridging Windows TSF <-> `linuxime-daemon.exe`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, E_INVALIDARG, POINT, RECT, WPARAM, LPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyboardLayout, GetKeyboardState, GetKeyState, MapVirtualKeyExW, MAPVK_VK_TO_VSC,
    ToUnicodeEx, VK_BACK, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU, VK_OEM_3,
    VK_RCONTROL, VK_RMENU, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION,
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, IEnumTfDisplayAttributeInfo, ITfCategoryMgr,
    ITfCompartmentMgr, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
    ITfDisplayAttributeInfo, ITfDisplayAttributeProvider, ITfDisplayAttributeProvider_Impl,
    ITfDocumentMgr, ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfLangBarItem,
    ITfLangBarItemMgr, ITfSource, ITfTextInputProcessor, ITfTextInputProcessor_Impl,
    ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl, ITfThreadMgr, ITfThreadMgrEventSink,
    ITfThreadMgrEventSink_Impl, TF_CONVERSIONMODE_FULLSHAPE, TF_CONVERSIONMODE_NATIVE,
    TF_CONVERSIONMODE_ROMAN, TF_ES_ASYNCDONTCARE, TF_ES_READ, TF_ES_READWRITE, TF_ES_SYNC,
    TF_INVALID_COOKIE, TF_MOD_ALT, TF_MOD_CONTROL, TF_PRESERVEDKEY,
};
use windows::Win32::UI::WindowsAndMessaging::GetCaretPos;
use windows_core::{ComObject, Error, GUID, IUnknownImpl, Interface, Result, VARIANT, implement};

use crate::candidate_window::CandidateWindow;
use crate::client::{DaemonClient, EngineResponse, debug_log};
use crate::display_attr::{KotohaEnumDisplayAttributeInfo, get_display_attribute_info};
use crate::edit_session::{
    ApplyResponseEditSession, DisplayAttrAtoms, EndCompositionEditSession,
    ReadSurroundingEditSession, SurroundingSnapshot,
};
use crate::guids::{
    GUID_KOTOHA_ATTR_CONVERTED, GUID_KOTOHA_ATTR_INPUT, GUID_KOTOHA_ATTR_TARGET_CONVERTED,
    GUID_KOTOHA_PRESERVED_ALT_TILDE, GUID_KOTOHA_PRESERVED_CTRL_L,
    GUID_KOTOHA_PRESERVED_CTRL_SPACE,
};
use crate::keymap::{KeyAction, LocalImeMirror, Modifiers, classify_key};
use crate::langbar::{
    KotohaLangBarButton, MENU_ID_DIAGNOSTICS, MENU_ID_DIRECT, MENU_ID_HIRAGANA, MENU_ID_LEARNING,
    MENU_ID_REGISTER_WORD, MENU_ID_RELOAD, MENU_ID_SETTINGS, MENU_ID_TOGGLE_LIVE,
    MENU_ID_USER_DICT,
};
use crate::mode_indicator::{ModeBadge, ModeIndicatorWindow};
use crate::ui_config::UiAppearance;
use crate::{dec_dll_ref, dll_hinstance, inc_dll_ref, launch_settings_with_args};

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

struct ServiceInner {
    thread_mgr: Option<ITfThreadMgr>,
    client_id: u32,
    thread_mgr_sink_cookie: u32,
    composition: Option<ITfComposition>,
    focused_context: Option<ITfContext>,
    atoms: DisplayAttrAtoms,
    client: DaemonClient,
    session_id: String,
    mirror: LocalImeMirror,
    last_caret_rect: RECT,
    candidate_win: Option<CandidateWindow>,
    mode_hud: Option<ModeIndicatorWindow>,
    langbar_btn: Option<ComObject<KotohaLangBarButton>>,
    ui_appearance: UiAppearance,
    last_ui_sync: Instant,
}

#[implement(
    ITfTextInputProcessorEx,
    ITfTextInputProcessor,
    ITfThreadMgrEventSink,
    ITfKeyEventSink,
    ITfCompositionSink,
    ITfDisplayAttributeProvider
)]
pub struct KotohaTextService {
    inner: RefCell<ServiceInner>,
}

impl KotohaTextService {
    pub fn new() -> Self {
        Self::with_client(DaemonClient::new())
    }

    pub fn new_with_pipe(pipe_name: impl Into<String>) -> Self {
        Self::with_client(DaemonClient::with_pipe_name(pipe_name))
    }

    fn with_client(client: DaemonClient) -> Self {
        inc_dll_ref();
        let pid = unsafe { GetCurrentProcessId() };
        let tid = unsafe { GetCurrentThreadId() };
        let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: RefCell::new(ServiceInner {
                thread_mgr: None,
                client_id: 0,
                thread_mgr_sink_cookie: TF_INVALID_COOKIE,
                composition: None,
                focused_context: None,
                atoms: DisplayAttrAtoms::default(),
                client,
                session_id: format!("win-{pid}-{tid}-{seq}"),
                mirror: LocalImeMirror {
                    direct: false,
                    live: true,
                    has_preedit: false,
                    in_conversion: false,
                    just_committed: false,
                },
                last_caret_rect: RECT {
                    left: 200,
                    top: 200,
                    right: 202,
                    bottom: 224,
                },
                candidate_win: None,
                mode_hud: None,
                langbar_btn: None,
                ui_appearance: UiAppearance::load_from_config_file(),
                last_ui_sync: Instant::now() - Duration::from_secs(10),
            }),
        }
    }
}

impl Drop for KotohaTextService {
    fn drop(&mut self) {
        dec_dll_ref();
    }
}

fn current_modifiers() -> Modifiers {
    unsafe {
        let down = |vk: u16| (GetKeyState(vk as i32) as u16 & 0x8000) != 0;
        Modifiers {
            ctrl: down(VK_CONTROL.0),
            alt: down(VK_MENU.0),
            shift: down(VK_SHIFT.0),
            win: down(VK_LWIN.0) || down(VK_RWIN.0),
        }
    }
}

/// Non-mutating VK -> Unicode character lookup using Win10+ flag `0x04`,
/// with direct ASCII fallback for `A`–`Z` / `0`–`9`.
fn vk_to_char(vk: u16, lparam: LPARAM, mods: Modifiers) -> Option<char> {
    let mut kb_state = [0u8; 256];
    unsafe {
        if GetKeyboardState(&mut kb_state).is_ok() {
            // Clear Ctrl/Alt in copy so we only check plain/Shift character mapping.
            kb_state[VK_CONTROL.0 as usize] = 0;
            kb_state[VK_LCONTROL.0 as usize] = 0;
            kb_state[VK_RCONTROL.0 as usize] = 0;
            kb_state[VK_MENU.0 as usize] = 0;
            kb_state[VK_LMENU.0 as usize] = 0;
            kb_state[VK_RMENU.0 as usize] = 0;
            if mods.shift {
                kb_state[VK_SHIFT.0 as usize] = 0x80;
            }

            let hkl = GetKeyboardLayout(0);
            let scan = ((lparam.0 >> 16) & 0xFF) as u32;
            let scan = if scan != 0 {
                scan
            } else {
                MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, hkl)
            };
            let mut buf = [0u16; 8];
            // Flag 0x04: Do not change keyboard state (prevents corrupting dead keys).
            let n = ToUnicodeEx(vk as u32, scan, &kb_state, &mut buf, 0x04, hkl);
            if n == 1 {
                if let Some(ch) = char::from_u32(buf[0] as u32) {
                    return Some(ch);
                }
            }
        }
    }
    // Fallback for plain ASCII letters/digits if layout mapping returns 0.
    if (b'A' as u16..=b'Z' as u16).contains(&vk) {
        let base = vk as u8 as char;
        return Some(if mods.shift {
            base
        } else {
            base.to_ascii_lowercase()
        });
    }
    if !mods.shift && (b'0' as u16..=b'9' as u16).contains(&vk) {
        return Some(vk as u8 as char);
    }
    None
}

fn fallback_caret_rect() -> Option<RECT> {
    unsafe {
        let mut pt = POINT::default();
        if GetCaretPos(&mut pt).is_ok() {
            let hwnd = GetFocus();
            if !hwnd.0.is_null() && ClientToScreen(hwnd, &mut pt).as_bool() {
                return Some(RECT {
                    left: pt.x,
                    top: pt.y,
                    right: pt.x + 2,
                    bottom: pt.y + 22,
                });
            }
        }
    }
    None
}

fn sync_compartments(tm: &ITfThreadMgr, client_id: u32, direct: bool) {
    let Ok(comp_mgr) = tm.cast::<ITfCompartmentMgr>() else {
        return;
    };
    unsafe {
        if let Ok(open_comp) = comp_mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE) {
            let val = VARIANT::from(if direct { 0i32 } else { 1i32 });
            let _ = open_comp.SetValue(client_id, &val);
        }
        if let Ok(conv_comp) =
            comp_mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION)
        {
            let mode = if direct {
                0i32
            } else {
                (TF_CONVERSIONMODE_NATIVE | TF_CONVERSIONMODE_FULLSHAPE | TF_CONVERSIONMODE_ROMAN)
                    as i32
            };
            let val = VARIANT::from(mode);
            let _ = conv_comp.SetValue(client_id, &val);
        }
    }
}

impl KotohaTextService_Impl {
    fn sync_surrounding_text(&self, context: &ITfContext) {
        let client_id = self.inner.borrow().client_id;
        let out = Rc::new(RefCell::new(None::<SurroundingSnapshot>));
        let session = ReadSurroundingEditSession::new(context.clone(), Rc::clone(&out));
        let _ = unsafe {
            context.RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READ)
        };
        let snap = out.borrow().clone();
        if let Some(snap) = snap {
            let mut inner = self.inner.borrow_mut();
            let sid = inner.session_id.clone();
            inner
                .client
                .send_surrounding(&sid, &snap.text, snap.cursor_byte, snap.anchor_byte);
        }
    }

    fn refresh_ui_appearance(&self, force: bool) {
        let should_sync = {
            let inner = self.inner.borrow();
            force || inner.last_ui_sync.elapsed() >= Duration::from_secs(3)
        };
        if !should_sync {
            return;
        }
        let status = {
            let mut inner = self.inner.borrow_mut();
            inner.last_ui_sync = Instant::now();
            let sid = inner.session_id.clone();
            inner.client.send_detailed_status(&sid)
        };
        if let Some(st) = status {
            if st.ok {
                let mut inner = self.inner.borrow_mut();
                if st.has_ui_fields {
                    inner.ui_appearance = st.ui;
                } else {
                    inner.ui_appearance = UiAppearance::load_from_config_file();
                }
            }
        }
    }

    fn apply_daemon_response(&self, context: Option<&ITfContext>, resp: &EngineResponse) {
        if !resp.ok {
            return;
        }

        // Update local mirror + taskbar icon + TSF compartments + detect mode transitions.
        let (tm, client_id, atoms, existing_comp, langbar, mode_badge, appearance, hud_anchor) = {
            let mut inner = self.inner.borrow_mut();
            let prev_direct = inner.mirror.direct;
            let prev_live = inner.mirror.live;
            inner.mirror.direct = resp.direct;
            inner.mirror.live = resp.live;
            inner.mirror.has_preedit = !resp.preedit.is_empty();
            inner.mirror.in_conversion = !resp.candidates.is_empty();
            if resp.commit.is_some() {
                inner.mirror.just_committed = true;
            } else if !resp.preedit.is_empty() {
                inner.mirror.just_committed = false;
            }
            let badge = if resp.direct != prev_direct {
                Some(if resp.direct {
                    ModeBadge::Direct
                } else {
                    ModeBadge::Hiragana
                })
            } else if resp.live != prev_live {
                Some(if resp.live {
                    ModeBadge::LiveOn
                } else {
                    ModeBadge::LiveOff
                })
            } else {
                None
            };
            if let Some(rc) = fallback_caret_rect() {
                inner.last_caret_rect = rc;
            }
            (
                inner.thread_mgr.clone(),
                inner.client_id,
                inner.atoms,
                inner.composition.clone(),
                inner.langbar_btn.clone(),
                badge,
                inner.ui_appearance,
                inner.last_caret_rect,
            )
        };

        if let Some(badge) = mode_badge {
            let inner = self.inner.borrow();
            if let Some(ref hud) = inner.mode_hud {
                hud.show(badge, hud_anchor, appearance);
            }
        }

        if let Some(ref btn) = langbar {
            btn.set_state(resp.direct, resp.live);
        }
        if let Some(ref tm) = tm {
            sync_compartments(tm, client_id, resp.direct);
        }

        // Apply composition / commit / delete_surrounding in the focused ITfContext.
        let ctx = context
            .cloned()
            .or_else(|| self.inner.borrow().focused_context.clone());

        if let Some(ctx) = ctx {
            let sink: ITfCompositionSink = self.to_interface();
            let this_done: ComObject<KotohaTextService> = self.to_object();
            let candidates_for_cb = resp.candidates.clone();
            let selected_for_cb = resp.selected;
            let live_for_cb = resp.live;
            let session = ApplyResponseEditSession::new(
                ctx.clone(),
                sink,
                atoms,
                resp.clone(),
                existing_comp,
                Box::new(move |new_comp, caret_rect| {
                    let mut inner = this_done.inner.borrow_mut();
                    inner.composition = new_comp;
                    if let Some(rc) = caret_rect.or_else(fallback_caret_rect) {
                        inner.last_caret_rect = rc;
                    }
                    let anchor = inner.last_caret_rect;
                    let ui = inner.ui_appearance;
                    if let Some(ref win) = inner.candidate_win {
                        if candidates_for_cb.is_empty() {
                            win.hide();
                        } else {
                            win.update_and_show(
                                &candidates_for_cb,
                                selected_for_cb,
                                live_for_cb,
                                anchor,
                                ui,
                            );
                        }
                    }
                }),
            );
            // TF_ES_ASYNCDONTCARE executes synchronously when lock is free and queues cleanly
            // if an app (Chromium/Electron/WinUI 3) is mid-edit instead of failing TF_E_SYNCHRONOUS.
            let res = unsafe {
                ctx.RequestEditSession(client_id, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
            };
            if let Err(ref e) = res {
                debug_log(&format!("RequestEditSession failed: {e:?}"));
            }
        } else {
            let inner = self.inner.borrow();
            if let Some(ref win) = inner.candidate_win {
                win.hide();
            }
        }
    }

    fn handle_langbar_action(&self, action_id: u32) {
        match action_id {
            MENU_ID_SETTINGS => launch_settings_with_args(""),
            MENU_ID_REGISTER_WORD => launch_settings_with_args("--register"),
            MENU_ID_USER_DICT => launch_settings_with_args("--page dict"),
            MENU_ID_LEARNING => launch_settings_with_args("--page learning"),
            MENU_ID_DIAGNOSTICS => launch_settings_with_args("--page diagnostics"),
            MENU_ID_RELOAD => {
                let st = {
                    let mut inner = self.inner.borrow_mut();
                    let sid = inner.session_id.clone();
                    inner.client.send_reload_status(&sid)
                };
                if let Some(st) = st {
                    if st.ok && st.has_ui_fields {
                        self.inner.borrow_mut().ui_appearance = st.ui;
                    }
                } else {
                    self.inner.borrow_mut().ui_appearance = UiAppearance::load_from_config_file();
                }
            }
            MENU_ID_HIRAGANA | MENU_ID_DIRECT | MENU_ID_TOGGLE_LIVE => {
                let key = match action_id {
                    MENU_ID_HIRAGANA => "SetHiragana",
                    MENU_ID_DIRECT => "SetDirect",
                    _ => "ToggleLive",
                };
                let resp = {
                    let mut inner = self.inner.borrow_mut();
                    let sid = inner.session_id.clone();
                    inner.client.send_special(&sid, key)
                };
                if let Some(resp) = resp {
                    self.apply_daemon_response(None, &resp);
                }
            }
            _ => {}
        }
    }

    fn handle_candidate_select(&self, index: usize) {
        let resp = {
            let mut inner = self.inner.borrow_mut();
            let sid = inner.session_id.clone();
            inner.client.send_select(&sid, index)
        };
        if let Some(resp) = resp {
            self.apply_daemon_response(None, &resp);
        }
    }

    fn handle_candidate_scroll(&self, delta: i32) {
        let key = if delta > 0 { "Down" } else { "Up" };
        let resp = {
            let mut inner = self.inner.borrow_mut();
            let sid = inner.session_id.clone();
            inner.client.send_special(&sid, key)
        };
        if let Some(resp) = resp {
            self.apply_daemon_response(None, &resp);
        }
    }

    fn reset_active_session(&self) {
        let (comp, ctx, client_id) = {
            let mut inner = self.inner.borrow_mut();
            inner.mirror.has_preedit = false;
            inner.mirror.in_conversion = false;
            inner.mirror.just_committed = false;
            let sid = inner.session_id.clone();
            let _ = inner.client.send_reset(&sid);
            if let Some(ref win) = inner.candidate_win {
                win.hide();
            }
            (
                inner.composition.take(),
                inner.focused_context.clone(),
                inner.client_id,
            )
        };
        if let (Some(comp), Some(ctx)) = (comp, ctx) {
            let session = EndCompositionEditSession::new(ctx.clone(), comp, true);
            let _ = unsafe {
                ctx.RequestEditSession(client_id, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
            };
        }
    }
}

impl ITfTextInputProcessor_Impl for KotohaTextService_Impl {
    fn Activate(&self, ptim: Option<&ITfThreadMgr>, tid: u32) -> Result<()> {
        self.ActivateEx(ptim, tid, 0)
    }

    fn Deactivate(&self) -> Result<()> {
        self.reset_active_session();

        let (tm, client_id, cookie, langbar) = {
            let mut inner = self.inner.borrow_mut();
            inner.candidate_win = None;
            inner.mode_hud = None;
            inner.focused_context = None;
            inner.client.close();
            (
                inner.thread_mgr.take(),
                inner.client_id,
                std::mem::replace(&mut inner.thread_mgr_sink_cookie, TF_INVALID_COOKIE),
                inner.langbar_btn.take(),
            )
        };

        if let Some(tm) = tm {
            unsafe {
                if cookie != TF_INVALID_COOKIE {
                    if let Ok(source) = tm.cast::<ITfSource>() {
                        let _ = source.UnadviseSink(cookie);
                    }
                }
                if let Ok(ks) = tm.cast::<ITfKeystrokeMgr>() {
                    let _ = ks.UnadviseKeyEventSink(client_id);
                    let alt_tilde = TF_PRESERVEDKEY {
                        uVKey: VK_OEM_3.0 as u32,
                        uModifiers: TF_MOD_ALT,
                    };
                    let ctrl_space = TF_PRESERVEDKEY {
                        uVKey: VK_SPACE.0 as u32,
                        uModifiers: TF_MOD_CONTROL,
                    };
                    let ctrl_l = TF_PRESERVEDKEY {
                        uVKey: b'L' as u32,
                        uModifiers: TF_MOD_CONTROL,
                    };
                    let _ = ks.UnpreserveKey(&GUID_KOTOHA_PRESERVED_ALT_TILDE, &alt_tilde);
                    let _ = ks.UnpreserveKey(&GUID_KOTOHA_PRESERVED_CTRL_SPACE, &ctrl_space);
                    let _ = ks.UnpreserveKey(&GUID_KOTOHA_PRESERVED_CTRL_L, &ctrl_l);
                }
                if let (Some(btn), Ok(lbm)) = (langbar, tm.cast::<ITfLangBarItemMgr>()) {
                    let item: ITfLangBarItem = btn.to_interface();
                    let _ = lbm.RemoveItem(&item);
                }
            }
        }
        Ok(())
    }
}

impl ITfTextInputProcessorEx_Impl for KotohaTextService_Impl {
    fn ActivateEx(&self, ptim: Option<&ITfThreadMgr>, tid: u32, _dwflags: u32) -> Result<()> {
        debug_log(&format!("ActivateEx tid={tid} flags=0x{_dwflags:X}"));
        let Some(tm) = ptim else {
            return Err(Error::from(E_INVALIDARG));
        };

        // 1. Register display attribute GUID atoms with ITfCategoryMgr.
        let mut atoms = DisplayAttrAtoms::default();
        unsafe {
            if let Ok(cat_mgr) =
                CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)
            {
                atoms.input = cat_mgr.RegisterGUID(&GUID_KOTOHA_ATTR_INPUT).unwrap_or(0);
                atoms.target_converted = cat_mgr
                    .RegisterGUID(&GUID_KOTOHA_ATTR_TARGET_CONVERTED)
                    .unwrap_or(0);
                atoms.converted = cat_mgr
                    .RegisterGUID(&GUID_KOTOHA_ATTR_CONVERTED)
                    .unwrap_or(0);
            }
        }

        // 2. Store thread manager & client id.
        {
            let mut inner = self.inner.borrow_mut();
            inner.thread_mgr = Some(tm.clone());
            inner.client_id = tid;
            inner.atoms = atoms;
        }

        // 3. Advise ITfThreadMgrEventSink.
        if let Ok(source) = tm.cast::<ITfSource>() {
            let sink_unk: windows_core::IUnknown = self.to_interface();
            if let Ok(cookie) = unsafe { source.AdviseSink(&ITfThreadMgrEventSink::IID, &sink_unk) }
            {
                self.inner.borrow_mut().thread_mgr_sink_cookie = cookie;
            }
        }

        // 4. Advise ITfKeyEventSink & preserve toggle shortcuts.
        if let Ok(ks) = tm.cast::<ITfKeystrokeMgr>() {
            let key_sink: ITfKeyEventSink = self.to_interface();
            unsafe {
                let _ = ks.AdviseKeyEventSink(tid, &key_sink, true);

                let alt_tilde = TF_PRESERVEDKEY {
                    uVKey: VK_OEM_3.0 as u32,
                    uModifiers: TF_MOD_ALT,
                };
                let desc1: Vec<u16> = "Kotoha Toggle Mode (Alt+~)".encode_utf16().collect();
                let _ = ks.PreserveKey(tid, &GUID_KOTOHA_PRESERVED_ALT_TILDE, &alt_tilde, &desc1);

                let ctrl_space = TF_PRESERVEDKEY {
                    uVKey: VK_SPACE.0 as u32,
                    uModifiers: TF_MOD_CONTROL,
                };
                let desc2: Vec<u16> = "Kotoha Toggle Mode (Ctrl+Space)".encode_utf16().collect();
                let _ = ks.PreserveKey(tid, &GUID_KOTOHA_PRESERVED_CTRL_SPACE, &ctrl_space, &desc2);

                let ctrl_l = TF_PRESERVEDKEY {
                    uVKey: b'L' as u32,
                    uModifiers: TF_MOD_CONTROL,
                };
                let desc3: Vec<u16> = "Kotoha Live Conversion (Ctrl+L)".encode_utf16().collect();
                let _ = ks.PreserveKey(tid, &GUID_KOTOHA_PRESERVED_CTRL_L, &ctrl_l, &desc3);
            }
        }

        // 5. Create floating candidate popup window + transient mode HUD.
        let this_select: ComObject<KotohaTextService> = self.to_object();
        let this_scroll: ComObject<KotohaTextService> = self.to_object();
        let cand_win = CandidateWindow::create(
            dll_hinstance(),
            Rc::new(move |idx| this_select.handle_candidate_select(idx)),
            Rc::new(move |delta| this_scroll.handle_candidate_scroll(delta)),
        );
        let mode_hud = ModeIndicatorWindow::create(dll_hinstance());

        // 6. Register Windows taskbar Input Mode indicator (`あ` / `A`).
        let this_lbi: ComObject<KotohaTextService> = self.to_object();
        let btn = ComObject::new(KotohaLangBarButton::new(
            false,
            true,
            Rc::new(move |id| this_lbi.handle_langbar_action(id)),
        ));
        if let Ok(lbm) = tm.cast::<ITfLangBarItemMgr>() {
            let item: ITfLangBarItem = btn.to_interface();
            unsafe {
                let _ = lbm.AddItem(&item);
            }
        }

        // 7. Capture current focus context if already focused, and sync status + UI prefs from daemon.
        let initial_ctx = unsafe {
            tm.GetFocus()
                .ok()
                .and_then(|doc| doc.GetTop().ok())
        };
        let status = {
            let mut inner = self.inner.borrow_mut();
            inner.candidate_win = cand_win;
            inner.mode_hud = mode_hud;
            inner.langbar_btn = Some(btn.clone());
            inner.focused_context = initial_ctx;
            inner.last_ui_sync = Instant::now();
            let sid = inner.session_id.clone();
            inner.client.send_detailed_status(&sid)
        };
        if let Some(st) = status {
            if st.ok {
                let mut inner = self.inner.borrow_mut();
                inner.mirror.direct = st.direct;
                inner.mirror.live = st.live;
                if st.has_ui_fields {
                    inner.ui_appearance = st.ui;
                }
                drop(inner);
                btn.set_state(st.direct, st.live);
                sync_compartments(tm, tid, st.direct);
            }
        } else {
            sync_compartments(tm, tid, false);
        }

        Ok(())
    }
}

impl ITfThreadMgrEventSink_Impl for KotohaTextService_Impl {
    fn OnInitDocumentMgr(&self, _pdim: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnUninitDocumentMgr(&self, _pdim: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(
        &self,
        pdimfocus: Option<&ITfDocumentMgr>,
        _pdimprevfocus: Option<&ITfDocumentMgr>,
    ) -> Result<()> {
        let new_ctx = pdimfocus.and_then(|d| unsafe { d.GetTop().ok() });
        let had_preedit = self.inner.borrow().mirror.has_preedit;
        if had_preedit {
            self.reset_active_session();
        }
        self.inner.borrow_mut().focused_context = new_ctx;
        if pdimfocus.is_some() {
            self.refresh_ui_appearance(false);
        }
        Ok(())
    }

    fn OnPushContext(&self, pic: Option<&ITfContext>) -> Result<()> {
        if let Some(ctx) = pic {
            self.inner.borrow_mut().focused_context = Some(ctx.clone());
        }
        Ok(())
    }

    fn OnPopContext(&self, _pic: Option<&ITfContext>) -> Result<()> {
        Ok(())
    }
}

impl ITfKeyEventSink_Impl for KotohaTextService_Impl {
    fn OnSetFocus(&self, fforeground: BOOL) -> Result<()> {
        if !fforeground.as_bool() {
            let inner = self.inner.borrow();
            if let Some(ref win) = inner.candidate_win {
                win.hide();
            }
            if let Some(ref hud) = inner.mode_hud {
                hud.hide();
            }
        } else {
            self.refresh_ui_appearance(false);
        }
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        _pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        let vk = (wparam.0 & 0xFFFF) as u16;
        let mods = current_modifiers();
        let ch = vk_to_char(vk, lparam, mods);
        let state = self.inner.borrow().mirror;

        // Post-commit Backspace detection: notify daemon cleanly without blocking app deletion.
        if !state.direct
            && !state.has_preedit
            && state.just_committed
            && vk == VK_BACK.0
            && !mods.ctrl
            && !mods.alt
        {
            let mut inner = self.inner.borrow_mut();
            inner.mirror.just_committed = false;
            let sid = inner.session_id.clone();
            let _ = inner.client.send_special(&sid, "Backspace");
            return Ok(BOOL(0));
        }

        let action = classify_key(vk, mods, state, ch);
        Ok(BOOL(i32::from(action != KeyAction::Pass)))
    }

    fn OnTestKeyUp(
        &self,
        _pic: Option<&ITfContext>,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        Ok(BOOL(0))
    }

    fn OnKeyDown(
        &self,
        pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        let vk = (wparam.0 & 0xFFFF) as u16;
        let mods = current_modifiers();
        let ch = vk_to_char(vk, lparam, mods);
        let state = self.inner.borrow().mirror;
        let action = classify_key(vk, mods, state, ch);
        debug_log(&format!(
            "OnKeyDown vk=0x{vk:02X} ch={ch:?} direct={} preedit={} action={action:?}",
            state.direct, state.has_preedit
        ));

        if action == KeyAction::Pass {
            return Ok(BOOL(0));
        }

        // Refresh surrounding text when starting a new composition or triggering Ctrl+R reconvert.
        if let Some(ctx) = pic {
            self.inner.borrow_mut().focused_context = Some(ctx.clone());
            if !state.has_preedit
                && matches!(action, KeyAction::Char(_) | KeyAction::Special("Reconvert"))
            {
                self.sync_surrounding_text(ctx);
            }
        }

        let resp = {
            let mut inner = self.inner.borrow_mut();
            let sid = inner.session_id.clone();
            match action {
                KeyAction::Char(c) => inner.client.send_key(&sid, c),
                KeyAction::Special(name) => inner.client.send_special(&sid, name),
                KeyAction::Pass => None,
            }
        };

        if let Some(resp) = resp {
            self.apply_daemon_response(pic, &resp);
            Ok(BOOL(i32::from(resp.consumed)))
        } else {
            // Daemon unreachable: never eat keystrokes so typing still works!
            Ok(BOOL(0))
        }
    }

    fn OnKeyUp(
        &self,
        _pic: Option<&ITfContext>,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        Ok(BOOL(0))
    }

    fn OnPreservedKey(&self, pic: Option<&ITfContext>, rguid: *const GUID) -> Result<BOOL> {
        if rguid.is_null() {
            return Ok(BOOL(0));
        }
        let guid = unsafe { *rguid };
        let key = if guid == GUID_KOTOHA_PRESERVED_ALT_TILDE
            || guid == GUID_KOTOHA_PRESERVED_CTRL_SPACE
        {
            "ToggleMode"
        } else if guid == GUID_KOTOHA_PRESERVED_CTRL_L {
            "ToggleLive"
        } else {
            return Ok(BOOL(0));
        };

        let resp = {
            let mut inner = self.inner.borrow_mut();
            let sid = inner.session_id.clone();
            inner.client.send_special(&sid, key)
        };
        if let Some(resp) = resp {
            self.apply_daemon_response(pic, &resp);
            Ok(BOOL(1))
        } else {
            Ok(BOOL(0))
        }
    }
}

impl ITfCompositionSink_Impl for KotohaTextService_Impl {
    fn OnCompositionTerminated(
        &self,
        _ecwrite: u32,
        _pcomposition: Option<&ITfComposition>,
    ) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.composition = None;
        inner.mirror.has_preedit = false;
        inner.mirror.in_conversion = false;
        let sid = inner.session_id.clone();
        let _ = inner.client.send_reset(&sid);
        if let Some(ref win) = inner.candidate_win {
            win.hide();
        }
        Ok(())
    }
}

impl ITfDisplayAttributeProvider_Impl for KotohaTextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(KotohaEnumDisplayAttributeInfo::new())
    }

    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        if guid.is_null() {
            return Err(Error::from(E_INVALIDARG));
        }
        let g = unsafe { *guid };
        get_display_attribute_info(&g)
    }
}
