#include <cassert>
#include <iostream>
#include <string>

#include "../src/daemon_client.hpp"

int main(int argc, char **argv) {
    // 1. Pure unit test of JSON escaping and response parsing
    {
        const std::string sample =
            R"({"ok":true,"consumed":true,"direct":false,"live":true,"preedit":"橋を渡る","cursor":4,"focus_start":0,"focus_end":2,"delete_offset":-1,"delete_chars":1,"commit":null,"candidates":["橋を渡る","箸を渡る"],"selected":0})";
        auto r = linuxime::parse_engine_response(sample);
        assert(r.ok && r.consumed && !r.direct && r.live);
        assert(r.preedit == "橋を渡る");
        assert(r.cursor == 4 && r.focus_start == 0 && r.focus_end == 2);
        assert(r.delete_offset == -1 && r.delete_chars == 1);
        assert(!r.has_commit);
        assert(r.candidates.size() == 2 && r.candidates[1] == "箸を渡る");
    }

    // 2. Optional live Unix-socket IPC test when socket path is passed as argv[1]
    if (argc >= 2) {
        linuxime::DaemonClient client(argv[1]);
        const std::string ctx = "かわを";
        assert(client.send_surrounding("cpp-test", ctx, ctx.size(), ctx.size()));
        for (char ch : std::string("hashiwowataru")) {
            auto r = client.send_key("cpp-test", std::string(1, ch));
            assert(r.ok && r.consumed);
        }
        auto sp = client.send_special("cpp-test", "Space");
        std::cout << "C++ Fcitx5 client top: " << (sp.candidates.empty() ? "" : sp.candidates[0]) << "\n";
        assert(sp.ok && !sp.candidates.empty() && sp.candidates[0] == "橋を渡る");

        auto ent = client.send_special("cpp-test", "Enter");
        assert(ent.ok && ent.has_commit && ent.commit == "橋を渡る");
    }

    std::cout << "C++ daemon_client tests PASSED.\n";
    return 0;
}
