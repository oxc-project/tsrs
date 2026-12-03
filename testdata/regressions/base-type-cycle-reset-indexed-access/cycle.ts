// @ts-expect-error
interface C extends B, ForceEval<B, "a" | "b"> {}
// @ts-expect-error
interface A extends B { a: FromA; }
// @ts-expect-error
interface B extends A { b: FromB; [k: string]: FromIdx | FromA | FromB; }
