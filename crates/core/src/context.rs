//! Context management addressing Wayland `surrounding_text` limitations.
//!
//! Wayland's `zwp_text_input_v3` / `zwp_input_method_v2`:
//! - Caps `surrounding_text` at 4,000 bytes
//! - Uses UTF-8 byte offsets (not char/UTF-16 offsets)
//! - Excludes active preedit
//! - Is optional on the client side (many terminals / Electron apps send empty context)
//!
//! `ContextBuffer` combines safe UTF-8 slicing with an IME-owned history ring buffer.

/// Wayland protocol limit for `surrounding_text` payloads.
pub const WAYLAND_SURROUNDING_LIMIT_BYTES: usize = 4_000;

#[derive(Debug, Clone)]
pub struct ContextBuffer {
    /// Latest left context provided by the compositor/application (if available).
    app_left: Option<String>,
    /// Latest right context provided by the compositor/application (if available).
    app_right: Option<String>,
    /// Currently selected text in the application (when `cursor_byte != anchor_byte`),
    /// used for `Ctrl+R` reconversion.
    app_selected: Option<String>,
    /// Signed `(offset_chars, len_chars)` of the active selection relative to cursor.
    app_selected_span: Option<(i32, u32)>,
    selection_too_long: bool,
    /// Fallback history maintained internally by the IME across commits.
    ime_history: String,
    /// Maximum byte length retained in `ime_history`.
    max_history_bytes: usize,
}

impl Default for ContextBuffer {
    fn default() -> Self {
        Self::new(WAYLAND_SURROUNDING_LIMIT_BYTES)
    }
}

impl ContextBuffer {
    pub fn new(max_history_bytes: usize) -> Self {
        Self {
            app_left: None,
            app_right: None,
            app_selected: None,
            app_selected_span: None,
            selection_too_long: false,
            ime_history: String::new(),
            max_history_bytes,
        }
    }

    /// Update from a Wayland `surrounding_text(text, cursor_byte)` event (no selection).
    pub fn update_surrounding(&mut self, text: &str, cursor_byte: usize) {
        self.update_surrounding_with_anchor(text, cursor_byte, cursor_byte);
    }

    /// Update from a Wayland/IBus `surrounding_text(text, cursor_byte, anchor_byte)` event.
    ///
    /// Safely clamps and aligns both offsets to valid UTF-8 character boundaries and
    /// extracts the highlighted selection (if any) for reconversion (`Ctrl+R`).
    pub fn update_surrounding_with_anchor(
        &mut self,
        text: &str,
        cursor_byte: usize,
        anchor_byte: usize,
    ) {
        let c = clamp_to_char_boundary(text, cursor_byte);
        let a = clamp_to_char_boundary(text, anchor_byte);
        let (start, end) = (c.min(a), c.max(a));
        // Never expose a partial selection as a deletion target.
        self.selection_too_long = end - start > WAYLAND_SURROUNDING_LIMIT_BYTES;
        let sel = if self.selection_too_long {
            ""
        } else {
            &text[start..end]
        };

        // Split the remaining budget around the selection, reusing spare space
        // near either end of the document.
        let budget = WAYLAND_SURROUNDING_LIMIT_BYTES - sel.len();
        let right_budget = budget - start.min(budget / 2);
        let right = safe_prefix_bytes(&text[end..], right_budget);
        let left_start = next_char_boundary(text, start.saturating_sub(budget - right.len()));
        let left = &text[left_start..start];

        self.app_left = (!left.is_empty()).then(|| left.to_string());
        self.app_selected = (!sel.is_empty()).then(|| sel.to_string());
        self.app_selected_span = if !sel.is_empty() {
            let sel_chars = sel.chars().count() as u32;
            let offset = if a < c { -(sel_chars as i32) } else { 0 };
            Some((offset, sel_chars))
        } else {
            None
        };
        self.app_right = (!right.is_empty()).then(|| right.to_string());
    }

    pub(crate) fn selection_too_long(&self) -> bool {
        self.selection_too_long
    }

    /// Return the currently selected text in the app (if `cursor != anchor`).
    pub fn selected_text(&self) -> Option<&str> {
        self.app_selected.as_deref()
    }

    /// Signed `(offset_chars, len_chars)` for `delete_surrounding_text` on active selection.
    pub fn selected_span(&self) -> Option<(i32, u32)> {
        self.app_selected_span
    }

