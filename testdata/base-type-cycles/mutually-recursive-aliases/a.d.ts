type P<T> = T extends 1 ? Q<0> : never;
type Q<T> = T extends 0 ? B : P<1>;
type WrapP = P<1>;
type Entry = Q<1> & WrapP;
interface Unused extends Entry {}
interface A extends WrapP { a: "fromA"; }
