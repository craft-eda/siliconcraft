library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity alu_numeric_std is
  port (
    op  : in  std_ulogic_vector(1 downto 0);
    a   : in  std_ulogic_vector(7 downto 0);
    b   : in  std_ulogic_vector(7 downto 0);
    y   : out std_ulogic_vector(7 downto 0);
    lt  : out std_ulogic
  );
end entity alu_numeric_std;

architecture rtl of alu_numeric_std is
begin
  process (all)
    variable ua, ub : unsigned(7 downto 0);
    variable sa, sb : signed(7 downto 0);
  begin
    ua := unsigned(a);
    ub := unsigned(b);
    sa := signed(a);
    sb := signed(b);
    lt <= '1' when sa < sb else '0';
    case op is
      when "00" =>
        y <= std_ulogic_vector(ua + ub);
      when "01" =>
        y <= std_ulogic_vector(ua - ub);
      when "10" =>
        y <= std_ulogic_vector(shift_left(ua, 1));
      when others =>
        y <= std_ulogic_vector(resize(ua(3 downto 0) * ub(3 downto 0), 8));
    end case;
  end process;
end architecture rtl;
