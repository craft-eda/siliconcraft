library ieee;
use ieee.std_logic_1164.all;

entity buf_x1 is
  port (
    a  : in  std_logic;
    en : in  std_logic := '1';
    z  : out std_logic
  );
end entity buf_x1;

architecture rtl of buf_x1 is
begin
  z <= a and en;
end architecture rtl;
