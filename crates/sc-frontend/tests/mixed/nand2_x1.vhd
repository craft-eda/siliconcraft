library ieee;
use ieee.std_logic_1164.all;

entity nand2_x1 is
  port (
    a  : in  std_logic;
    b  : in  std_logic;
    zn : out std_logic
  );
end entity nand2_x1;

architecture rtl of nand2_x1 is
begin
  zn <= not (a and b);
end architecture rtl;
