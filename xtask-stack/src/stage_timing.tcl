# The tables of `bench stage-timing`: read after the design, the constraints and the parasitics
# are set up. Prints lines that start with `ST_`.

proc st_hpwl {net} {
  set xl 1e18; set yl 1e18; set xh -1e18; set yh -1e18; set n 0
  foreach it [$net getITerms] {
    set bb [[$it getInst] getBBox]
    set x [expr {([$bb xMin] + [$bb xMax]) / 2.0}]
    set y [expr {([$bb yMin] + [$bb yMax]) / 2.0}]
    if {$x < $xl} { set xl $x }; if {$x > $xh} { set xh $x }
    if {$y < $yl} { set yl $y }; if {$y > $yh} { set yh $y }
    incr n
  }
  foreach bt [$net getBTerms] {
    set bb [$bt getBBox]
    set x [expr {([$bb xMin] + [$bb xMax]) / 2.0}]
    set y [expr {([$bb yMin] + [$bb yMax]) / 2.0}]
    if {$x < $xl} { set xl $x }; if {$x > $xh} { set xh $x }
    if {$y < $yl} { set yl $y }; if {$y > $yh} { set yh $y }
    incr n
  }
  if {$n < 2} { return 0.0 }
  return [expr {(($xh - $xl) + ($yh - $yl)) / $::st_dbu}]
}

proc st_median {l} {
  set l [lsort -real $l]
  return [lindex $l [expr {([llength $l] - 1) / 2}]]
}

set st_block [ord::get_db_block]
set st_dbu [expr {double([$st_block getDbUnitsPerMicron])}]

# The nets of the clock network, by the timer (odb nets of `sta::find_all_clk_nets`), so both flows count the same nets whatever
# signal type their DEF gives them.
proc st_key {n} { return [string map [list "\\" ""] $n] }
set st_clknets [dict create]
foreach n [sta::find_all_clk_nets] { dict set st_clknets [st_key [$n getName]] 1 }

# Design wirelength: signal nets without the clock nets, and the clock nets apart.
set st_total 0.0
set st_clk_total 0.0
set st_netlen [dict create]
foreach net [$st_block getNets] {
  set ty [$net getSigType]
  if {$ty ne "SIGNAL" && $ty ne "CLOCK"} { continue }
  set h [st_hpwl $net]
  dict set st_netlen [$net getName] $h
  if {$ty eq "CLOCK" || [dict exists $st_clknets [st_key [$net getName]]]} {
    set st_clk_total [expr {$st_clk_total + $h}]
  } else {
    set st_total [expr {$st_total + $h}]
  }
}
puts [format "ST_HPWL_UM %.0f clock_um %.0f" $st_total $st_clk_total]

# Clock latency at the register clock pins. This runs before the paths are enumerated: it is
# the first query of arrivals after the parasitics and the latencies of the ports are set, so
# the paths below are timed in that same state.
if {$::st_propagated} {
  set arr {}
  foreach pin [all_registers -edge_triggered -clock_pins] {
    set a [get_property $pin arrival_max_rise]
    if {$a ne ""} { lappend arr $a }
  }
  set arr [lsort -real $arr]
  if {[llength $arr] == 0} {
    puts "ST_CLOCK none"
  } else {
    set mn [lindex $arr 0]; set mx [lindex $arr end]; set md [st_median $arr]
    puts [format "ST_CLOCK sinks %d min_ps %.1f max_ps %.1f median_ps %.1f skew_ps %.1f" [llength $arr] [expr {$mn * $::st_unit_ps}] [expr {$mx * $::st_unit_ps}] [expr {$md * $::st_unit_ps}] [expr {($mx - $mn) * $::st_unit_ps}]]
    report_clock_skew -setup -digits 4
  }
}

# Setup figures.
set st_wns [sta::worst_slack_cmd max]
set st_tns [sta::total_negative_slack_cmd max]
set st_viol 0
foreach pe [find_timing_paths -path_delay max -group_path_count 100000 -slack_max 0 -unique_paths_to_endpoint] { incr st_viol }
puts [format "ST_SETUP wns_ps %.1f tns_ps %.1f violators %d" [expr {[sta::time_sta_ui $st_wns] * $::st_unit_ps}] [expr {[sta::time_sta_ui $st_tns] * $::st_unit_ps}] $st_viol]

