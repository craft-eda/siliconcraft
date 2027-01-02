library ieee;
use ieee.std_logic_1164.all;

entity error_wait_real is
  port (
    a : in  std_ulogic;
    y : out std_ulogic
  );
end entity error_wait_real;

architecture rtl of error_wait_real is
begin
  process
  begin
    wait for 10 ns;
    y <= a;
  end process;
end architecture rtl;
