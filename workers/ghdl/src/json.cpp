#include "json.h"

#include <cstdio>

namespace sc {

namespace {

constexpr char kHex[] = "0123456789abcdef";

// The length of the valid UTF-8 sequence at `s[i]`, or 0.
size_t utf8Len(std::string_view s, size_t i) {
    auto b = [&](size_t k) { return static_cast<unsigned char>(s[k]); };
    unsigned char c = b(i);
    if (c < 0x80) return 1;
    auto cont = [&](size_t k) { return k < s.size() && (b(k) & 0xC0) == 0x80; };
    if (c >= 0xC2 && c <= 0xDF) return cont(i + 1) ? 2 : 0;
    if (c >= 0xE0 && c <= 0xEF) {
        if (!cont(i + 1) || !cont(i + 2)) return 0;
        unsigned char c1 = b(i + 1);
        if (c == 0xE0 && c1 < 0xA0) return 0;
        if (c == 0xED && c1 > 0x9F) return 0;
        return 3;
    }
    if (c >= 0xF0 && c <= 0xF4) {
        if (!cont(i + 1) || !cont(i + 2) || !cont(i + 3)) return 0;
        unsigned char c1 = b(i + 1);
        if (c == 0xF0 && c1 < 0x90) return 0;
        if (c == 0xF4 && c1 > 0x8F) return 0;
        return 4;
    }
    return 0;
}

void appendQuoted(std::string& out, std::string_view s) {
    out.push_back('"');
    for (size_t i = 0; i < s.size();) {
        unsigned char c = static_cast<unsigned char>(s[i]);
        if (c < 0x80) {
            switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    out += "\\u00";
                    out.push_back(kHex[c >> 4]);
                    out.push_back(kHex[c & 15]);
                } else {
                    out.push_back(static_cast<char>(c));
                }
            }
            i++;
            continue;
        }
        size_t n = utf8Len(s, i);
        if (n == 0) {
            out += "\xEF\xBF\xBD";
            i++;
        } else {
            out.append(s.substr(i, n));
            i += n;
        }
    }
    out.push_back('"');
}

} // namespace

void JsonWriter::sep() {
    if (afterKey_) {
        afterKey_ = false;
        return;
    }
    if (!started_.empty()) {
        if (started_.back()) buf_.push_back(',');
        started_.back() = true;
    }
}

void JsonWriter::beginObject() {
    sep();
    buf_.push_back('{');
    started_.push_back(false);
}

void JsonWriter::endObject() {
    started_.pop_back();
    buf_.push_back('}');
}

void JsonWriter::beginArray() {
    sep();
    buf_.push_back('[');
    started_.push_back(false);
}

void JsonWriter::endArray() {
    started_.pop_back();
    buf_.push_back(']');
}

void JsonWriter::key(std::string_view name) {
    sep();
    appendQuoted(buf_, name);
    buf_.push_back(':');
    afterKey_ = true;
}

void JsonWriter::str(std::string_view s) {
    sep();
    appendQuoted(buf_, s);
}

void JsonWriter::u64(uint64_t v) {
    sep();
    buf_ += std::to_string(v);
}

void JsonWriter::i64(int64_t v) {
    sep();
    buf_ += std::to_string(v);
}

void JsonWriter::boolean(bool v) {
    sep();
    buf_ += v ? "true" : "false";
}

void JsonWriter::null() {
    sep();
    buf_ += "null";
}

void JsonWriter::raw(std::string_view json) {
    sep();
    buf_.append(json);
}

const Json* Json::get(std::string_view name) const {
    for (auto& [k, v] : members)
        if (k == name) return &v;
    return nullptr;
}

namespace {

class Parser {
public:
    explicit Parser(std::string_view t) : t_(t) {}

    Json parseDocument() {
        Json v = value(0);
        ws();
        if (pos_ != t_.size()) fail("trailing data");
        return v;
    }

private:
    [[noreturn]] void fail(const char* what) const {
        throw JsonError(std::string(what) + " at byte " + std::to_string(pos_));
    }

    void ws() {
        while (pos_ < t_.size() &&
               (t_[pos_] == ' ' || t_[pos_] == '\t' || t_[pos_] == '\n' || t_[pos_] == '\r'))
            pos_++;
    }

    bool eat(char c) {
        if (pos_ < t_.size() && t_[pos_] == c) {
            pos_++;
            return true;
        }
        return false;
    }

    void word(std::string_view w) {
        if (t_.substr(pos_, w.size()) != w) fail("invalid literal");
        pos_ += w.size();
    }