# The worst paths as text, then split (`stage_paths.tcl`).
set st_file $::st_dir/paths.txt
report_checks -path_delay max -group_path_count $::st_paths -sort_by_slack -format full_clock_expanded -fields {input_pins slew cap fanout} -digits 4 > $st_file
set st_fh [open $st_file r]
set st_text [read $st_fh]
close $st_fh

# A buffer is a cell whose Liberty function is the identity of one input.
set st_bufs [dict create]
proc st_is_buf {cell} {
  global st_bufs
  if {![dict exists $st_bufs $cell]} {
    set lc [lindex [get_lib_cells */$cell] 0]
    dict set st_bufs $cell [expr {$lc ne "" && [$lc is_buffer]}]
  }
  return [dict get $st_bufs $cell]
}

# The length of the net a pin drives, in um: the half perimeter of its pins.
proc st_pin_len {pin} {
  global st_block st_netlen
  set it [$st_block findITerm $pin]
  if {$it eq "NULL" || $it eq ""} {
    set esc [string map {[ \\[ ] \\]} $pin]
    set it [$st_block findITerm $esc]
  }
  if {$it eq "NULL" || $it eq ""} { return 0.0 }
  set net [$it getNet]
  if {$net eq "NULL" || $net eq ""} { return 0.0 }
  return [st_hpwl $net]
}

set st_rows [st_split $st_text]
set st_i 0
set st_sum {0 0 0 0 0 0 0 0 0}
foreach r $st_rows {
  lassign $r sp ep slack launch capture stages port_start
  incr st_i
  set cell_d 0.0; set wire_d 0.0; set bufs 0; set len 0.0; set long_d 0.0; set long_n 0
  foreach s $stages {
    lassign $s cd wd l b
    set cell_d [expr {$cell_d + $cd}]
    set wire_d [expr {$wire_d + $wd}]
    set bufs [expr {$bufs + $b}]
    set len [expr {$len + $l}]
    if {$l > 100.0} { set long_d [expr {$long_d + $cd + $wd}]; incr long_n }
  }
  set u $::st_unit_ps
  set sk "-"
  if {$launch ne "" && $capture ne ""} { set sk [format %.1f [expr {($launch - $capture) * $u}]] }
  set la [expr {$launch eq "" ? "-" : [format %.1f [expr {$launch * $u}]]}]
  set ca [expr {$capture eq "" ? "-" : [format %.1f [expr {$capture * $u}]]}]
  if {$st_i == 1} {
    foreach s $stages {
      lassign $s cd wd l b cell fo inst
      puts [format "ST_STAGE cell_ps %.1f wire_ps %.1f net_um %.0f fanout %s %s %s" [expr {$cd * $u}] [expr {$wd * $u}] $l $fo [regsub {^.*__} $cell {}] $inst]
    }
  }
  set st_sum [list [expr {[lindex $st_sum 0] + $cell_d * $u}] [expr {[lindex $st_sum 1] + $wire_d * $u}] [expr {[lindex $st_sum 2] + $bufs}] [expr {[lindex $st_sum 3] + [llength $stages]}] [expr {[lindex $st_sum 4] + $len}] [expr {[lindex $st_sum 5] + $long_d * $u}] [expr {[lindex $st_sum 6] + 1}] [expr {[lindex $st_sum 7] + $long_n}] [expr {[lindex $st_sum 8] + $port_start}]]
  puts [format "ST_PATH %d slack_ps %.1f launch_ps %s capture_ps %s skew_ps %s cell_ps %.1f wire_ps %.1f bufs %d stages %d len_um %.0f long_ps %.1f long_nets %d start %s end %s port_start %d" $st_i [expr {$slack * $u}] $la $ca $sk [expr {$cell_d * $u}] [expr {$wire_d * $u}] $bufs [llength $stages] $len [expr {$long_d * $u}] $long_n $sp $ep $port_start]
}

lassign $st_sum sc sw sb ss sl sld sn sln spt
if {$sn > 0} {
  set tot [expr {$sc + $sw}]
  puts [format "ST_MEAN paths %d cell_ps %.0f wire_ps %.0f bufs %.1f stages %.1f len_um %.0f long_share %.3f long_nets %.1f port_starts %d" $sn [expr {$sc / $sn}] [expr {$sw / $sn}] [expr {$sb / $sn}] [expr {$ss / $sn}] [expr {$sl / $sn}] [expr {$sld / $tot}] [expr {$sln / $sn}] $spt]
}
