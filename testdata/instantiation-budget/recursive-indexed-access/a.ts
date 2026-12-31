// Comparing the array elements computes variance for Find. Against never, the
// conditional can fail before the checker expands the recursive indexed access.
// Go visits the indexed access first and charges that work to the TS2589 budget.
type Find<T> = 0 extends 1 & T ? never :
    T extends object ?
        | (T extends { id: string } ? T : never)
        | { [K in keyof T]: Find<T[K]> }[keyof T]
    : never;
function check<T, U>(x: Find<T>, y: Find<U>) { return [x, y]; }
