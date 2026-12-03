library ieee;
use ieee.std_logic_1164.all;

entity fsm_enum is
  port (
    clk   : in  std_ulogic;
    rst   : in  std_ulogic;
    start : in  std_ulogic;
    done  : in  std_ulogic;
    busy  : out std_ulogic
  );
end entity fsm_enum;

architecture rtl of fsm_enum is
  type state_t is (S_IDLE, S_RUN, S_FINISH);
  signal state, next_state : state_t;
begin
  process (clk)
  begin
    if rising_edge(clk) then
      if rst = '1' then
        state <= S_IDLE;
      else
        state <= next_state;
      end if;
    end if;
  end process;

  process (all)
  begin
    next_state <= state;
    busy <= '0';
    case state is
      when S_IDLE =>
        if start = '1' then
          next_state <= S_RUN;
        end if;
      when S_RUN =>
        busy <= '1';
        if done = '1' then
          next_state <= S_FINISH;
        end if;
      when S_FINISH =>
        next_state <= S_IDLE;
    end case;
  end process;
end architecture rtl;
