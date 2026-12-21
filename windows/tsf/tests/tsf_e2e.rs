//! End-to-end integration test driving `KotohaTextService` inside Windows' real `msctf.dll`
//! (`CLSID_TF_ThreadMgr` + `ITfDocumentMgr` + `ITfContext`) over a real Windows Named Pipe.
//!
//! Verifies that typing romaji keys (`k`, `a`), pressing `Space` to convert, and pressing `Enter`
//! to commit actually writes Japanese text (`か` -> `蚊`) into a real Windows TSF `ITfContext`!

#![cfg(windows)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::thread;

use kotoha_tsf::text_service::KotohaTextService;
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_SPACE};
use windows::Win32::UI::TextServices::{
    CLSID_TF_ThreadMgr, ITfContext, ITfEditSession, ITfEditSession_Impl, ITfKeyEventSink,
    ITfTextInputProcessorEx, ITfThreadMgr, TF_ANCHOR_END, TF_ANCHOR_START, TF_ES_READ, TF_ES_SYNC,
};
use windows_core::{Interface, PCWSTR, Result, implement};

#[implement(ITfEditSession)]
struct ReadAllTextSession {
    ctx: ITfContext,
    out: Rc<RefCell<String>>,
}

impl ITfEditSession_Impl for ReadAllTextSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        unsafe {
            let range = self.ctx.GetStart(ec)?;
            let end_range = self.ctx.GetEnd(ec)?;
            let _ = range.ShiftEndToRange(ec, &end_range, TF_ANCHOR_END);
            let mut buf = vec![0u16; 256];
            let mut got = 0u32;
            range.GetText(ec, 0, &mut buf, &mut got)?;
            buf.truncate(got as usize);
            *self.out.borrow_mut() = String::from_utf16_lossy(&buf);
            let _ = TF_ANCHOR_START;
        }
        Ok(())
    }
}

fn read_context_text(ctx: &ITfContext, tid: u32) -> String {
    let out = Rc::new(RefCell::new(String::new()));
    let session: ITfEditSession = ReadAllTextSession {
        ctx: ctx.clone(),
        out: Rc::clone(&out),
    }
    .into();
    let _ = unsafe { ctx.RequestEditSession(tid, &session, TF_ES_SYNC | TF_ES_READ) };
    out.borrow().clone()
}

fn spawn_mock_daemon_pipe(pipe_name: String) -> (thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                65536,
                65536,
                5000,
                None,
            )
        };
        assert!(h != INVALID_HANDLE_VALUE && !h.is_invalid());
        let _ = ready_tx.send(());
        let _ = unsafe { ConnectNamedPipe(h, None) };

        let mut buf = Vec::<u8>::new();
        let mut tmp = [0u8; 4096];
        loop {
            let mut n = 0u32;
            let ok = unsafe { ReadFile(h, Some(&mut tmp), Some(&mut n), None) };
            if ok.is_err() || n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n as usize]);
            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                let lower = line.to_ascii_lowercase();
                let reply = if lower.contains("\"op\":\"status\"") {
                    "{\"ok\":true,\"direct\":false,\"live\":true}\n"
                } else if lower.contains("\"op\":\"surrounding\"") {
                    "{\"ok\":true}\n"
                } else if lower.contains("\"op\":\"reset\"") {
                    "{\"ok\":true,\"consumed\":false,\"direct\":false,\"live\":true,\"preedit\":\"\",\"cursor\":0,\"focus_start\":0,\"focus_end\":0,\"delete_offset\":0,\"delete_chars\":0,\"commit\":null,\"candidates\":[],\"selected\":0}\n"
                } else if lower.contains("\"char\":\"k\"") {
                    "{\"ok\":true,\"consumed\":true,\"direct\":false,\"live\":true,\"preedit\":\"k\",\"cursor\":1,\"focus_start\":0,\"focus_end\":0,\"delete_offset\":0,\"delete_chars\":0,\"commit\":null,\"candidates\":[],\"selected\":0}\n"
                } else if lower.contains("\"char\":\"a\"") {
                    "{\"ok\":true,\"consumed\":true,\"direct\":false,\"live\":true,\"preedit\":\"か\",\"cursor\":1,\"focus_start\":0,\"focus_end\":0,\"delete_offset\":0,\"delete_chars\":0,\"commit\":null,\"candidates\":[],\"selected\":0}\n"
                } else if lower.contains("\"key\":\"space\"") {
                    "{\"ok\":true,\"consumed\":true,\"direct\":false,\"live\":true,\"preedit\":\"蚊\",\"cursor\":1,\"focus_start\":0,\"focus_end\":1,\"delete_offset\":0,\"delete_chars\":0,\"commit\":null,\"candidates\":[\"蚊\",\"可\",\"化\"],\"selected\":0}\n"
                } else if lower.contains("\"key\":\"enter\"") {
                    "{\"ok\":true,\"consumed\":true,\"direct\":false,\"live\":true,\"preedit\":\"\",\"cursor\":0,\"focus_start\":0,\"focus_end\":0,\"delete_offset\":0,\"delete_chars\":0,\"commit\":\"蚊\",\"candidates\":[],\"selected\":0}\n"
                } else {
                    "{\"ok\":true,\"consumed\":false,\"direct\":false,\"live\":true,\"preedit\":\"\",\"cursor\":0,\"focus_start\":0,\"focus_end\":0,\"delete_offset\":0,\"delete_chars\":0,\"commit\":null,\"candidates\":[],\"selected\":0}\n"
                };
                let mut written = 0u32;
                let _ = unsafe { WriteFile(h, Some(reply.as_bytes()), Some(&mut written), None) };
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(h);
            let _ = CloseHandle(h);
        }
    });
    (handle, ready_rx)
}

