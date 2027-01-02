library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity adder_leaf is
  generic (
    WIDTH : positive := 4
  );
  port (
    a   : in  std_ulogic_vector(WIDTH - 1 downto 0);
    b   : in  std_ulogic_vector(WIDTH - 1 downto 0);
    cin : in  std_ulogic := '0';
    sum : out std_ulogic_vector(WIDTH - 1 downto 0)
  );
end entity adder_leaf;

architecture rtl of adder_leaf is
begin
  sum <= std_ulogic_vector(unsigned(a) + unsigned(b) + ("" & cin));
end architecture rtl;

library ieee;
use ieee.std_logic_1164.all;

entity hierarchy is
  port (
    x : in  std_ulogic_vector(3 downto 0);
    y : in  std_ulogic_vector(3 downto 0);
    z : out std_ulogic_vector(3 downto 0)
  );
end entity hierarchy;

architecture rtl of hierarchy is
  signal mid : std_ulogic_vector(3 downto 0);
begin
  u0 : entity work.adder_leaf
    generic map (WIDTH => 4)
    port map (a => x, b => y, sum => mid);

  u1 : entity work.adder_leaf
    generic map (WIDTH => 4)
    port map (a => mid, b => "0001", cin => '0', sum => z);
end architecture rtl;
