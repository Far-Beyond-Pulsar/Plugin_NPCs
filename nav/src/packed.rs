//! Many short lists in one piece of memory.

/// Lists that are read all the time and change seldom. They take what is in
/// them and an offset for each list, no more.
pub(crate) struct Packed<T> {
    /// Where each list starts in `all`, and after them where the last ends.
    starts: Box<[u32]>,
    /// List after list.
    all: Box<[T]>,
}

impl<T: Copy> Packed<T> {
    /// `lists` empty ones.
    pub fn new(lists: usize) -> Self {
        Self {
            starts: vec![0; lists + 1].into(),
            all: Box::default(),
        }
    }

    pub fn of(&self, list: u16) -> &[T] {
        let list = usize::from(list);
        &self.all[self.starts[list] as usize..self.starts[list + 1] as usize]
    }

    /// Put each at the end of its list, in the order they come. Everything is
    /// written again, so add what belongs together at once.
    pub fn add(&mut self, mut new: Vec<(u16, T)>) {
        if new.is_empty() {
            return;
        }
        // Those of one list stay in order.
        new.sort_by_key(|(list, _)| *list);
        self.write(self.all.len() + new.len(), |_| true, new);
    }

    /// Take out what is `gone`; whether there was any.
    pub fn remove(&mut self, gone: impl Fn(&T) -> bool) -> bool {
        let left = self.all.iter().filter(|&item| !gone(item)).count();
        if left == self.all.len() {
            return false;
        }
        self.write(left, |item| !gone(item), Vec::new());
        true
    }

    /// Write the lists again with what to `keep` and what is `new`, sorted by
    /// list: `len` in all.
    fn write(&mut self, len: usize, keep: impl Fn(&T) -> bool, new: Vec<(u16, T)>) {
        let mut all = Vec::with_capacity(len);
        let mut new = new.into_iter().peekable();
        let mut from = 0;
        for (end, list) in self.starts[1..].iter_mut().zip(0u16..) {
            let to = *end as usize;
            let old = self.all[from..to].iter().copied();
            all.extend(old.filter(|item| keep(item)));
            while let Some((_, item)) = new.next_if(|(of, _)| *of == list) {
                all.push(item);
            }
            from = to;
            *end = all.len() as u32;
        }
        debug_assert_eq!(all.len(), len, "something for a list there is not");
        self.all = all.into();
    }

    /// The heap memory it holds.
    pub fn bytes(&self) -> usize {
        size_of_val(&*self.starts) + size_of_val(&*self.all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever comes and goes, the lists are what lists of their own would
    /// be, in the same order.
    #[test]
    fn lists_are_the_same_as_apart() {
        const LISTS: u16 = 9;
        let mut state = 1u32;
        let mut any = |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % below
        };
        let mut packed: Packed<u32> = Packed::new(usize::from(LISTS));
        let mut apart: Vec<Vec<u32>> = vec![Vec::new(); usize::from(LISTS)];
        let mut next = 0u32;
        for _ in 0..500 {
            if any(3) == 0 {
                let (of, which) = (any(4) + 2, any(2));
                let gone = |item: &u32| item % of == which;
                let some = apart.iter().flatten().any(gone);
                assert_eq!(packed.remove(gone), some);
                apart.iter_mut().for_each(|list| list.retain(|i| !gone(i)));
            } else {
                let mut new = Vec::new();
                for _ in 0..any(6) {
                    let list = any(u32::from(LISTS)) as u16;
                    new.push((list, next));
                    apart[usize::from(list)].push(next);
                    next += 1;
                }
                packed.add(new);
            }
            for (list, apart) in (0..LISTS).zip(&apart) {
                assert_eq!(packed.of(list), &apart[..]);
            }
            let count: usize = apart.iter().map(Vec::len).sum();
            assert_eq!(packed.bytes(), (count + usize::from(LISTS) + 1) * 4);
        }
        assert!(next > 500, "{next} came");
    }
}