#[test]
fn real_msctf_context_receives_japanese_composition_and_commit() {
    let pipe_name = format!(r"\\.\pipe\kotoha-tsf-e2e-{}", std::process::id());
    let (server, ready_rx) = spawn_mock_daemon_pipe(pipe_name.clone());
    ready_rx.recv().expect("mock pipe ready");

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let tm: ITfThreadMgr =
            CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).expect("ThreadMgr");
        let tid = tm.Activate().expect("ThreadMgr::Activate");
        let doc = tm.CreateDocumentMgr().expect("CreateDocumentMgr");
        let mut edit_cookie = 0u32;
        let mut ctx_opt: Option<ITfContext> = None;
        doc.CreateContext(tid, 0, None, &mut ctx_opt, &mut edit_cookie)
            .expect("CreateContext with default msctf text store");
        let ctx = ctx_opt.expect("ITfContext created");
        doc.Push(&ctx).expect("Push context");
        tm.SetFocus(&doc).expect("SetFocus");

        let tip: ITfTextInputProcessorEx = KotohaTextService::new_with_pipe(&pipe_name).into();
        let key_sink: ITfKeyEventSink = tip.cast().expect("QI ITfKeyEventSink");
        tip.ActivateEx(&tm, tid, 0).expect("ActivateEx");

        // Type 'k' -> preedit "k"
        let eaten = key_sink
            .OnTestKeyDown(&ctx, WPARAM(b'K' as usize), LPARAM(0))
            .expect("OnTestKeyDown K");
        assert!(eaten.as_bool(), "'k' must be eaten in Hiragana mode");
        let handled = key_sink
            .OnKeyDown(&ctx, WPARAM(b'K' as usize), LPARAM(0))
            .expect("OnKeyDown K");
        assert!(handled.as_bool());
        assert_eq!(read_context_text(&ctx, tid), "k");

        // Type 'a' -> preedit "か"
        let eaten = key_sink
            .OnTestKeyDown(&ctx, WPARAM(b'A' as usize), LPARAM(0))
            .expect("OnTestKeyDown A");
        assert!(eaten.as_bool());
        let handled = key_sink
            .OnKeyDown(&ctx, WPARAM(b'A' as usize), LPARAM(0))
            .expect("OnKeyDown A");
        assert!(handled.as_bool());
        assert_eq!(read_context_text(&ctx, tid), "か");

        // Press Space -> conversion preedit "蚊"
        let eaten = key_sink
            .OnTestKeyDown(&ctx, WPARAM(VK_SPACE.0 as usize), LPARAM(0))
            .expect("OnTestKeyDown Space");
        assert!(eaten.as_bool());
        let handled = key_sink
            .OnKeyDown(&ctx, WPARAM(VK_SPACE.0 as usize), LPARAM(0))
            .expect("OnKeyDown Space");
        assert!(handled.as_bool());
        assert_eq!(read_context_text(&ctx, tid), "蚊");

        // Press Enter -> commit "蚊" and end composition
        let eaten = key_sink
            .OnTestKeyDown(&ctx, WPARAM(VK_RETURN.0 as usize), LPARAM(0))
            .expect("OnTestKeyDown Enter");
        assert!(eaten.as_bool());
        let handled = key_sink
            .OnKeyDown(&ctx, WPARAM(VK_RETURN.0 as usize), LPARAM(0))
            .expect("OnKeyDown Enter");
        assert!(handled.as_bool());
        assert_eq!(read_context_text(&ctx, tid), "蚊");

        tip.Deactivate().expect("Deactivate");
        let _ = doc.Pop(0);
        let _ = tm.Deactivate();
        CoUninitialize();
    }

    let _ = server.join();
    let _unused: Option<*mut c_void> = None;
}
