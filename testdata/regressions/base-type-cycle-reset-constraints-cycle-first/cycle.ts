// @ts-expect-error
interface A extends B { a: "fromA"; }
// @ts-expect-error
interface B extends A { b: "fromB"; [k: string]: "fromA" | "fromB" | boolean; }
