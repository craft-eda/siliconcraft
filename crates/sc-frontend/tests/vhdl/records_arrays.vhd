library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity records_arrays is
  port (
    clk   : in  std_ulogic;
    we    : in  std_ulogic;
    waddr : in  std_ulogic_vector(1 downto 0);
    raddr : in  std_ulogic_vector(1 downto 0);
    wdata : in  std_ulogic_vector(15 downto 0);
    rdata : out std_ulogic_vector(15 downto 0);
    eq0   : out std_ulogic
  );
end entity records_arrays;

architecture rtl of records_arrays is
  type entry_t is record
    valid : std_ulogic;
    data  : std_ulogic_vector(15 downto 0);
  end record;
  constant ENTRY_ZERO : entry_t := (valid => '0', data => (others => '0'));
  type mem_t is array (0 to 3) of entry_t;
  signal mem : mem_t;
  signal swapped : std_ulogic_vector(15 downto 0);
begin
  process (all)
  begin
    for i in 0 to 1 loop
      swapped(i * 8 + 7 downto i * 8) <= wdata((1 - i) * 8 + 7 downto (1 - i) * 8);
    end loop;
  end process;

  process (clk)
  begin
    if rising_edge(clk) then
      if we = '1' then
        mem(to_integer(unsigned(waddr))) <= (valid => '1', data => swapped);
      end if;
    end if;
  end process;

  rdata <= mem(to_integer(unsigned(raddr))).data;
  eq0   <= '1' when mem(0) = ENTRY_ZERO else '0';
end architecture rtl;
