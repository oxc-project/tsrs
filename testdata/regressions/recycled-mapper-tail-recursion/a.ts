// The recycling use-after-free of notes/fix-arena-recycle-uaf.md: each step of a tail-recursive conditional type
// makes a type-argument list and a mapper that `getConditionalType` recycles when it returns. A recycled block that
// is reused while something still names it must yield the next mapper of the same type, never a crash or a
// corrupted free list (the `panic = "abort"` builds crashed here before the fix).
type G<S, A> = S extends `${infer C}${infer R}` ? G<R, C | A> : A;
type T20 = G<"A", never>;
type R<T, A extends unknown[]> = T extends [infer H, ...infer Tl] ? R<Tl, A> : A;

type T21 = G<"ABCDEFGHIJ", never>;
type T22 = R<[1, 2, 3, 4, 5, 6, 7, 8], ["done"]>;
type Rev<S, A extends string = ""> = S extends `${infer C}${infer Rest}` ? Rev<Rest, `${C}${A}`> : A;
type T23 = Rev<"recycled mappers">;

const a: T20 = "B";
const b: T21 = "Z";
const c: T22 = ["not done"];
const d: T23 = "srappam delcycer";
