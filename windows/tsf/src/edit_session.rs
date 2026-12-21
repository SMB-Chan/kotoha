//! Synchronous `ITfEditSession` implementations for Kotoha TSF IME.
//!
//! All text store reads/writes occur inside `DoEditSession(ec)`:
//! 1. `ReadSurroundingEditSession`: reads surrounding text & selection offsets for context-aware
//!    Zenz v3.2 neural conversion and `Ctrl+R` reconversion.
//! 2. `ApplyResponseEditSession`: atomically applies `delete_surrounding`, `commit`, inline
//!    `preedit` + display attribute underlines + caret position, and captures caret screen rect.
//! 3. `EndCompositionEditSession`: cleanly commits or cancels active composition on reset/blur.

use std::cell::RefCell;
use std::rc::Rc;

use windows::Win32::Foundation::{BOOL, RECT};
use windows::Win32::UI::TextServices::{
    GUID_PROP_ATTRIBUTE, INSERT_TEXT_AT_SELECTION_FLAGS, ITfComposition, ITfCompositionSink,
    ITfContext, ITfContextComposition, ITfEditSession, ITfEditSession_Impl, ITfInsertAtSelection,
    ITfRange, TF_AE_END, TF_ANCHOR_END, TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_IAS_QUERYONLY,
    TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows_core::{Interface, Result, VARIANT, implement};

use crate::client::{EngineResponse, debug_log};
use crate::keymap::{char_idx_to_utf16, utf16_offset_to_utf8_byte};

#[derive(Clone, Copy, Default)]
pub struct DisplayAttrAtoms {
    pub input: u32,
    pub target_converted: u32,
    pub converted: u32,
}

#[derive(Default, Clone)]
pub struct SurroundingSnapshot {
    pub text: String,
    pub cursor_byte: usize,
    pub anchor_byte: usize,
}

#[implement(ITfEditSession)]
pub struct ReadSurroundingEditSession {
    context: ITfContext,
    out: Rc<RefCell<Option<SurroundingSnapshot>>>,
}

impl ReadSurroundingEditSession {
    pub fn new(
        context: ITfContext,
        out: Rc<RefCell<Option<SurroundingSnapshot>>>,
    ) -> ITfEditSession {
        Self { context, out }.into()
    }
}

impl ITfEditSession_Impl for ReadSurroundingEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let mut sel = [TF_SELECTION::default()];
        let mut fetched = 0u32;
        unsafe {
            if self
                .context
                .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)
                .is_err()
                || fetched == 0
            {
                return Ok(());
            }
        }
        let Some(sel_range) = (unsafe { std::mem::ManuallyDrop::take(&mut sel[0].range) }) else {
            return Ok(());
        };

        // Read selected text first (if any).
        let sel_u16 = read_range_utf16(&sel_range, ec, 128);

        // Read up to 120 UTF-16 chars to the left of selection start.
        let left_u16 = unsafe {
            if let Ok(r_left) = sel_range.Clone() {
                let _ = r_left.Collapse(ec, TF_ANCHOR_START);
                let mut shifted = 0i32;
                let _ = r_left.ShiftStart(ec, -120, &mut shifted, std::ptr::null());
                read_range_utf16(&r_left, ec, 128)
            } else {
                Vec::new()
            }
        };

        // Read up to 60 UTF-16 chars to the right of selection end.
        let right_u16 = unsafe {
            if let Ok(r_right) = sel_range.Clone() {
                let _ = r_right.Collapse(ec, TF_ANCHOR_END);
                let mut shifted = 0i32;
                let _ = r_right.ShiftEnd(ec, 60, &mut shifted, std::ptr::null());
                read_range_utf16(&r_right, ec, 64)
            } else {
                Vec::new()
            }
        };

        let mut combined_u16 = Vec::with_capacity(left_u16.len() + sel_u16.len() + right_u16.len());
        combined_u16.extend_from_slice(&left_u16);
        combined_u16.extend_from_slice(&sel_u16);
        combined_u16.extend_from_slice(&right_u16);

        let full_text = String::from_utf16_lossy(&combined_u16);
        let anchor_u16 = left_u16.len();
        let cursor_u16 = left_u16.len() + sel_u16.len();
        let anchor_byte = utf16_offset_to_utf8_byte(&full_text, anchor_u16);
        let cursor_byte = utf16_offset_to_utf8_byte(&full_text, cursor_u16);

        *self.out.borrow_mut() = Some(SurroundingSnapshot {
            text: full_text,
            cursor_byte,
            anchor_byte,
        });
        Ok(())
    }
}

