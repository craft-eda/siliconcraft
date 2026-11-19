//! What a file holds, counted by construct.

use crate::model::{Attr, Content, Instance, RtlInstance, Saif};

/// The numbers of constructs of a file. A reader of a file kind fills its own fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// `INSTANCE` constructs of a backward file.
    pub instances: u64,
    /// `VIRTUAL_INSTANCE` constructs.
    pub virtual_instances: u64,
    /// Net entries.
    pub nets: u64,
    /// Port entries.
    pub ports: u64,
    /// Leakage specifications.
    pub leakage_specs: u64,
    /// State-dependent or SDPD toggle constructs (`COND` groups of ports).
    pub cond_toggle_groups: u64,
    /// Path-dependent toggle constructs (`IOPATH` groups of ports).
    pub path_groups: u64,
    /// Entries (nets and ports) with each simple attribute, in the order of [`Attr`]:
    /// `T0 T1 TX TZ TB TC TG IG IK`.
    pub attrs: [u64; 9],
    /// `LIBRARY` constructs.
    pub libraries: u64,
    /// `MODULE` declarations.
    pub modules: u64,
    /// Instance declarations of an RTL forward file.
    pub rtl_instances: u64,
    /// Port mappings of an RTL forward file.
    pub port_mappings: u64,
    /// Net mappings of an RTL forward file.
    pub net_mappings: u64,
}

impl Stats {
    /// The counts with the name of the construct they count, in a fixed order. The names of
    /// the attributes are the keywords.
    #[must_use]
    pub fn named(&self) -> Vec<(&'static str, u64)> {
        let mut v = vec![
            ("INSTANCE", self.instances),
            ("VIRTUAL_INSTANCE", self.virtual_instances),
            ("net entry", self.nets),
            ("port entry", self.ports),
            ("LEAKAGE", self.leakage_specs),
            ("COND group", self.cond_toggle_groups),
            ("IOPATH group", self.path_groups),
        ];
        for (i, n) in self.attrs.iter().enumerate() {
            let a = ALL[i];
            v.push((a.keyword(), *n));
        }
        v.extend([
            ("LIBRARY", self.libraries),
            ("MODULE", self.modules),
            ("RTL INSTANCE", self.rtl_instances),
            ("RTL PORT mapping", self.port_mappings),
            ("RTL NET mapping", self.net_mappings),
        ]);
        v
    }
}

const ALL: [Attr; 9] = [
    Attr::T0,
    Attr::T1,
    Attr::Tx,
    Attr::Tz,
    Attr::Tb,
    Attr::Tc,
    Attr::Tg,
    Attr::Ig,
    Attr::Ik,
];

impl Saif {
    /// Counts the constructs of the file. The walk is iterative and takes time in proportion to
    /// the entries.
    #[must_use]
    pub fn stats(&self) -> Stats {
        let mut s = Stats::default();
        match &self.content {
            Content::Backward(top) => {
                let mut stack: Vec<&Instance> = top.iter().rev().collect();
                while let Some(i) = stack.pop() {
                    if i.virtual_type.is_some() {
                        s.virtual_instances += 1;
                    } else {
                        s.instances += 1;
                    }
                    s.nets += i.nets.len() as u64;
                    s.ports += i.ports.len() as u64;
                    s.leakage_specs += i.leakage.len() as u64;
                    for n in &i.nets {
                        for (a, _) in n.activity.iter() {
                            s.attrs[a as usize] += 1;
                        }
                    }
                    for p in &i.ports {
                        for (a, _) in p.activity.iter() {
                            s.attrs[a as usize] += 1;
                        }
                        s.cond_toggle_groups += p.cond.len() as u64;
                        s.path_groups += p.paths.len() as u64;
                    }
                    stack.extend(i.children.iter().rev());
                }
            }
            Content::Library(libs) => {
                s.libraries = libs.len() as u64;
                s.modules = libs.iter().map(|l| l.modules.len() as u64).sum();
            }
            Content::Rtl(top) => {
                let mut stack: Vec<&RtlInstance> = top.iter().rev().collect();
                while let Some(i) = stack.pop() {
                    s.rtl_instances += 1;
                    s.port_mappings += i.ports.len() as u64;
                    s.net_mappings += i.nets.len() as u64;
                    stack.extend(i.children.iter().rev());
                }
            }
        }
        s
    }
}
