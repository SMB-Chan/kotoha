#pragma once

#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <sstream>
#include <string>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#include <vector>

namespace linuxime {

struct EngineResponse {
    bool ok = false;
    bool consumed = false;
    bool direct = false;
    bool live = true;
    std::string preedit;
    int cursor = 0;
    int focus_start = 0;
    int focus_end = 0;
    int delete_offset = 0;
    int delete_chars = 0;
    bool has_commit = false;
    std::string commit;
    std::vector<std::string> candidates;
    int selected = 0;
};

inline std::string default_socket_path() {
    if (const char *env = std::getenv("LINUXIME_SOCKET"); env && *env) {
        return env;
    }
    if (const char *xdg = std::getenv("XDG_RUNTIME_DIR"); xdg && *xdg) {
        return std::string(xdg) + "/linuxime.sock";
    }
    return "/tmp/linuxime.sock";
}

inline std::string escape_json(const std::string &s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (unsigned char c : s) {
        switch (c) {
        case '"': out += "\\\""; break;
        case '\\': out += "\\\\"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        case '\t': out += "\\t"; break;
        default:
            if (c < 0x20) {
                char buf[8];
                std::snprintf(buf, sizeof(buf), "\\u%04X", c);
                out += buf;
            } else {
                out.push_back(static_cast<char>(c));
            }
        }
    }
    return out;
}

inline void append_utf8(std::string &out, uint32_t cp) {
    if (cp <= 0x7F) {
        out.push_back(static_cast<char>(cp));
    } else if (cp <= 0x7FF) {
        out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
    } else if (cp <= 0xFFFF) {
        out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
    } else if (cp <= 0x10FFFF) {
        out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
        out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
        out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
    }
}

inline bool parse_json_string_at(const std::string &s, size_t &pos, std::string &out) {
    if (pos >= s.size() || s[pos] != '"') return false;
    ++pos;
    out.clear();
    while (pos < s.size()) {
        char ch = s[pos++];
        if (ch == '"') return true;
        if (ch == '\\' && pos < s.size()) {
            char esc = s[pos++];
            switch (esc) {
            case '"': out.push_back('"'); break;
            case '\\': out.push_back('\\'); break;
            case '/': out.push_back('/'); break;
            case 'n': out.push_back('\n'); break;
            case 'r': out.push_back('\r'); break;
            case 't': out.push_back('\t'); break;
            case 'u':
                if (pos + 4 <= s.size()) {
                    uint32_t code = std::stoul(s.substr(pos, 4), nullptr, 16);
                    pos += 4;
                    append_utf8(out, code);
                }
                break;
            default: out.push_back(esc); break;
            }
        } else {
            out.push_back(ch);
        }
    }
    return false;
}

inline size_t find_key_value_pos(const std::string &json, const std::string &key) {
    std::string needle = "\"" + key + "\"";
    size_t idx = json.find(needle);
    if (idx == std::string::npos) return std::string::npos;
    size_t colon = json.find(':', idx + needle.size());
    if (colon == std::string::npos) return std::string::npos;
    size_t pos = colon + 1;
    while (pos < json.size() && (json[pos] == ' ' || json[pos] == '\t')) ++pos;
    return pos;
}

inline bool extract_bool(const std::string &json, const std::string &key, bool fallback = false) {
    size_t pos = find_key_value_pos(json, key);
    if (pos == std::string::npos) return fallback;
    if (json.compare(pos, 4, "true") == 0) return true;
    if (json.compare(pos, 5, "false") == 0) return false;
    return fallback;
}

inline int extract_int(const std::string &json, const std::string &key, int fallback = 0) {
    size_t pos = find_key_value_pos(json, key);
    if (pos == std::string::npos) return fallback;
    char *endptr = nullptr;
    long v = std::strtol(json.c_str() + pos, &endptr, 10);
    return (endptr != json.c_str() + pos) ? static_cast<int>(v) : fallback;
}

inline EngineResponse parse_engine_response(const std::string &json) {
    EngineResponse r;
    r.ok = extract_bool(json, "ok", false);
    r.consumed = extract_bool(json, "consumed", false);
    r.direct = extract_bool(json, "direct", false);
    r.live = extract_bool(json, "live", true);
    r.cursor = extract_int(json, "cursor", 0);
    r.focus_start = extract_int(json, "focus_start", 0);
    r.focus_end = extract_int(json, "focus_end", 0);
    r.delete_offset = extract_int(json, "delete_offset", 0);
    r.delete_chars = extract_int(json, "delete_chars", 0);
    r.selected = extract_int(json, "selected", 0);

    if (size_t pos = find_key_value_pos(json, "preedit"); pos != std::string::npos) {
        parse_json_string_at(json, pos, r.preedit);
    }
    if (size_t pos = find_key_value_pos(json, "commit"); pos != std::string::npos) {
        if (json[pos] == '"') {
            r.has_commit = parse_json_string_at(json, pos, r.commit);
        }
    }
    if (size_t pos = find_key_value_pos(json, "candidates");
        pos != std::string::npos && pos < json.size() && json[pos] == '[') {
        ++pos;
        while (pos < json.size()) {
            while (pos < json.size() && (json[pos] == ' ' || json[pos] == ',')) ++pos;
            if (pos >= json.size() || json[pos] == ']') break;
            std::string item;
            if (!parse_json_string_at(json, pos, item)) break;
            r.candidates.push_back(std::move(item));
        }
    }
    return r;
}

/// Persistent Unix domain socket client speaking line-delimited JSON to `linuxime-daemon`.
class DaemonClient {
public:
    explicit DaemonClient(std::string socket_path = default_socket_path())
        : socket_path_(std::move(socket_path)) {}