fn read_range_utf16(range: &ITfRange, ec: u32, max_chars: usize) -> Vec<u16> {
    let mut buf = vec![0u16; max_chars];
    let mut got = 0u32;
    unsafe {
        if range.GetText(ec, 0, &mut buf, &mut got).is_ok() {
            buf.truncate((got as usize).min(buf.len()));
            buf
        } else {
            Vec::new()
        }
    }
}

pub type OnEditComplete = Box<dyn Fn(Option<ITfComposition>, Option<RECT>)>;

#[implement(ITfEditSession)]
pub struct ApplyResponseEditSession {
    context: ITfContext,
    sink: ITfCompositionSink,
    atoms: DisplayAttrAtoms,
    response: EngineResponse,
    existing_composition: Option<ITfComposition>,
    on_complete: OnEditComplete,
}

impl ApplyResponseEditSession {
    pub fn new(
        context: ITfContext,
        sink: ITfCompositionSink,
        atoms: DisplayAttrAtoms,
        response: EngineResponse,
        existing_composition: Option<ITfComposition>,
        on_complete: OnEditComplete,
    ) -> ITfEditSession {
        Self {
            context,
            sink,
            atoms,
            response,
            existing_composition,
            on_complete,
        }
        .into()
    }
}

impl ITfEditSession_Impl for ApplyResponseEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let mut comp = self.existing_composition.clone();

        // 1. Optional surrounding text deletion (for `Ctrl+R` reconversion).
        if self.response.delete_chars > 0 {
            if let Some(c) = comp.take() {
                unsafe {
                    if let Ok(r) = c.GetRange() {
                        clear_display_attr(&self.context, ec, &r);
                        let _ = r.SetText(ec, 0, &[]);
                    }
                    let _ = c.EndComposition(ec);
                }
            }
            delete_surrounding_chars(
                &self.context,
                ec,
                self.response.delete_offset,
                self.response.delete_chars,
            );
        }

        // 2. Commit text if present.
        if let Some(ref commit_str) = self.response.commit {
            let commit_u16: Vec<u16> = commit_str.encode_utf16().collect();
            if let Some(c) = comp.take() {
                unsafe {
                    if let Ok(r) = c.GetRange() {
                        clear_display_attr(&self.context, ec, &r);
                        let _ = r.SetText(ec, 0, &commit_u16);
                        let _ = r.Collapse(ec, TF_ANCHOR_END);
                        set_caret_range(&self.context, ec, &r);
                    }
                    let _ = c.EndComposition(ec);
                }
            } else if !commit_u16.is_empty() {
                insert_text_at_selection(&self.context, ec, &commit_u16);
            }
        }

        // 3. Update or end inline preedit composition.
        let mut caret_rect: Option<RECT> = None;
        if !self.response.preedit.is_empty() {
            let preedit_u16: Vec<u16> = self.response.preedit.encode_utf16().collect();
            if comp.is_none() {
                comp = start_new_composition(&self.context, &self.sink, ec);
                if comp.is_none() {
                    debug_log("start_new_composition returned None");
                }
            }
            if let Some(ref active_comp) = comp {
                if let Ok(range) = unsafe { active_comp.GetRange() } {
                    let set_res = unsafe { range.SetText(ec, 0, &preedit_u16) };
                    if let Err(ref e) = set_res {
                        debug_log(&format!("range.SetText failed: {e:?}"));
                    } else {
                        // Ensure the composition span explicitly expands to bound the new text.
                        unsafe {
                            let _ = active_comp.ShiftEnd(ec, &range);
                        }
                    }

                    // Apply display attributes: dotted for composing, bold+thin for conversion clauses.
                    let total_u16 = preedit_u16.len() as i32;
                    let has_focus = self.response.focus_end > self.response.focus_start
                        && self.response.focus_end <= self.response.preedit.chars().count();
                    let in_conversion = !self.response.candidates.is_empty();

                    if has_focus {
                        let fs = char_idx_to_utf16(&self.response.preedit, self.response.focus_start);
                        let fe = char_idx_to_utf16(&self.response.preedit, self.response.focus_end);
                        if fs > 0 {
                            apply_attr_slice(
                                &self.context,
                                ec,
                                &range,
                                0,
                                fs,
                                self.atoms.converted,
                            );
                        }
                        if fe > fs {
                            apply_attr_slice(
                                &self.context,
                                ec,
                                &range,
                                fs,
                                fe,
                                self.atoms.target_converted,
                            );
                        }
                        if fe < total_u16 {
                            apply_attr_slice(
                                &self.context,
                                ec,
                                &range,
                                fe,
                                total_u16,
                                self.atoms.converted,
                            );
                        }
                    } else if in_conversion {
                        apply_attr_slice(
                            &self.context,
                            ec,
                            &range,
                            0,
                            total_u16,
                            self.atoms.target_converted,
                        );
                    } else {
                        apply_attr_slice(
                            &self.context,
                            ec,
                            &range,
                            0,
                            total_u16,
                            self.atoms.input,
                        );
                    }

                    // Position caret inside preedit.
                    let caret_u16 = char_idx_to_utf16(&self.response.preedit, self.response.cursor)
                        .clamp(0, total_u16);
                    if let Ok(caret_range) = unsafe { range.Clone() } {
                        unsafe {
                            let _ = caret_range.Collapse(ec, TF_ANCHOR_START);
                            if caret_u16 > 0 {
                                let mut shifted = 0i32;
                                let _ = caret_range.ShiftEnd(
                                    ec,
                                    caret_u16,
                                    &mut shifted,
                                    std::ptr::null(),
                                );
                                let _ = caret_range.Collapse(ec, TF_ANCHOR_END);
                            }
                        }
                        set_caret_range(&self.context, ec, &caret_range);
                    }

                    // Query bounding box of focused clause (or whole preedit) for candidate popup.
                    if let Ok(view) = unsafe { self.context.GetActiveView() } {
                        let mut rc = RECT::default();
                        let mut clipped = BOOL(0);
                        let query_range = if has_focus {
                            let fs =
                                char_idx_to_utf16(&self.response.preedit, self.response.focus_start);
                            let fe =
                                char_idx_to_utf16(&self.response.preedit, self.response.focus_end);
                            subrange(&range, ec, fs, fe).unwrap_or_else(|| range.clone())
                        } else {
                            range.clone()
                        };
                        if unsafe { view.GetTextExt(ec, &query_range, &mut rc, &mut clipped) }
                            .is_ok()
                            && (rc.right > rc.left || rc.bottom > rc.top)
                        {
                            caret_rect = Some(rc);
                        }
                    }
                }
            }
        } else if let Some(c) = comp.take() {
            unsafe {
                if let Ok(r) = c.GetRange() {
                    clear_display_attr(&self.context, ec, &r);
                    let _ = r.SetText(ec, 0, &[]);
                }
                let _ = c.EndComposition(ec);
            }
        }

        (self.on_complete)(comp, caret_rect);
        Ok(())
    }
}

