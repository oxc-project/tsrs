use super::{ArenaPtr, PointerPair};

/// A target and flags published together.
pub struct TaggedLink<'owner, A, B, const BIT: u32> {
    value: LinkValue<'owner, A, B>,
}

// Keep flags beside the discriminant, leaving one word for the borrow.
enum LinkValue<'owner, A, B> {
    Direct(u32, Option<ArenaPtr<'owner, A>>),
    Indirect(u32, ArenaPtr<'owner, B>),
}
impl<A, B> Copy for LinkValue<'_, A, B> {}
impl<A, B> Clone for LinkValue<'_, A, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, B, const BIT: u32> Copy for TaggedLink<'_, A, B, BIT> {}
impl<A, B, const BIT: u32> Clone for TaggedLink<'_, A, B, BIT> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'owner, A, B, const BIT: u32> TaggedLink<'owner, A, B, BIT> {
    #[inline]
    pub fn new(flags: u32, target: PointerPair<'owner, A, B>) -> Self {
        const { assert!(BIT.is_power_of_two()) };
        assert_eq!(flags & BIT, 0, "link flags overlap its discriminant");
        let value = match target {
            PointerPair::Direct(link) => LinkValue::Direct(flags, link),
            PointerPair::Indirect(link) => LinkValue::Indirect(flags, link),
        };
        Self { value }
    }

    #[inline]
    pub fn flags(self) -> u32 {
        match self.value {
            LinkValue::Direct(flags, _) | LinkValue::Indirect(flags, _) => flags,
        }
    }

    #[inline]
    pub fn set_flags(&mut self, flags: u32) {
        assert_eq!(flags & BIT, 0, "link flags overlap its discriminant");
        match &mut self.value {
            LinkValue::Direct(word, _) | LinkValue::Indirect(word, _) => *word = flags,
        }
    }

    #[inline]
    pub fn target(self) -> PointerPair<'owner, A, B> {
        match self.value {
            LinkValue::Direct(_, p) => PointerPair::Direct(p),
            LinkValue::Indirect(_, p) => PointerPair::Indirect(p),
        }
    }

    #[inline]
    pub fn indirect(self) -> Option<ArenaPtr<'owner, B>> {
        match self.target() {
            PointerPair::Direct(_) => None,
            PointerPair::Indirect(record) => Some(record),
        }
    }
}

impl<A, B, const BIT: u32> crate::frozen::SharedValue for TaggedLink<'_, A, B, BIT> {
    crate::shared_fallback!(@body);
}
