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

# Design wirelength.
set st_total 0.0
set st_netlen [dict create]
foreach net [$st_block getNets] {
  if {[$net getSigType] ne "SIGNAL" && [$net getSigType] ne "CLOCK"} { continue }
  set h [st_hpwl $net]
  dict set st_netlen [$net getName] $h
  if {[$net getSigType] eq "SIGNAL"} { set st_total [expr {$st_total + $h}] }
}
puts [format "ST_HPWL_UM %.0f" $st_total]

# Clock latency at the register clock pins.
if {$::st_propagated} {
  set arr {}
  foreach pin [all_registers -edge_triggered -clock_pins] {
    set a [get_property $pin arrival_max_rise]
    if {$a ne ""} { lappend arr $a }
  }
  set arr [lsort -real $arr]
  set mn [lindex $arr 0]; set mx [lindex $arr end]; set md [st_median $arr]
  puts [format "ST_CLOCK sinks %d min_ps %.1f max_ps %.1f median_ps %.1f skew_ps %.1f" [llength $arr] [expr {$mn * $::st_unit_ps}] [expr {$mx * $::st_unit_ps}] [expr {$md * $::st_unit_ps}] [expr {($mx - $mn) * $::st_unit_ps}]]
  report_clock_skew -setup -digits 4
}

# Setup figures.
set st_wns [sta::worst_slack_cmd max]
set st_tns [sta::total_negative_slack_cmd max]
set st_viol 0
foreach pe [find_timing_paths -path_delay max -group_path_count 100000 -slack_max 0 -unique_paths_to_endpoint] { incr st_viol }
puts [format "ST_SETUP wns_ps %.1f tns_ps %.1f violators %d" [expr {[sta::time_sta_ui $st_wns] * $::st_unit_ps}] [expr {[sta::time_sta_ui $st_tns] * $::st_unit_ps}] $st_viol]

# The worst paths as text, then parsed.
set st_file $::st_dir/paths.txt
report_checks -path_delay max -group_path_count $::st_paths -sort_by_slack -format full_clock_expanded -fields {input_pins slew cap fanout} -digits 4 > $st_file
set st_fh [open $st_file r]
set st_text [read $st_fh]
close $st_fh
set st_lines [split $st_text "\n"]

set st_res {}
set st_cur {}
foreach line $st_lines {
  if {[string match "Startpoint:*" $line]} {
    if {[llength $st_cur] > 0} { lappend st_res $st_cur }
    set st_cur [list $line]
  } elseif {[llength $st_cur] > 0} {
    lappend st_cur $line
  }
}
if {[llength $st_cur] > 0} { lappend st_res $st_cur }

proc st_is_buf {cell} {
  return [regexp {__(buf|clkbuf|dlygate|dlymetal)_} $cell]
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

set st_rows {}
foreach p $st_res {
  set sp [lindex [split [lindex $p 0]] 1]
  set ep ""
  set slack ""
  set in_data 1
  set seen_launch 0
  set launch ""
  set capture ""
  set edge_t 0.0
  # stages: list of {cell_delay wire_delay length buffer}
  set stages {}
  foreach line $p {
    if {[string match "Endpoint:*" $line]} { set ep [lindex [split $line] 1] }
    if {[regexp {^\s+(\S+)\s+slack \((\w+)\)} $line -> s v]} { set slack $s }
    if {[regexp {^\s+(\S+)\s+(\S+)\s+clock \S+ \((rise|fall) edge\)} $line -> d t]} { set edge_t $t }
    if {[regexp {data arrival time} $line]} { set in_data 0 }
    if {[regexp {^\s+(\d+)\s+(\S+)\s+(\S+)\s+(\S+)\s+(\S+)\s+([\^v])\s+(\S+)\s+\((\S+)\)} $line -> fo cap sl d t ed pin cell]} {
      set kind out
    } elseif {[regexp {^\s+(\S+)\s+(\S+)\s+(\S+)\s+([\^v])\s+(\S+)\s+\((\S+)\)} $line -> sl d t ed pin cell]} {
      set kind in
    } else { continue }
    set inst [file dirname $pin]
    if {$in_data} {
      if {$seen_launch} {
        if {$kind eq "out"} {
          lappend stages [list [expr {double($d)}] 0.0 [st_pin_len $pin] [st_is_buf $cell] $cell $fo $inst]
        } elseif {[llength $stages] > 0} {
          set last [lindex $stages end]
          lset last 1 [expr {[lindex $last 1] + double($d)}]
          lset stages end $last
        }
      } elseif {$kind eq "in" && $inst eq $sp} {
        set launch $t
        set seen_launch 1
      }
    } elseif {$kind eq "in" && $inst eq $ep && $capture eq ""} {
      set capture [expr {double($t) - double($edge_t)}]
    }
  }
  lappend st_rows [list $sp $ep $slack $launch $capture $stages]
}
set st_i 0
set st_sum {0 0 0 0 0 0 0 0}
foreach r $st_rows {
  lassign $r sp ep slack launch capture stages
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
      puts [format "ST_STAGE cell_ps %.1f wire_ps %.1f net_um %.0f fanout %s %s %s" [expr {$cd * $u}] [expr {$wd * $u}] $l $fo [string range $cell 16 end] $inst]
    }
  }
  set st_sum [list [expr {[lindex $st_sum 0] + $cell_d * $u}] [expr {[lindex $st_sum 1] + $wire_d * $u}] [expr {[lindex $st_sum 2] + $bufs}] [expr {[lindex $st_sum 3] + [llength $stages]}] [expr {[lindex $st_sum 4] + $len}] [expr {[lindex $st_sum 5] + $long_d * $u}] [expr {[lindex $st_sum 6] + 1}] [expr {[lindex $st_sum 7] + $long_n}]]
  puts [format "ST_PATH %d slack_ps %.1f launch_ps %s capture_ps %s skew_ps %s cell_ps %.1f wire_ps %.1f bufs %d stages %d len_um %.0f long_ps %.1f long_nets %d start %s end %s" $st_i [expr {$slack * $u}] $la $ca $sk [expr {$cell_d * $u}] [expr {$wire_d * $u}] $bufs [llength $stages] $len [expr {$long_d * $u}] $long_n $sp $ep]
}

lassign $st_sum sc sw sb ss sl sld sn sln
if {$sn > 0} {
  set tot [expr {$sc + $sw}]
  puts [format "ST_MEAN paths %d cell_ps %.0f wire_ps %.0f bufs %.1f stages %.1f len_um %.0f long_share %.3f long_nets %.1f" $sn [expr {$sc / $sn}] [expr {$sw / $sn}] [expr {$sb / $sn}] [expr {$ss / $sn}] [expr {$sl / $sn}] [expr {$sld / $tot}] [expr {$sln / $sn}]]
}
