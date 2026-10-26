# Limbo (MIT) at a pinned commit of github.com/limbo018/Limbo. Only the source tree is
# fetched: the Bookshelf grammar (`limbo/parsers/bookshelf/bison`) gives the reader's
# inventory, and `cargo xtask oracle bookshelf` builds the parser from it. Nothing from
# Limbo is linked into or shipped with the tool.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "limbo018";
  repo = "Limbo";
  rev = "6c115bfb1d4dca3a92044d505ee00456aac2bd45";
  hash = "sha256-6D/agwggV3y0hFWDn15IeUezYXyAjZCkxB8tTMI9gfc=";
}
