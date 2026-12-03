library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity case_match is
  port (
    req   : in  std_ulogic_vector(3 downto 0);
    grant : out std_ulogic_vector(1 downto 0);
    hit   : out std_ulogic
  );
end entity case_match;

architecture rtl of case_match is
begin
  hit <= '1' when std_match(req, "1--0") else '0';

  process (all)
  begin
    case? req is
      when "1---" => grant <= "11";
      when "01--" => grant <= "10";
      when "001-" => grant <= "01";
      when others => grant <= "00";
    end case?;
  end process;
end architecture rtl;
