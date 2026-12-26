set_units -time ps -capacitance fF
set_max_delay 100 -from [get_ports {late}] -to [get_ports {y*}]
set_load 2 [get_ports {y*}]
