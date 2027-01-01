//! Shared buffering for digests with fixed-size compression blocks.
#[derive(Clone)]
pub struct Blocks<const N: usize> {
    tail: [u8; N],
    len: u128,
}

impl<const N: usize> Default for Blocks<N> {
    fn default() -> Self {
        Self {
            tail: [0; N],
            len: 0,
        }
    }
}

impl<const N: usize> Blocks<N> {
    pub fn update(&mut self, mut data: &[u8], mut compress: impl FnMut(&[u8; N])) {
        let used = self.len as usize % N;
        self.len = self.len.wrapping_add(data.len() as u128);
        if used != 0 {
            let n = data.len().min(N - used);
            self.tail[used..used + n].copy_from_slice(&data[..n]);
            if used + n < N {
                return;
            }
            compress(&self.tail);
            data = &data[n..];
        }
        let (blocks, tail) = data.as_chunks::<N>();
        for block in blocks {
            compress(block);
        }
        self.tail[..tail.len()].copy_from_slice(tail);
    }

    pub fn finish<const L: usize>(
        mut self,
        length: impl FnOnce(u128) -> [u8; L],
        mut compress: impl FnMut(&[u8; N]),
    ) {
        let used = self.len as usize % N;
        let bits = length(self.len.wrapping_mul(8));
        let start = N - bits.len();
        self.tail[used] = 0x80;
        self.tail[used + 1..].fill(0);
        if used >= start {
            compress(&self.tail);
            self.tail.fill(0);
        }
        self.tail[start..].copy_from_slice(&bits);
        compress(&self.tail);
    }
}
