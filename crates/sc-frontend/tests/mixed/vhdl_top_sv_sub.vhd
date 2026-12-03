library ieee;
use ieee.std_logic_1164.all;

entity vhdl_top_sv_sub is
  port (
    clk   : in  std_logic;
    rst_n : in  std_logic;
    en    : in  std_logic;
    d     : in  std_logic_vector(7 downto 0);
    q     : out std_logic_vector(7 downto 0);
    q_neg : out std_logic_vector(7 downto 0)
  );
end entity vhdl_top_sv_sub;

architecture rtl of vhdl_top_sv_sub is
  component ff_async_reset is
    port (
      clk   : in  std_logic;
      rst_n : in  std_logic;
      en    : in  std_logic;
      d     : in  std_logic_vector(7 downto 0);
      q     : out std_logic_vector(7 downto 0);
      q_neg : out std_logic_vector(7 downto 0)
    );
  end component;

  signal d_inv : std_logic_vector(7 downto 0);
  signal q_raw : std_logic_vector(7 downto 0);
begin
  d_inv <= not d;

  u_ff : ff_async_reset
    port map (
      clk   => clk,
      rst_n => rst_n,
      en    => en,
      d     => d_inv,
      q     => q_raw,
      q_neg => q_neg
    );

  q <= not q_raw;
end architecture rtl;
