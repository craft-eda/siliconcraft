#[derive(Clone)]
pub struct Aag {
    pub ni: usize,
    pub max_var: u32,
    pub ands: Vec<(u32, u32, u32)>,
    pub out: u32,
    pub q: Option<usize>,
}
impl Aag {
    pub fn read(s: &str) -> Aag {
        let mut it = s.lines();
        let h: Vec<&str> = it.next().unwrap().split_whitespace().collect();
        let (m, i, l, o, a): (u32, usize, usize, usize, usize) = (
            h[1].parse().unwrap(), h[2].parse().unwrap(), h[3].parse().unwrap(), h[4].parse().unwrap(), h[5].parse().unwrap());
        assert!(l == 0 && o == 1);
        for _ in 0..i { it.next(); }
        let out: u32 = it.next().unwrap().trim().parse().unwrap();
        let mut ands = Vec::new();
        for _ in 0..a {
            let v: Vec<u32> = it.next().unwrap().split_whitespace().map(|x| x.parse().unwrap()).collect();
            ands.push((v[0], v[1], v[2]));
        }
        let mut q = None;
        for line in it {
            if let Some(r) = line.strip_prefix('i') {
                let mut p = r.split_whitespace();
                let k: usize = p.next().unwrap().parse().unwrap();
                if p.next() == Some("q") { q = Some(k); }
            }
        }
        Aag { ni: i, max_var: m, ands, out, q }
    }
}
