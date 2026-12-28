#[cfg(compressed_ptrs)]
use super::PointerStorage;
use super::{P, PointerPair};

/// A target and flags published together.
///
/// Compressed links decode the target only on demand. Its tag stays private.
pub struct TaggedLink<A: 'static, B: 'static, const BIT: u32> {
    #[cfg(compressed_ptrs)]
    word: u64,
    #[cfg(compressed_ptrs)]
    marker: std::marker::PhantomData<PointerPair<A, B>>,
    #[cfg(not(compressed_ptrs))]
    flags: u32,
    #[cfg(not(compressed_ptrs))]
    target: PointerPair<A, B>,
}

impl<A, B, const BIT: u32> Copy for TaggedLink<A, B, BIT> {}
impl<A, B, const BIT: u32> Clone for TaggedLink<A, B, BIT> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, B, const BIT: u32> TaggedLink<A, B, BIT> {
    #[inline]
    pub fn new(flags: u32, target: PointerPair<A, B>) -> Self {
        const { assert!(BIT.is_power_of_two()) };
        assert_eq!(flags & BIT, 0, "link flags overlap its discriminant");
        #[cfg(compressed_ptrs)]
        {
            let (flags, key) = match target {
                PointerPair::Direct(parent) => (flags, P::key_opt(parent)),
                PointerPair::Indirect(record) => (flags | BIT, record.key()),
            };
            Self {
                word: u64::from(flags) | (u64::from(key) << 32),
                marker: std::marker::PhantomData,
            }
        }
        #[cfg(not(compressed_ptrs))]
        Self { flags, target }
    }

    #[inline]
    pub fn flags(self) -> u32 {
        #[cfg(compressed_ptrs)]
        return self.word as u32 & !BIT;
        #[cfg(not(compressed_ptrs))]
        return self.flags;
    }

    #[inline]
    pub fn set_flags(&mut self, flags: u32) {
        assert_eq!(flags & BIT, 0, "link flags overlap its discriminant");
        #[cfg(compressed_ptrs)]
        {
            let keep = !u64::from(!BIT);
            self.word = (self.word & keep) | u64::from(flags);
        }
        #[cfg(not(compressed_ptrs))]
        {
            self.flags = flags;
        }
    }

    #[inline]
    pub fn target(self) -> PointerPair<A, B> {
        #[cfg(compressed_ptrs)]
        {
            let ptr = std::num::NonZeroU32::new((self.word >> 32) as u32);
            if self.word as u32 & BIT == 0 {
                PointerPair::Direct(ptr.map(|p| super::ArenaPtr(p, std::marker::PhantomData)))
            } else {
                PointerPair::Indirect(super::ArenaPtr(
                    ptr.expect("record link is nonnull"),
                    std::marker::PhantomData,
                ))
            }
        }
        #[cfg(not(compressed_ptrs))]
        self.target
    }

    #[inline]
    pub fn indirect(self) -> Option<P<B>> {
        match self.target() {
            PointerPair::Direct(_) => None,
            PointerPair::Indirect(record) => Some(record),
        }
    }
}

// The only other source of a word is private, invariant storage of this
// exact link type. Neither a raw key nor a tag can be supplied separately.
#[cfg(compressed_ptrs)]
shared_pointer!([<A, B, const BIT: u32>] TaggedLink<A, B, BIT>, std::sync::atomic::AtomicU64,
    |link| link.word, |word| Self { word, marker: std::marker::PhantomData }
);

#[cfg(not(compressed_ptrs))]
impl<A, B, const BIT: u32> crate::frozen::SharedValue for TaggedLink<A, B, BIT> {
    crate::shared_fallback!(@body);
}
