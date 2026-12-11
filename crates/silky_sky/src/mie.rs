//! Lorenz–Mie 的严格解（只在测试里用）：拿来对 drops.rs、corona.rs 里的近似（Airy 理论、Fraunhofer 衍射加几何光学）

use std::f64::consts::PI;

#[derive(Clone, Copy)]
struct C(f64, f64);

impl C {
    fn add(self, o: C) -> C {
        C(self.0 + o.0, self.1 + o.1)
    }
    fn sub(self, o: C) -> C {
        C(self.0 - o.0, self.1 - o.1)
    }
    fn scale(self, k: f64) -> C {
        C(self.0 * k, self.1 * k)
    }
    fn div(self, o: C) -> C {
        let m = o.0 * o.0 + o.1 * o.1;
        C((self.0 * o.0 + self.1 * o.1) / m, (self.1 * o.0 - self.0 * o.1) / m)
    }
    fn norm2(self) -> f64 {
        self.0 * self.0 + self.1 * self.1
    }
}

/// Lorenz–Mie（Bohren & Huffman 的 BHMIE，实折射率）：尺度参数 x = 2πa/λ，离对日点的一串角上的散射，
/// 按每单位几何截面、每球面度（(|S1|² + |S2|²)/(2πx²)），与表的单位一样
pub(crate) fn mie(x: f64, m: f64, angles: &[f64]) -> Vec<f64> {
    let nstop = (x + 4.0 * x.cbrt() + 2.0) as usize;
    let nmx = nstop.max((m * x) as usize) + 16;
    let mx = m * x;
    let mut d = vec![0.0; nmx + 1];
    for n in (1..=nmx).rev() {
        let k = n as f64 / mx;
        d[n - 1] = k - 1.0 / (d[n] + k);
    }
    let (mut psi0, mut psi1) = (x.cos(), x.sin());
    let (mut chi0, mut chi1) = (-x.sin(), x.cos());
    let mut ab = Vec::with_capacity(nstop);
    for n in 1..=nstop {
        let nf = n as f64;
        let psi = (2.0 * nf - 1.0) * psi1 / x - psi0;
        let chi = (2.0 * nf - 1.0) * chi1 / x - chi0;
        let xi = C(psi, -chi);
        let xi1 = C(psi1, -chi1);
        let ta = d[n] / m + nf / x;
        let tb = m * d[n] + nf / x;
        let a = C(ta * psi - psi1, 0.0).div(xi.scale(ta).sub(xi1));
        let b = C(tb * psi - psi1, 0.0).div(xi.scale(tb).sub(xi1));
        ab.push((a, b));
        psi0 = psi1;
        psi1 = psi;
        chi0 = chi1;
        chi1 = chi;
    }
    angles
        .iter()
        .map(|&rho| {
            let mu = (PI - rho).cos();
            let (mut p0, mut p1) = (0.0, 1.0);
            let (mut s1, mut s2) = (C(0.0, 0.0), C(0.0, 0.0));
            for (k, &(a, b)) in ab.iter().enumerate() {
                let n = (k + 1) as f64;
                let pi = p1;
                let tau = n * mu * pi - (n + 1.0) * p0;
                let f = (2.0 * n + 1.0) / (n * (n + 1.0));
                s1 = s1.add(a.scale(pi).add(b.scale(tau)).scale(f));
                s2 = s2.add(a.scale(tau).add(b.scale(pi)).scale(f));
                let next = ((2.0 * n + 1.0) * mu * p1 - (n + 1.0) * p0) / n;
                p0 = p1;
                p1 = next;
            }
            (s1.norm2() + s2.norm2()) / (2.0 * PI * x * x)
        })
        .collect()
}