#[implement(ITfEditSession)]
pub struct EndCompositionEditSession {
    context: ITfContext,
    composition: ITfComposition,
    clear_text: bool,
}

impl EndCompositionEditSession {
    pub fn new(
        context: ITfContext,
        composition: ITfComposition,
        clear_text: bool,
    ) -> ITfEditSession {
        Self {
            context,
            composition,
            clear_text,
        }
        .into()
    }
}

impl ITfEditSession_Impl for EndCompositionEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        unsafe {
            if let Ok(r) = self.composition.GetRange() {
                clear_display_attr(&self.context, ec, &r);
                if self.clear_text {
                    let _ = r.SetText(ec, 0, &[]);
                }
            }
            let _ = self.composition.EndComposition(ec);
        }
        Ok(())
    }
}

fn get_selection_range(context: &ITfContext, ec: u32) -> Option<ITfRange> {
    let mut sel = [TF_SELECTION::default()];
    let mut fetched = 0u32;
    unsafe {
        if context
            .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)
            .is_ok()
            && fetched > 0
        {
            return std::mem::ManuallyDrop::take(&mut sel[0].range);
        }
    }
    None
}

fn insert_text_at_selection(context: &ITfContext, ec: u32, text_u16: &[u16]) {
    if let Ok(inserter) = context.cast::<ITfInsertAtSelection>() {
        // Flag 0 inserts text AND returns the resulting ITfRange (TF_IAS_NOQUERY is illegal
        // with non-null ppRange and fails with E_INVALIDARG in Windows TSF).
        if let Ok(range) =
            unsafe { inserter.InsertTextAtSelection(ec, INSERT_TEXT_AT_SELECTION_FLAGS(0), text_u16) }
        {
            unsafe {
                let _ = range.Collapse(ec, TF_ANCHOR_END);
            }
            set_caret_range(context, ec, &range);
            return;
        }
    }
    if let Some(range) = get_selection_range(context, ec) {
        unsafe {
            let _ = range.SetText(ec, 0, text_u16);
            let _ = range.Collapse(ec, TF_ANCHOR_END);
        }
        set_caret_range(context, ec, &range);
    }
}

