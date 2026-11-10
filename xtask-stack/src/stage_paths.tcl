# The split of the text of `report_checks -format full_clock_expanded`, one path at a time.
# `st_split text` returns one list per path: {start end slack launch capture stages port_start}.
# A stage is {cell_delay wire_delay length buffer cell fanout instance}; times are in the unit of
# the timer. The launch and the capture are the clock latency at the clock pin of the register
# (its time minus the time of its clock edge), or the `clock network delay` line when the path
# starts at an input port or ends at an output port. The caller defines `st_pin_len pin` and
# `st_is_buf cell`.

proc st_split {text} {
  set res {}
  set cur {}
  foreach line [split $text "\n"] {
    if {[string match "Startpoint:*" $line]} {
      if {[llength $cur] > 0} { lappend res $cur }
      set cur [list $line]
    } elseif {[llength $cur] > 0} {
      lappend cur $line
    }
  }
  if {[llength $cur] > 0} { lappend res $cur }
  set rows {}
  foreach p $res { lappend rows [st_one $p] }
  return $rows
}

proc st_one {p} {
  set head [lindex $p 0]
  set sp [lindex [split $head] 1]
  set port_start [expr {[string match "*(input port*" $head] || [string match "*(inout port*" $head]}]
  set ep ""
  set slack ""
  set in_data 1
  set seen_launch $port_start
  set launch ""
  set capture ""
  set edge_t 0.0
  set net_t ""
  # stages: list of {cell_delay wire_delay length buffer cell fanout instance}
  set stages {}
  set port_wire 0.0
  foreach line $p {
    if {[string match "Endpoint:*" $line]} { set ep [lindex [split $line] 1] }
    if {[regexp {^\s+(\S+)\s+slack \((\w+)\)} $line -> s v]} { set slack $s }
    if {[regexp {^\s*(\S+)\s+(\S+)\s+clock \S+ \((rise|fall) edge\)} $line -> d t]} { set edge_t $t }
    if {[regexp {^\s*(\S+)\s+(\S+)\s+clock network delay \(\w+\)} $line -> d t]} {
      if {$in_data} { if {$port_start} { set launch [expr {double($d)}] } } else { set net_t [expr {double($d)}] }
    }
    if {[regexp {data arrival time} $line]} { set in_data 0 }
    if {[regexp {^\s*(\d+)\s+(\S+)\s+(\S+)\s+(\S+)\s+(\S+)\s+([\^v])\s+(\S+)\s+\((\S+)\)} $line -> fo cap sl d t ed pin cell]} {
      set kind out
    } elseif {[regexp {^\s*(\S+)\s+(\S+)\s+(\S+)\s+([\^v])\s+(\S+)\s+\((\S+)\)} $line -> sl d t ed pin cell]} {
      set kind in
    } else { continue }
    set inst [file dirname $pin]
    if {$in_data} {
      if {$seen_launch} {
        if {$kind eq "out" && $cell eq "in"} {
          # The input port with its fanout and load: its delay is a wire before the first cell.
          set port_wire [expr {$port_wire + double($d)}]
        } elseif {$kind eq "out"} {
          lappend stages [list [expr {double($d)}] 0.0 [st_pin_len $pin] [st_is_buf $cell] $cell $fo $inst]
        } elseif {[llength $stages] > 0} {
          set last [lindex $stages end]
          lset last 1 [expr {[lindex $last 1] + double($d)}]
          lset stages end $last
        } else {
          # The wire from the input port to the first cell.
          set port_wire [expr {$port_wire + double($d)}]
        }
      } elseif {$kind eq "in" && $inst eq $sp} {
        set launch [expr {double($t) - double($edge_t)}]
        set seen_launch 1
      }
    } elseif {$kind eq "in" && $inst eq $ep && $capture eq ""} {
      set capture [expr {double($t) - double($edge_t)}]
    }
  }
  if {$capture eq "" && $net_t ne ""} { set capture $net_t }
  if {$port_wire != 0.0} {
    if {[llength $stages] > 0} {
      set first [lindex $stages 0]
      lset first 1 [expr {[lindex $first 1] + $port_wire}]
      lset stages 0 $first
    }
  }
  return [list $sp $ep $slack $launch $capture $stages $port_start]
}