    ~DaemonClient() { close_conn(); }

    DaemonClient(const DaemonClient &) = delete;
    DaemonClient &operator=(const DaemonClient &) = delete;

    bool send_raw(const std::string &json_line, std::string &reply) {
        for (int attempt = 0; attempt < 2; ++attempt) {
            if (!ensure_connected()) {
                return false;
            }
            std::string payload = json_line;
            if (payload.empty() || payload.back() != '\n') payload.push_back('\n');

            const char *ptr = payload.data();
            size_t rem = payload.size();
            bool write_ok = true;
            while (rem > 0) {
                ssize_t n = ::send(fd_, ptr, rem, MSG_NOSIGNAL);
                if (n <= 0) {
                    write_ok = false;
                    break;
                }
                ptr += n;
                rem -= static_cast<size_t>(n);
            }
            if (!write_ok) {
                close_conn();
                continue;
            }
            if (read_line(reply)) {
                return true;
            }
            close_conn();
        }
        return false;
    }

    EngineResponse send_key(const std::string &session, const std::string &utf8_char) {
        std::string req = "{\"session\":\"" + escape_json(session) +
                          "\",\"op\":\"key\",\"char\":\"" + escape_json(utf8_char) + "\"}";
        std::string reply;
        if (!send_raw(req, reply)) return {};
        return parse_engine_response(reply);
    }

    EngineResponse send_special(const std::string &session, const std::string &key_name) {
        std::string req = "{\"session\":\"" + escape_json(session) +
                          "\",\"op\":\"special\",\"key\":\"" + escape_json(key_name) + "\"}";
        std::string reply;
        if (!send_raw(req, reply)) return {};
        return parse_engine_response(reply);
    }

    EngineResponse send_select(const std::string &session, int index) {
        std::string req = "{\"session\":\"" + escape_json(session) +
                          "\",\"op\":\"select\",\"index\":" + std::to_string(index) + "}";
        std::string reply;
        if (!send_raw(req, reply)) return {};
        return parse_engine_response(reply);
    }

    EngineResponse send_reset(const std::string &session) {
        std::string req = "{\"session\":\"" + escape_json(session) + "\",\"op\":\"reset\"}";
        std::string reply;
        if (!send_raw(req, reply)) return {};
        return parse_engine_response(reply);
    }

    bool send_surrounding(const std::string &session, const std::string &text,
                          size_t cursor_byte, size_t anchor_byte) {
        std::string req = "{\"session\":\"" + escape_json(session) +
                          "\",\"op\":\"surrounding\",\"text\":\"" + escape_json(text) +
                          "\",\"cursor_byte\":" + std::to_string(cursor_byte) +
                          ",\"anchor_byte\":" + std::to_string(anchor_byte) + "}";
        std::string reply;
        return send_raw(req, reply);
    }

    void close_conn() {
        if (fd_ >= 0) {
            ::close(fd_);
            fd_ = -1;
        }
        read_buf_.clear();
    }

private:
    bool ensure_connected() {
        if (fd_ >= 0) return true;
        int s = ::socket(AF_UNIX, SOCK_STREAM, 0);
        if (s < 0) return false;
        struct timeval tv { 5, 0 };
        ::setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
        ::setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
        struct sockaddr_un addr {};
        addr.sun_family = AF_UNIX;
        if (socket_path_.size() >= sizeof(addr.sun_path)) {
            ::close(s);
            return false;
        }
        std::strncpy(addr.sun_path, socket_path_.c_str(), sizeof(addr.sun_path) - 1);
        if (::connect(s, reinterpret_cast<struct sockaddr *>(&addr), sizeof(addr)) != 0) {
            ::close(s);
            return false;
        }
        fd_ = s;
        return true;
    }

    bool read_line(std::string &out) {
        while (true) {
            if (size_t nl = read_buf_.find('\n'); nl != std::string::npos) {
                out = read_buf_.substr(0, nl);
                read_buf_.erase(0, nl + 1);
                return true;
            }
            char tmp[2048];
            ssize_t n = ::recv(fd_, tmp, sizeof(tmp), 0);
            if (n <= 0) return false;
            read_buf_.append(tmp, static_cast<size_t>(n));
        }
    }

    std::string socket_path_;
    int fd_ = -1;
    std::string read_buf_;
};

} // namespace linuxime
