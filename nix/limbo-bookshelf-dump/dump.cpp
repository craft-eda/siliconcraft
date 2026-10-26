// Prints what Limbo's Bookshelf parser reports, one item per line, tab separated:
//   node  name w h kind          (kind: movable, terminal or terminal_NI)
//   pl    name x y orient fixed  (fixed: the status word as Limbo passes it, empty if none)
//   net   name degree
//   pin   net node dir ox oy
//   row   y height sitewidth sitespacing x numsites
// Limbo stores node w/h and row fields as int, so a fractional value in a file shows up as a
// difference in the oracle, never as a hidden one.
// Values are printed with %.17g. Usage: limbo-bookshelf-dump <file.aux>
#include <limbo/parsers/bookshelf/bison/BookshelfDriver.h>

#include <cstdio>
#include <string>

using BookshelfParser::Net;
using BookshelfParser::Row;
using std::string;

class Dump : public BookshelfParser::BookshelfDataBase {
public:
    void resize_bookshelf_node_terminals(int, int) override {}
    void resize_bookshelf_net(int) override {}
    void resize_bookshelf_pin(int) override {}
    void resize_bookshelf_row(int) override {}
    void add_bookshelf_terminal(string& name, int w, int h) override {
        node(name, w, h, "terminal");
    }
    void add_bookshelf_terminal_NI(string& name, int w, int h) override {
        node(name, w, h, "terminal_NI");
    }
    void add_bookshelf_node(string& name, int w, int h, bool) override {
        node(name, w, h, "movable");
    }
    void add_bookshelf_net(Net const& net) override {
        std::printf("net\t%s\t%zu\n", net.net_name.c_str(), net.vNetPin.size());
        for (auto const& pin : net.vNetPin) {
            std::printf("pin\t%s\t%s\t%c\t%.17g\t%.17g\n", net.net_name.c_str(),
                        pin.node_name.c_str(), pin.direct, pin.offset[0], pin.offset[1]);
        }
    }
    void add_bookshelf_row(Row const& row) override {
        std::printf("row\t%.17g\t%.17g\t%.17g\t%.17g\t%.17g\t%.17g\n", double(row.origin[1]),
                    double(row.height), double(row.site_width), double(row.site_spacing),
                    double(row.origin[0]), double(row.site_num));
    }
    void set_bookshelf_node_position(string const& name, double x, double y, string const& orient,
                                     string const& status, bool) override {
        std::printf("pl\t%s\t%.17g\t%.17g\t%s\t%s\n", name.c_str(), x, y, orient.c_str(),
                    status.c_str());
    }
    void set_bookshelf_design(string&) override {}
    void bookshelf_end() override {}

private:
    static void node(string const& name, int w, int h, char const* kind) {
        std::printf("node\t%s\t%.17g\t%.17g\t%s\n", name.c_str(), double(w), double(h), kind);
    }
};

int main(int argc, char** argv) {
    if (argc != 2) {
        std::fprintf(stderr, "usage: %s <file.aux>\n", argv[0]);
        return 2;
    }
    Dump db;
    return BookshelfParser::read(db, argv[1]) ? 0 : 1;
}
