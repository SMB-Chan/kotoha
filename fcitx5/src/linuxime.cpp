#include "linuxime.h"

#include <fcitx-utils/key.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputpanel.h>
#include <fcitx/surroundingtext.h>
#include <fcitx/text.h>

#include <memory>
#include <utility>

namespace fcitx {

namespace {

class LinuxImeCandidateWord final : public CandidateWord {
public:
    LinuxImeCandidateWord(std::string text, int index, LinuxImeState *state)
        : CandidateWord(Text(std::move(text))), index_(index), state_(state) {}

    void select(InputContext * /*ic*/) const override {
        auto resp = state_->client().send_select(state_->sessionId(), index_);
        state_->applyResponse(resp);
    }

private:
    int index_;
    LinuxImeState *state_;
};

size_t utf8_byte_offset(const std::string &s, int char_pos) {
    if (char_pos <= 0) return 0;
    size_t byte_idx = 0;
    int count = 0;
    while (byte_idx < s.size() && count < char_pos) {
        uint32_t chr = 0;
        const char *next = utf8::getNextChar(s.c_str() + byte_idx, &chr);
        byte_idx = static_cast<size_t>(next - s.c_str());
        ++count;
    }
    return byte_idx;
}

std::string map_special_key(const Key &key, bool has_preedit) {
    const auto sym = key.sym();
    const auto states = key.states();

    if (states.test(KeyState::Ctrl)) {
        if (sym == FcitxKey_space) return "ToggleMode";
        if (sym == FcitxKey_l || sym == FcitxKey_L) return "ToggleLive";
        if ((sym == FcitxKey_r || sym == FcitxKey_R) && !has_preedit) return "Reconvert";
        if (has_preedit) {
            if (sym == FcitxKey_h) return "Backspace";
            if (sym == FcitxKey_d) return "Delete";
            if (sym == FcitxKey_a) return "Home";
            if (sym == FcitxKey_e) return "End";
            if (sym == FcitxKey_m) return "Enter";
            if (sym == FcitxKey_g) return "Escape";
            if (sym == FcitxKey_n) return "Down";
            if (sym == FcitxKey_p) return "Up";
            if (sym == FcitxKey_f) return "Right";
            if (sym == FcitxKey_b) return "Left";
        }
        return {};
    }

    if (states.test(KeyState::Shift)) {
        if (sym == FcitxKey_Left) return "ShiftLeft";
        if (sym == FcitxKey_Right) return "ShiftRight";
    }

    switch (sym) {
    case FcitxKey_space: return "Space";
    case FcitxKey_Return:
    case FcitxKey_KP_Enter: return "Enter";
    case FcitxKey_BackSpace: return "Backspace";
    case FcitxKey_Delete: return "Delete";
    case FcitxKey_Home: return "Home";
    case FcitxKey_End: return "End";
    case FcitxKey_Escape: return "Escape";
    case FcitxKey_Tab: return "Tab";
    case FcitxKey_Up: return "Up";
    case FcitxKey_Down: return "Down";
    case FcitxKey_Page_Up: return "PageUp";
    case FcitxKey_Page_Down: return "PageDown";
    case FcitxKey_Left: return "Left";
    case FcitxKey_Right: return "Right";
    case FcitxKey_F6: return "F6";
    case FcitxKey_F7: return "F7";
    case FcitxKey_F8: return "F8";
    case FcitxKey_F9: return "F9";
    case FcitxKey_F10: return "F10";
    case FcitxKey_Zenkaku_Hankaku:
    case FcitxKey_Kanji: return "ToggleMode";
    case FcitxKey_Eisu_toggle:
    case FcitxKey_Muhenkan: return "SetDirect";
    case FcitxKey_Henkan:
    case FcitxKey_Henkan_Mode:
    case FcitxKey_Hiragana_Katakana: return "SetHiragana";
    default: return {};
    }
}

} // namespace

LinuxImeState::LinuxImeState(InputContext *ic, std::string session_id)
    : ic_(ic), session_id_(std::move(session_id)) {}

void LinuxImeState::applyResponse(const linuxime::EngineResponse &resp) {
    if (!resp.ok) return;

    if (resp.delete_chars > 0 && ic_->capabilityFlags().test(CapabilityFlag::SurroundingText)) {
        ic_->deleteSurroundingText(resp.delete_offset, resp.delete_chars);
    }

    if (resp.has_commit && !resp.commit.empty()) {
        ic_->commitString(resp.commit);
    }

    auto &panel = ic_->inputPanel();
    panel.reset();
    has_preedit_ = !resp.preedit.empty();

    if (has_preedit_) {
        Text preedit;
        const size_t total_chars = utf8::length(resp.preedit);
        if (resp.focus_end > resp.focus_start &&
            static_cast<size_t>(resp.focus_end) <= total_chars) {
            const size_t b0 = utf8_byte_offset(resp.preedit, resp.focus_start);
            const size_t b1 = utf8_byte_offset(resp.preedit, resp.focus_end);
            if (b0 > 0) preedit.append(resp.preedit.substr(0, b0), TextFormatFlag::Underline);
            preedit.append(resp.preedit.substr(b0, b1 - b0), TextFormatFlag::HighLight);
            if (b1 < resp.preedit.size()) {
                preedit.append(resp.preedit.substr(b1), TextFormatFlag::Underline);
            }
        } else {
            preedit.append(resp.preedit, TextFormatFlag::Underline);
        }
        preedit.setCursor(static_cast<int>(utf8_byte_offset(resp.preedit, resp.cursor)));
        if (ic_->capabilityFlags().test(CapabilityFlag::Preedit)) {
            panel.setClientPreedit(preedit);
        } else {
            panel.setPreedit(preedit);
        }
    }

    if (!resp.candidates.empty()) {
        auto list = std::make_unique<CommonCandidateList>();
        list->setLayoutHint(CandidateLayoutHint::Vertical);
        list->setPageSize(9);
        for (size_t i = 0; i < resp.candidates.size(); ++i) {
            list->append<LinuxImeCandidateWord>(resp.candidates[i], static_cast<int>(i), this);
        }
        if (resp.selected >= 0 && static_cast<size_t>(resp.selected) < resp.candidates.size()) {
            list->setGlobalCursorIndex(resp.selected);
        }
        panel.setCandidateList(std::move(list));
    }

    ic_->updatePreedit();
    ic_->updateUserInterface(UserInterfaceComponent::InputPanel);
}

LinuxImeEngine::LinuxImeEngine(Instance *instance)
    : instance_(instance),
      factory_([this](InputContext &ic) {
          ++session_seq_;
          return new LinuxImeState(&ic, "fcitx5-" + std::to_string(session_seq_));
      }) {
    instance_->inputContextManager().registerProperty("linuximeState", &factory_);
}

void LinuxImeEngine::syncSurrounding(InputContext *ic, LinuxImeState *state) {
    if (!ic->capabilityFlags().test(CapabilityFlag::SurroundingText)) return;
    const auto &st = ic->surroundingText();
    if (!st.isValid()) return;
    const std::string &text = st.text();
    const size_t c_byte = utf8_byte_offset(text, static_cast<int>(st.cursor()));
    const size_t a_byte = utf8_byte_offset(text, static_cast<int>(st.anchor()));
    state->client().send_surrounding(state->sessionId(), text, c_byte, a_byte);
}

void LinuxImeEngine::activate(const InputMethodEntry & /*entry*/, InputContextEvent &event) {
    auto *ic = event.inputContext();
    auto *state = ic->propertyFor(&factory_);
    syncSurrounding(ic, state);
}

void LinuxImeEngine::deactivate(const InputMethodEntry & /*entry*/, InputContextEvent &event) {
    auto *ic = event.inputContext();
    auto *state = ic->propertyFor(&factory_);
    state->applyResponse(state->client().send_reset(state->sessionId()));
}

void LinuxImeEngine::reset(const InputMethodEntry & /*entry*/, InputContextEvent &event) {
    auto *ic = event.inputContext();
    auto *state = ic->propertyFor(&factory_);
    state->applyResponse(state->client().send_reset(state->sessionId()));
}

void LinuxImeEngine::keyEvent(const InputMethodEntry & /*entry*/, KeyEvent &keyEvent) {
    if (keyEvent.isRelease()) return;

    auto *ic = keyEvent.inputContext();
    auto *state = ic->propertyFor(&factory_);
    const Key &key = keyEvent.key();

    if (key.states().testAny(KeyStates{KeyState::Alt, KeyState::Super})) {
        return;
    }

    syncSurrounding(ic, state);

    if (std::string special = map_special_key(key, state->hasPreedit()); !special.empty()) {
        auto resp = state->client().send_special(state->sessionId(), special);
        state->applyResponse(resp);
        if (resp.consumed) {
            keyEvent.filterAndAccept();
        }
        return;
    }

    if (key.states().test(KeyState::Ctrl)) return;

    const uint32_t uc = Key::keySymToUnicode(key.sym());
    if (uc >= 0x20 && uc != 0x7F) {
        std::string ch;
        linuxime::append_utf8(ch, uc);
        auto resp = state->client().send_key(state->sessionId(), ch);
        state->applyResponse(resp);
        if (resp.consumed) {
            keyEvent.filterAndAccept();
        }
    }
}

} // namespace fcitx

FCITX_ADDON_FACTORY(fcitx::LinuxImeFactory);
