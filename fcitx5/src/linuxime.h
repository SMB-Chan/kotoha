#pragma once

#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/inputcontextproperty.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/instance.h>

#include "daemon_client.hpp"

namespace fcitx {

class LinuxImeState : public InputContextProperty {
public:
    LinuxImeState(InputContext *ic, std::string session_id);

    void applyResponse(const linuxime::EngineResponse &resp);
    const std::string &sessionId() const { return session_id_; }
    bool hasPreedit() const { return has_preedit_; }
    linuxime::DaemonClient &client() { return client_; }

private:
    InputContext *ic_;
    std::string session_id_;
    bool has_preedit_ = false;
    linuxime::DaemonClient client_;
};

class LinuxImeEngine final : public InputMethodEngineV2 {
public:
    explicit LinuxImeEngine(Instance *instance);

    void activate(const InputMethodEntry &entry, InputContextEvent &event) override;
    void deactivate(const InputMethodEntry &entry, InputContextEvent &event) override;
    void keyEvent(const InputMethodEntry &entry, KeyEvent &keyEvent) override;
    void reset(const InputMethodEntry &entry, InputContextEvent &event) override;

private:
    void syncSurrounding(InputContext *ic, LinuxImeState *state);

    Instance *instance_;
    FactoryFor<LinuxImeState> factory_;
    uint64_t session_seq_ = 0;
};

class LinuxImeFactory final : public AddonFactory {
public:
    AddonInstance *create(AddonManager *manager) override {
        return new LinuxImeEngine(manager->instance());
    }
};

} // namespace fcitx
