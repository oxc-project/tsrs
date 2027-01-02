// Each alias gets back to itself with its own type parameters, so it never ends (TS2589). Every round has to infer
// `A` again: seeing the previous round's `A` in the extends type leaves nothing to infer, and `A` becomes `unknown`.
type InObject<T> = { a: T } extends { a: [infer A] } ? (A extends "x" ? InObject<T> : "escaped") : "other";
export const inObject: InObject<["x"]> = 0;

type InArray<T> = T[] extends [infer A][] ? (A extends "x" ? InArray<T> : "escaped") : "other";
export const inArray: InArray<["x"]> = 0;

// The conditional type the alias gets back to has no `infer` of its own.
type Outer<T> = { b: T } extends { b: unknown }
    ? ({ a: T } extends { a: [infer A] } ? (A extends "x" ? Outer<T> : "escaped") : "other")
    : "none";
export const outer: Outer<["x"]> = 0;

type Constrained<T> = { a: T } extends { a: [infer A extends string] }
    ? (A extends "x" ? Constrained<T> : ["escaped", A])
    : "other";
export const constrained: Constrained<["x"]> = 0;

type Two<T, U> = { a: T; u: U } extends { a: [infer A]; u: infer B }
    ? ([A, B] extends ["x", 1] ? Two<T, U> : ["escaped", A, B])
    : "other";
export const two: Two<["x"], 1> = 0;

// `T` has an implied constraint here, so `Tuple<T>` is a new instantiation.
type Tuple<T> = [T] extends [[infer A]] ? (A extends "x" ? Tuple<T> : "escaped") : "other";
export const tuple: Tuple<["x"]> = 0;

// The same shape with an argument that changes ends.
type Walk<T extends unknown[], Seen = never> = T extends [infer A, ...infer Rest]
    ? (A extends "x" ? Walk<Rest, Seen | A> : ["stopped at", A, Rest, Seen])
    : ["end", Seen];
export const walk: Walk<["x", "x", "y", "x"]> = 0;
