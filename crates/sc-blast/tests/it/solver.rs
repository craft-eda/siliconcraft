//! A small solver: unit propagation and a split on the first open literal. The crate has no
//! dependency, and the clauses of these tests are few.

/// Whether an assignment satisfies all clauses.
pub(crate) fn solve(clauses: &[Vec<i32>]) -> bool {
    let vars = clauses.iter().flatten().map(|l| l.unsigned_abs()).max();
    search(clauses, &mut vec![0; vars.unwrap_or(0) as usize + 1])
}

/// The value of a literal: 1 is true, -1 is false, 0 is open.
fn value(values: &[i32], lit: i32) -> i32 {
    values[lit.unsigned_abs() as usize] * lit.signum()
}

fn search(clauses: &[Vec<i32>], values: &mut [i32]) -> bool {
    let mut made = Vec::new();
    let answer = loop {
        let mut unit = None;
        let mut open = None;
        let mut conflict = false;
        for clause in clauses {
            if clause.iter().any(|&l| value(values, l) == 1) {
                continue;
            }
            let mut free = clause.iter().filter(|&&l| value(values, l) == 0);
            match (free.next(), free.next()) {
                (None, _) => conflict = true,
                (Some(&l), None) => unit = Some(l),
                (Some(&l), Some(_)) => open = Some(l),
            }
        }
        if conflict {
            break false;
        }
        if let Some(l) = unit {
            values[l.unsigned_abs() as usize] = l.signum();
            made.push(l);
            continue;
        }
        let Some(l) = open else { break true };
        let v = l.unsigned_abs() as usize;
        values[v] = 1;
        let mut answer = search(clauses, values);
        values[v] = -1;
        answer = answer || search(clauses, values);
        values[v] = 0;
        break answer;
    };
    for l in made {
        values[l.unsigned_abs() as usize] = 0;
    }
    answer
}
