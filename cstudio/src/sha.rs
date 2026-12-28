//! SHA-256 dont l'avancement se note sur le disque : un téléchargement de 60 Go repris le lendemain reste vérifié en entier.

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[derive(Clone)]
pub struct Sha {
    h: [u32; 8],
    len: u64,
    rest: Vec<u8>,
}
impl Default for Sha {
    fn default() -> Self {
        Sha { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], len: 0, rest: vec![] }
    }
}

impl Sha {
    pub fn add(&mut self, mut b: &[u8]) {
        self.len += b.len() as u64;
        if !self.rest.is_empty() {
            let n = (64 - self.rest.len()).min(b.len());
            self.rest.extend_from_slice(&b[..n]);
            b = &b[n..];
            if self.rest.len() == 64 {
                let r = std::mem::take(&mut self.rest);
                self.block(&r);
            }
        }
        let mut it = b.chunks_exact(64);
        for c in &mut it {
            self.block(c);
        }
        self.rest.extend_from_slice(it.remainder());
    }

    fn block(&mut self, b: &[u8]) {
        let mut w = [0u32; 64];
        for (w, b) in w.iter_mut().zip(b.chunks_exact(4)) {
            *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let t1 = h.wrapping_add(s1).wrapping_add(e & f ^ !e & g).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add(a & b ^ a & c ^ b & c);
            (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (h, v) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *h = h.wrapping_add(v);
        }
    }

    pub fn end(mut self) -> String {
        let bits = self.len * 8;
        let mut tail = std::mem::take(&mut self.rest);
        tail.push(0x80);
        tail.resize((tail.len() + 8).next_multiple_of(64) - 8, 0);
        tail.extend(bits.to_be_bytes());
        tail.chunks_exact(64).for_each(|c| self.block(c));
        self.h.iter().map(|v| format!("{v:08x}")).collect()
    }

    /// L'avancement en une ligne de texte.
    pub fn save(&self) -> String {
        let h: String = self.h.iter().map(|v| format!("{v:08x}")).collect();
        let r: String = self.rest.iter().map(|v| format!("{v:02x}")).collect();
        format!("{h}:{}:{r}", self.len)
    }
    pub fn load(s: &str) -> Option<Sha> {
        let mut p = s.split(':');
        let (h, len, r) = (p.next()?, p.next()?.parse().ok()?, p.next()?);
        if h.len() != 64 || r.len() % 2 != 0 || r.len() >= 128 || !s.is_ascii() {
            return None;
        }
        let mut v = [0; 8];
        for (i, v) in v.iter_mut().enumerate() {
            *v = u32::from_str_radix(&h[i * 8..][..8], 16).ok()?;
        }
        let rest = (0..r.len() / 2).map(|i| u8::from_str_radix(&r[i * 2..][..2], 16).ok()).collect::<Option<Vec<_>>>()?;
        (len % 64 == rest.len() as u64).then_some(Sha { h: v, len, rest })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values_even_after_a_pause() {
        let of = |b: &[u8]| {
            let mut s = Sha::default();
            s.add(b);
            s.end()
        };
        assert_eq!(of(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(of(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(of(&[b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        for cut in [0, 1, 63, 64, 65, 119, 1000] {
            let data: Vec<u8> = (0..1000u32).map(|i| (i * 31) as u8).collect();
            let mut s = Sha::default();
            s.add(&data[..cut]);
            let mut s = Sha::load(&s.save()).unwrap();
            s.add(&data[cut..]);
            assert_eq!(s.end(), of(&data));
        }
        assert!(Sha::load("abc:1:").is_none() && Sha::load("").is_none());
    }
}