fn start_new_composition(
    context: &ITfContext,
    sink: &ITfCompositionSink,
    ec: u32,
) -> Option<ITfComposition> {
    let comp_ctx: ITfContextComposition = context.cast().ok()?;

    // Preferred TSF pattern: query the insertion range via TF_IAS_QUERYONLY,
    // falling back to the current selection range if an app lacks ITfInsertAtSelection.
    let range = context
        .cast::<ITfInsertAtSelection>()
        .ok()
        .and_then(|inserter| unsafe {
            inserter
                .InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])
                .ok()
        })
        .or_else(|| get_selection_range(context, ec))?;

    match unsafe { comp_ctx.StartComposition(ec, &range, sink) } {
        Ok(c) => Some(c),
        Err(e) => {
            debug_log(&format!("StartComposition failed: {e:?}"));
            None
        }
    }
}

fn set_caret_range(context: &ITfContext, ec: u32, range: &ITfRange) {
    let sel = [TF_SELECTION {
        range: std::mem::ManuallyDrop::new(Some(range.clone())),
        style: TF_SELECTIONSTYLE {
            ase: TF_AE_END,
            fInterimChar: BOOL(0),
        },
    }];
    unsafe {
        let _ = context.SetSelection(ec, &sel);
        // Drop the cloned COM reference stored inside ManuallyDrop.
        let mut sel = sel;
        std::mem::ManuallyDrop::drop(&mut sel[0].range);
    }
}

fn subrange(base: &ITfRange, ec: u32, start_u16: i32, end_u16: i32) -> Option<ITfRange> {
    unsafe {
        let r = base.Clone().ok()?;
        let _ = r.Collapse(ec, TF_ANCHOR_START);
        let mut shifted = 0i32;
        if end_u16 > 0 {
            let _ = r.ShiftEnd(ec, end_u16, &mut shifted, std::ptr::null());
        }
        if start_u16 > 0 {
            let _ = r.ShiftStart(ec, start_u16, &mut shifted, std::ptr::null());
        }
        Some(r)
    }
}

fn apply_attr_slice(
    context: &ITfContext,
    ec: u32,
    base: &ITfRange,
    start_u16: i32,
    end_u16: i32,
    atom: u32,
) {
    if atom == 0 || end_u16 <= start_u16 {
        return;
    }
    let Some(sub) = subrange(base, ec, start_u16, end_u16) else {
        return;
    };
    unsafe {
        if let Ok(prop) = context.GetProperty(&GUID_PROP_ATTRIBUTE) {
            let var = VARIANT::from(atom as i32);
            let _ = prop.SetValue(ec, &sub, &var);
        }
    }
}

fn clear_display_attr(context: &ITfContext, ec: u32, range: &ITfRange) {
    unsafe {
        if let Ok(prop) = context.GetProperty(&GUID_PROP_ATTRIBUTE) {
            let _ = prop.Clear(ec, range);
        }
    }
}

fn delete_surrounding_chars(context: &ITfContext, ec: u32, offset_chars: i32, n_chars: u32) {
    let mut sel = [TF_SELECTION::default()];
    let mut fetched = 0u32;
    unsafe {
        if context
            .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)
            .is_err()
            || fetched == 0
        {
            return;
        }
    }
    let Some(range) = (unsafe { std::mem::ManuallyDrop::take(&mut sel[0].range) }) else {
        return;
    };
    unsafe {
        // If there is an active non-empty selection (e.g. user highlighted a word and pressed Ctrl+R),
        // clearing the selection directly matches `delete_surrounding`.
        let sel_text = read_range_utf16(&range, ec, 128);
        if !sel_text.is_empty() {
            let _ = range.SetText(ec, 0, &[]);
            return;
        }
        // Otherwise shift backwards/forwards relative to caret.
        let mut shifted = 0i32;
        if offset_chars < 0 {
            let _ = range.Collapse(ec, TF_ANCHOR_START);
            let _ = range.ShiftStart(ec, offset_chars, &mut shifted, std::ptr::null());
            let _ = range.SetText(ec, 0, &[]);
        } else if n_chars > 0 {
            let _ = range.Collapse(ec, TF_ANCHOR_START);
            let _ = range.ShiftEnd(ec, n_chars as i32, &mut shifted, std::ptr::null());
            let _ = range.SetText(ec, 0, &[]);
        }
    }
}
