// Canonical JSON for the slang exchange: the writer produces the byte form that the reader of
// `sc_frontend::exchange` accepts, and the reader parses the request bundle.
#pragma once

#include <cstdint>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace sc {

// Writes canonical JSON: no whitespace, strings escaped as the exchange format says, invalid
// UTF-8 replaced by U+FFFD.
class JsonWriter {
public:
    void beginObject();
    void endObject();
    void beginArray();
    void endArray();
    // The name of the next member of an object.
    void key(std::string_view name);
    void str(std::string_view s);
    void u64(uint64_t v);
    void i64(int64_t v);
    void boolean(bool v);
    void null();
    // Text that is already canonical JSON.
    void raw(std::string_view json);

    std::string take() { return std::move(buf_); }

private:
    void sep();
    std::string buf_;
    // One entry per open container: whether a member or element was written.
    std::vector<bool> started_;
    bool afterKey_ = false;
};

// A parsed JSON value of a request.
struct Json {
    enum class Kind { Null, Bool, Number, String, Array, Object };
    Kind kind = Kind::Null;
    bool b = false;
    // The value of a number that is a non-negative integer; `isUint` tells.
    uint64_t u = 0;
    bool isUint = false;
    std::string s;
    std::vector<Json> items;
    std::vector<std::pair<std::string, Json>> members;

    // The member `name` of an object, or null.
    const Json* get(std::string_view name) const;
};

struct JsonError : std::runtime_error {
    using std::runtime_error::runtime_error;
};

// Parses `text`. Throws JsonError with the byte offset on malformed input.
Json parseJson(std::string_view text);

} // namespace sc
