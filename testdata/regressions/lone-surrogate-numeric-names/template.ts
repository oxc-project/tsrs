// `${number}` and `infer X extends number` check whether the text is a number.
type A = "\uD800" extends `${number}` ? 1 : 0;
type B = "1\uD800" extends `${number}` ? 1 : 0;
const a: [A, B] = [2, 2];
type N<S> = S extends `${infer X extends number}` ? X : never;
const n: [N<"\uD800">, N<"\uDC00 ">] = 1;
export {};