    Json value(int depth) {
        if (depth > 64) fail("nesting too deep");
        ws();
        if (pos_ >= t_.size()) fail("unexpected end");
        Json v;
        char c = t_[pos_];
        if (c == '{') {
            pos_++;
            v.kind = Json::Kind::Object;
            ws();
            if (eat('}')) return v;
            while (true) {
                ws();
                if (pos_ >= t_.size() || t_[pos_] != '"') fail("expected a member name");
                std::string k = string();
                for (auto& m : v.members)
                    if (m.first == k) fail("duplicate member");
                ws();
                if (!eat(':')) fail("expected ':'");
                v.members.emplace_back(std::move(k), value(depth + 1));
                ws();
                if (eat(',')) continue;
                if (eat('}')) break;
                fail("expected ',' or '}'");
            }
        } else if (c == '[') {
            pos_++;
            v.kind = Json::Kind::Array;
            ws();
            if (eat(']')) return v;
            while (true) {
                v.items.push_back(value(depth + 1));
                ws();
                if (eat(',')) continue;
                if (eat(']')) break;
                fail("expected ',' or ']'");
            }
        } else if (c == '"') {
            v.kind = Json::Kind::String;
            v.s = string();
        } else if (c == 't') {
            word("true");
            v.kind = Json::Kind::Bool;
            v.b = true;
        } else if (c == 'f') {
            word("false");
            v.kind = Json::Kind::Bool;
        } else if (c == 'n') {
            word("null");
        } else if (c == '-' || (c >= '0' && c <= '9')) {
            number(v);
        } else {
            fail("unexpected character");
        }
        return v;
    }

    void number(Json& v) {
        v.kind = Json::Kind::Number;
        bool neg = eat('-');
        size_t digits = pos_;
        while (pos_ < t_.size() && t_[pos_] >= '0' && t_[pos_] <= '9') pos_++;
        if (pos_ == digits) fail("invalid number");
        bool plain = true;
        if (pos_ < t_.size() && (t_[pos_] == '.' || t_[pos_] == 'e' || t_[pos_] == 'E')) {
            plain = false;
            pos_++;
            while (pos_ < t_.size() && ((t_[pos_] >= '0' && t_[pos_] <= '9') || t_[pos_] == '.' ||
                                        t_[pos_] == 'e' || t_[pos_] == 'E' || t_[pos_] == '+' ||
                                        t_[pos_] == '-'))
                pos_++;
        }
        if (!plain || neg) return;
        uint64_t u = 0;
        for (size_t i = digits; i < pos_; i++) {
            uint64_t d = static_cast<uint64_t>(t_[i] - '0');
            if (u > (UINT64_MAX - d) / 10) return;
            u = u * 10 + d;
        }
        v.u = u;
        v.isUint = true;
    }

    static void putUtf8(std::string& out, uint32_t cp) {
        if (cp < 0x80) {
            out.push_back(static_cast<char>(cp));
        } else if (cp < 0x800) {
            out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp < 0x10000) {
            out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else {
            out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        }
    }

    uint32_t hex4() {
        if (pos_ + 4 > t_.size()) fail("short \\u escape");
        uint32_t v = 0;
        for (int i = 0; i < 4; i++) {
            char c = t_[pos_++];
            v <<= 4;
            if (c >= '0' && c <= '9') v |= static_cast<uint32_t>(c - '0');
            else if (c >= 'a' && c <= 'f') v |= static_cast<uint32_t>(c - 'a' + 10);
            else if (c >= 'A' && c <= 'F') v |= static_cast<uint32_t>(c - 'A' + 10);
            else fail("invalid \\u escape");
        }
        return v;
    }

    std::string string() {
        pos_++; // the opening quote
        std::string out;
        while (true) {
            if (pos_ >= t_.size()) fail("unterminated string");
            unsigned char c = static_cast<unsigned char>(t_[pos_++]);
            if (c == '"') break;
            if (c < 0x20) fail("control character in string");
            if (c != '\\') {
                out.push_back(static_cast<char>(c));
                continue;
            }
            if (pos_ >= t_.size()) fail("unterminated escape");
            char e = t_[pos_++];
            switch (e) {
            case '"': out.push_back('"'); break;
            case '\\': out.push_back('\\'); break;
            case '/': out.push_back('/'); break;
            case 'b': out.push_back('\b'); break;
            case 'f': out.push_back('\f'); break;
            case 'n': out.push_back('\n'); break;
            case 'r': out.push_back('\r'); break;
            case 't': out.push_back('\t'); break;
            case 'u': {
                uint32_t cp = hex4();
                if (cp >= 0xD800 && cp <= 0xDBFF) {
                    if (pos_ + 2 > t_.size() || t_[pos_] != '\\' || t_[pos_ + 1] != 'u')
                        fail("lone surrogate");
                    pos_ += 2;
                    uint32_t lo = hex4();
                    if (lo < 0xDC00 || lo > 0xDFFF) fail("lone surrogate");
                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
                    fail("lone surrogate");
                }
                putUtf8(out, cp);
                break;
            }
            default: fail("invalid escape");
            }
        }
        return out;
    }

    std::string_view t_;
    size_t pos_ = 0;
};

} // namespace

Json parseJson(std::string_view text) { return Parser(text).parseDocument(); }

} // namespace sc
