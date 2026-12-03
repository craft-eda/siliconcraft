library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity counter is
  generic (
    WIDTH : positive := 4
  );
  port (
    clk   : in  std_ulogic;
    rst_n : in  std_ulogic;
    en    : in  std_ulogic;
    q     : out std_ulogic_vector(WIDTH - 1 downto 0)
  );
end entity counter;

architecture rtl of counter is
  signal cnt : unsigned(WIDTH - 1 downto 0);
begin
  process (clk, rst_n)
  begin
    if rst_n = '0' then
      cnt <= (others => '0');
    elsif rising_edge(clk) then
      if en = '1' then
        cnt <= cnt + 1;
      end if;
    end if;
  end process;

  q <= std_ulogic_vector(cnt);
end architecture rtl;
