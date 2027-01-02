library ieee;
use ieee.std_logic_1164.all;

entity subprograms is
  port (
    a : in  std_ulogic_vector(7 downto 0);
    y : out std_ulogic_vector(7 downto 0);
    p : out std_ulogic
  );
end entity subprograms;

architecture rtl of subprograms is
  function bit_reverse(v : std_ulogic_vector; n : natural) return std_ulogic_vector is
    variable res : std_ulogic_vector(n - 1 downto 0);
  begin
    for i in 0 to n - 1 loop
      res(i) := v(n - 1 - i);
    end loop;
    return res;
  end function;

  procedure xor_parity(
    v : in  std_ulogic_vector(7 downto 0);
    o : out std_ulogic
  ) is
    variable acc : std_ulogic := '0';
  begin
    for i in 0 to 7 loop
      acc := acc xor v(i);
    end loop;
    o := acc;
  end procedure;
begin
  process (all)
    variable tmp : std_ulogic_vector(7 downto 0);
    variable par : std_ulogic;
  begin
    tmp := bit_reverse(a, 8);
    xor_parity(tmp, par);
    y <= tmp;
    p <= par;
  end process;
end architecture rtl;
