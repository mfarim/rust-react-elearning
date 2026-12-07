//! Deterministic shuffling for exams: a 48-bit linear congruential generator seeded from the attempt
//! id, and a Fisher–Yates shuffle. The same attempt always gets the same question and option order, so
//! a student who reloads or resumes the exam sees the questions where they left them.

pub struct SeededRandom {
    seed: i64,
}

const MULTIPLIER: i64 = 0x5DEECE66D;
const ADDEND: i64 = 0xB;
const MASK: i64 = (1 << 48) - 1;

impl SeededRandom {
    pub fn new(seed: i64) -> Self {
        SeededRandom {
            seed: (seed ^ MULTIPLIER) & MASK,
        }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND)) & MASK;
        ((self.seed as u64) >> (48 - bits)) as i64 as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    pub fn next_int_bounded(&mut self, bound: i32) -> i32 {
        assert!(bound > 0);
        let mut r = self.next(31);
        let m = bound - 1;
        if bound & m == 0 {
            return ((bound as i64 * r as i64) >> 31) as i32;
        }
        let mut u = r;
        loop {
            r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31);
        }
    }
}

/// Fisher–Yates shuffle, walking from the end of the slice.
pub fn shuffle<T>(items: &mut [T], rnd: &mut SeededRandom) {
    let mut i = items.len();
    while i > 1 {
        let j = rnd.next_int_bounded(i as i32) as usize;
        items.swap(i - 1, j);
        i -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_the_reference_sequence() {
        // new Random(42).nextInt() == -1170105035, new Random(0).nextInt() == -1155484576
        assert_eq!(SeededRandom::new(42).next_int(), -1170105035);
        assert_eq!(SeededRandom::new(0).next_int(), -1155484576);
        assert_eq!(SeededRandom::new(42).next_int_bounded(10), 0);
        assert_eq!(SeededRandom::new(42).next_int_bounded(100), 30);
    }

    /// Reference orders for question seeds `attempt * 31` and option seeds `attempt * 17 + 12`.
    #[test]
    fn shuffles_to_the_reference_orders() {
        let cases: [(i64, [i32; 8], [&str; 5]); 4] = [
            (
                1,
                [14, 12, 11, 13, 16, 10, 17, 15],
                ["C", "E", "B", "A", "D"],
            ),
            (
                7,
                [14, 13, 11, 10, 16, 17, 12, 15],
                ["C", "D", "B", "A", "E"],
            ),
            (
                123,
                [15, 14, 11, 10, 17, 13, 12, 16],
                ["B", "C", "A", "D", "E"],
            ),
            (
                99999,
                [14, 17, 11, 16, 10, 12, 13, 15],
                ["E", "D", "B", "C", "A"],
            ),
        ];
        for (attempt, questions, options) in cases {
            let mut q: Vec<i32> = (10..18).collect();
            shuffle(&mut q, &mut SeededRandom::new(attempt * 31));
            assert_eq!(q, questions.to_vec(), "questions for attempt {attempt}");
            let mut o = vec!["A", "B", "C", "D", "E"];
            shuffle(&mut o, &mut SeededRandom::new(attempt * 17 + 12));
            assert_eq!(o, options.to_vec(), "options for attempt {attempt}");
        }
    }

    #[test]
    fn shuffle_is_deterministic_per_seed() {
        let mut a = vec![1, 2, 3, 4, 5, 6];
        let mut b = a.clone();
        shuffle(&mut a, &mut SeededRandom::new(31));
        shuffle(&mut b, &mut SeededRandom::new(31));
        assert_eq!(a, b);
        let mut sorted = a.clone();
        sorted.sort();
        assert_eq!(sorted, vec![1, 2, 3, 4, 5, 6]);
    }
}
