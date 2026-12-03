library ieee;
use ieee.std_logic_1164.all;

entity ignored_assert_after is
  port (
    a : in  std_ulogic;
    b : in  std_ulogic;
    y : out std_ulogic
  );
end entity ignored_assert_after;

architecture rtl of ignored_assert_after is
begin
  assert a = b report "concurrent check" severity note;

  process (all)
  begin
    assert a /= 'X' report "seq check" severity warning;
    report "debug trace" severity note;
    y <= (a and b) after 5 ns;
  end process;
end architecture rtl;
