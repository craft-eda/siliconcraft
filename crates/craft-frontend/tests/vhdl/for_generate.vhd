library ieee;
use ieee.std_logic_1164.all;

entity for_generate is
  generic (
    STAGES : positive := 3;
    INVERT : boolean := true
  );
  port (
    clk : in  std_ulogic;
    d   : in  std_ulogic_vector(3 downto 0);
    q   : out std_ulogic_vector(3 downto 0)
  );
end entity for_generate;

architecture rtl of for_generate is
  type pipe_t is array (0 to STAGES) of std_ulogic_vector(3 downto 0);
  signal pipe : pipe_t;
begin
  gen_inv : if INVERT generate
    pipe(0) <= not d;
  else generate
    pipe(0) <= d;
  end generate gen_inv;

  gen_pipe : for i in 0 to STAGES - 1 generate
    process (clk)
    begin
      if rising_edge(clk) then
        pipe(i + 1) <= pipe(i);
      end if;
    end process;
  end generate gen_pipe;

  q <= pipe(STAGES);
end architecture rtl;