    /// Clear app-provided context (e.g., on focus change).
    pub fn clear_app_context(&mut self) {
        self.app_left = None;
        self.app_right = None;
        self.app_selected = None;
        self.app_selected_span = None;
        self.selection_too_long = false;
    }

    /// Record text committed by the IME into the internal fallback buffer.
    pub fn push_committed(&mut self, text: &str) {
        self.ime_history.push_str(text);
        if self.ime_history.len() > self.max_history_bytes {
            let start = self.ime_history.len() - self.max_history_bytes;
            let aligned = next_char_boundary(&self.ime_history, start);
            self.ime_history.drain(..aligned);
        }
    }

    /// Remove the trailing `chars_to_remove` Unicode scalar values from internal history
    /// (e.g., when the user presses Backspace right after committing).
    pub fn pop_committed_chars(&mut self, chars_to_remove: usize) -> String {
        let mut removed = Vec::new();
        for _ in 0..chars_to_remove {
            if let Some(ch) = self.ime_history.pop() {
                removed.push(ch);
            } else {
                break;
            }
        }
        removed.into_iter().rev().collect()
    }

    /// Best available left context before the cursor (prefers app context, falls back to IME history).
    pub fn left_context(&self) -> &str {
        if let Some(ref left) = self.app_left {
            left.as_str()
        } else {
            self.ime_history.as_str()
        }
    }

    /// Best available right context after the cursor (if reported by the app).
    pub fn right_context(&self) -> &str {
        self.app_right.as_deref().unwrap_or("")
    }

    /// Return the last `max_bytes` of left context, always aligned to a UTF-8 char boundary.
    pub fn tail_left_context(&self, max_bytes: usize) -> &str {
        let left = self.left_context();
        if left.len() <= max_bytes {
            return left;
        }
        let start = left.len() - max_bytes;
        let aligned = next_char_boundary(left, start);
        &left[aligned..]
    }
}

/// Floor `byte_idx` to a valid UTF-8 character boundary within `s`.
pub fn clamp_to_char_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Ceil `byte_idx` to a valid UTF-8 character boundary within `s`.
pub fn next_char_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Return a prefix of `s` guaranteed not to exceed `max_bytes` and respecting UTF-8 boundaries.
pub fn safe_prefix_bytes(s: &str, max_bytes: usize) -> &str {
    let end = clamp_to_char_boundary(s, max_bytes);
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_misaligned_utf8_cursor() {
        let mut ctx = ContextBuffer::default();
        // Each Japanese char is 3 bytes. Byte index 4 falls inside 'し'.
        ctx.update_surrounding("はしをわたる", 4);
        assert_eq!(ctx.left_context(), "は");
        assert_eq!(ctx.right_context(), "しをわたる");
    }

    #[test]
    fn preserves_selection_and_nearby_context_in_long_documents() {
        let mut ctx = ContextBuffer::default();
        let prefix = "あ".repeat(2000);
        let text = format!("{prefix}前橋🌉後{prefix}");
        let start = prefix.len() + "前".len();
        let end = start + "橋🌉".len();
        for (c, a, offset) in [(start, end, 0), (end, start, -2)] {
            ctx.update_surrounding_with_anchor(&text, c, a);
            assert_eq!(ctx.selected_text(), Some("橋🌉"));
            assert_eq!(ctx.selected_span(), Some((offset, 2)));
            assert!(ctx.left_context().ends_with('前'));
            assert!(ctx.right_context().starts_with('後'));
            assert!(
                ctx.left_context().len() + end - start + ctx.right_context().len()
                    <= WAYLAND_SURROUNDING_LIMIT_BYTES
            );
        }
        ctx.update_surrounding(&text, usize::MAX);
        assert_eq!(ctx.left_context(), "あ".repeat(1333));
        assert_eq!(ctx.selected_span(), None);
    }

    #[test]
    fn falls_back_to_ime_history() {
        let mut ctx = ContextBuffer::default();
        ctx.push_committed("かわを");
        assert_eq!(ctx.left_context(), "かわを");
        ctx.update_surrounding("", 0);
        assert_eq!(ctx.left_context(), "かわを");
    }

    #[test]
    fn history_ring_buffer_respects_utf8_boundaries() {
        let mut ctx = ContextBuffer::new(9); // 3 Japanese chars
        ctx.push_committed("あいうえお");
        assert_eq!(ctx.left_context(), "うえお");
    }
}
